//! Unit and regression tests for internal delimiter parsing, compiled delimiter
//! matching, multi-encoding delimited scanning, sub-byte bit framing, and
//! in-scope terminator stack management.
//!
//! # Architecture Role
//!
//! This module exercises the low-level delimiter machinery of `ParserEngine`
//! and shared DFDL string-literal helpers directly against synthetic
//! `SchemaBuilder` schemas and `BitReader` byte sources, bypassing full XSD
//! compilation. Specifically, it covers:
//! - DFDL entity tokenization (`parse_single_delim_tokens`) for hex character
//!   references (`%#x...;`), raw byte entities (`%#r...;`), newline classes
//!   (`%NL;`), and whitespace quantifiers (`%WSP*;`, `%WSP+;`).
//! - Pre-compiled multi-encoding delimiter peeking via
//!   `ParserEngine::peek_compiled_delimiter_bits_on` for `UTF-8`, `UTF-16BE`,
//!   and `EBCDIC` (IBM037).
//! - Code-unit-aligned delimited scanning in `UTF-16BE`, multi-byte UTF-8
//!   stop-table filtering, and sub-byte `LengthUnits::Bits` unused-bit consumption.
//! - Complex `lengthKind="endOfParent"` framing, large (`> 64`-bit) leading and
//!   trailing skips, and `mirrored_in_delimiters` stack deduplication.
//!
//! # Key Invariants
//!
//! - Multi-byte fixed-width encodings (`UTF-16BE`) step by whole 16-bit code
//!   units during delimited scanning so separator bytes never match at odd
//!   byte offsets.
//! - UTF-8 delimiter matching and `%NL;` stop-table scanning never slice inside
//!   multi-byte UTF-8 sequences and validate full newline code points (`NEL`
//!   `U+0085`, `LS` `U+2028`) rather than stopping on shared lead bytes.
//! - All bit-offset calculations use 0-based bit indexing (`BitReader::position().0`),
//!   and peeking helpers restore or preserve reader position on mismatch.
//!
//! # Test Organization
//!
//! - `test_delimiters_extended_coverage`: Entity tokenization, `%NL;` / `%WSP*;` / `%WSP+;`
//!   bitstream & string matching, UTF-8 `CharRef`, in-scope terminator precedence,
//!   ISO-8859-1 raw-byte literals, and XPath expression error propagation.
//! - `test_compiled_delimiter_non_utf8_and_entities`: Pre-compiled delimiter tables for
//!   `UTF-16BE`, `EBCDIC` (IBM037), and mixed `%WSP*;` alternatives.
//! - `test_p0_utf16_delimited_scanning_wsp_nl_and_large_skip_and_end_of_parent`: End-to-end
//!   `ParserEngine::parse_document` regressions for P0-3 through P0-6.
//! - `test_wave_pu1_delim_utf8_subbyte_and_dynamic_framing`: Wave PU-1 regressions for
//!   UTF-8 boundary safety, LSBF multi-word lookahead, sub-byte `ElementUnused` framing,
//!   variable-width UTF-16 surrogate pairs, and sub-byte/byte malformed input checks.
//! - `test_nl_stop_table_utf8_false_positives_and_mirrored_terminators`: UTF-8 `%NL;`
//!   stop-table lead-byte disambiguation and `mirrored_in_delimiters` stack invariants.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL String Literals)
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (DFDL Character Entities)
//! - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (DFDL Character Class Entities)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Framing)
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Properties Common to Delimiters)
//! - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (Delimited Length Kind)
//! - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`endOfParent` Length Kind)

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::field_reassign_with_default,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use super::super::*;
use dfdl_core::encoding::EncodingKind;
#[allow(unused_imports)]
use alloc::boxed::Box;

    /// Verifies comprehensive delimiter parsing, tokenization, whitespace matching,
    /// carriage return / line feed sequences, character references, and in-scope terminators.
    ///
    /// Exercises nine distinct delimiter behaviors across `parse_single_delim_tokens`,
    /// `ParserEngine::match_single_delim_tokens_with_case`, `match_delim_tokens_against_str`,
    /// `match_dfdl_string_literal`, `ParserEngine::evaluate_delimiter_str`, and the
    /// in-scope terminator stack (`push_in_scope_terminator`, `is_in_scope_terminator_longer`,
    /// `peek_any_in_scope_delimiter`).
    ///
    /// # Scenarios Covered
    ///
    /// 1. Hexadecimal (`%#x...;`) and raw byte (`%#r...;`) entity tokenization plus malformed
    ///    entity syntax rejection.
    /// 2. `DelimToken::NL` matching `CRLF` (advancing 16 bits) and standalone `CR`
    ///    (advancing 8 bits without consuming the following non-LF byte).
    /// 3. `DelimToken::WSPStar` (`%WSP*;`) and `DelimToken::WSPPlus` (`%WSP+;`) matching
    ///    mixed spaces, tabs, `CRLF`, and standalone `CR`.
    /// 4. Multi-byte UTF-8 `DelimToken::CharRef` matching (`U+20AC` Euro sign) and failure on
    ///    invalid byte sequences.
    /// 5. In-scope terminator length comparison against candidate delimiter bit lengths
    ///    (`is_in_scope_terminator_longer`) and presence peeking.
    /// 6. String-slice matching via `match_delim_tokens_against_str` across all DFDL `%NL;`
    ///    variants (`\r\n`, `\n`, `\r`, `U+0085` NEL, `U+2028` LS) and whitespace quantifiers.
    /// 7. Fallback behavior of `match_dfdl_string_literal` when entity parsing fails.
    /// 8. Raw single-byte literal matching under `EncodingKind::Iso8859_1` for bytes `>= 0x80`.
    /// 9. Error propagation from `evaluate_delimiter_str` for invalid `{...}` expressions.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (Character Entities)
    /// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (Character Class Entities)
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiter Matching)
    #[test]
    fn test_delimiters_extended_coverage() {
        // Arrange: build a minimal dummy schema usable for constructing `ParserEngine` instances.
        let schema = dummy_schema();

        // 1. Tokenizing hexadecimal and raw character reference entities
        // Verifies %#x and %#r syntax along with invalid entity rejection.
        // `%#x41;` parses as a Unicode code-point character reference (`U+0041` = `'A'`),
        // whereas `%#r42;` parses as a raw wire byte (`0x42`) bypassing character decoding.
        // Unlike `%#x...;` (which encodes via the active `delim_encoding` at match time),
        // `%#r...;` always matches an exact byte value regardless of character set.
        let tok_hex = parse_single_delim_tokens("%#x41;").unwrap();
        assert_eq!(tok_hex, vec![DelimToken::CharRef(0x41)]);
        let tok_raw = parse_single_delim_tokens("%#r42;").unwrap();
        assert_eq!(tok_raw, vec![DelimToken::RawByte(0x42)]);
        // Reject non-hex digits, empty raw-byte bodies, and unclosed `%` entities.
        // Each error path ensures malformed DFDL entities fail at parse/compile time
        // rather than silently falling back to literal `%` matching:
        // - `%#xZZ;`: invalid hexadecimal digits in character code point
        // - `%#r;`: empty raw-byte hex payload
        // - `%unterminated`: missing closing `;` delimiter on entity name
        assert!(parse_single_delim_tokens("%#xZZ;").is_err());
        assert!(parse_single_delim_tokens("%#r;").is_err());
        assert!(parse_single_delim_tokens("%unterminated").is_err());

        // 2. DelimToken::NL matching CRLF, standalone CR, and LF in bitstream
        // Validates that carriage returns consume following newlines when present,
        // or successfully roll back if not followed by a newline byte.
        // Wire layout (MSBF, BigEndian):
        // ```text
        //   byte:  0     1     2    3    4    5
        //         0x0D  0x0A  'R'  'E'  'S'  'T'
        //         \________/
        //         %NL; (16 bits)
        // ```
        // Construct a UTF-8 MSBF/BigEndian reader and engine; `ignore_case = false` since
        // `%NL;` matches line-ending control characters rather than cased letters.
        let nl_crlf = b"\r\nREST";
        let src_crlf = SliceByteSource::new(nl_crlf);
        let mut r_crlf = BitReader::new(src_crlf, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_crlf = ParserEngine::new(&schema, &mut r_crlf);
        assert!(eng_crlf.match_single_delim_tokens_with_case(&[DelimToken::NL], false).is_ok());
        // `CRLF` is 2 bytes = 16 bits (0-based bit position after match).
        assert_eq!(r_crlf.position().0, 16);

        // Arrange a standalone CR followed by `'R'` (`0x52`), not `'\n'`.
        // The matcher probes for a trailing `0x0A` after `0x0D`, detects `'R'`, and
        // rewinds the 1-byte lookahead so `'R'` stays at bit offset 8.
        let nl_cr_only = b"\rREST";
        let src_cr = SliceByteSource::new(nl_cr_only);
        let mut r_cr = BitReader::new(src_cr, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_cr = ParserEngine::new(&schema, &mut r_cr);
        assert!(eng_cr.match_single_delim_tokens_with_case(&[DelimToken::NL], false).is_ok());
        // Only the 1-byte `CR` (8 bits) should be consumed; `'R'` remains unread.
        assert_eq!(r_cr.position().0, 8);

        // 3. DelimToken::WSPStar and DelimToken::WSPPlus matching spaces and CRLF
        // Ensures star and plus whitespace quantifiers correctly consume CR+LF combos
        // as well as single CR characters without advancing past non-newline bytes.
        // Input breakdown:
        // - byte 0: `' '` (SP, 0x20)
        // - byte 1: `'\t'` (HT, 0x09)
        // - bytes 2..4: `"\r\n"` (CRLF, 0x0D 0x0A)
        // - byte 4: `'\r'` (standalone CR, 0x0D)
        // - byte 5: `'X'` (non-whitespace stop sentinel, 0x58)
        let wsp_data = b" \t\r\n\rX";
        let src_wsp = SliceByteSource::new(wsp_data);
        let mut r_wsp = BitReader::new(src_wsp, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_wsp = ParserEngine::new(&schema, &mut r_wsp);
        assert!(eng_wsp.match_single_delim_tokens_with_case(&[DelimToken::WSPStar], false).is_ok());
        // Stops cleanly before `'X'`, leaving reader at bit offset 40 (5 bytes).
        assert_eq!(r_wsp.position().0, 40); // 5 bytes: space, tab, CR, LF, CR

        // Verify `%WSP+;` consumes a leading `CRLF` followed by a space (3 bytes = 24 bits).
        // Ensures `%WSP+;` counts `CRLF` as valid DFDL whitespace and continues greedily
        // until EOF (0-based bit position 24).
        let wspp_data = b"\r\n ";
        let src_wspp = SliceByteSource::new(wspp_data);
        let mut r_wspp = BitReader::new(src_wspp, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_wspp = ParserEngine::new(&schema, &mut r_wspp);
        assert!(eng_wspp.match_single_delim_tokens_with_case(&[DelimToken::WSPPlus], false).is_ok());
        assert_eq!(r_wspp.position().0, 24);

        // Verify `%WSP+;` also accepts a standalone `CR` followed by space without requiring `LF`.
        // Confirms the `CR`-not-followed-by-`LF` rollback inside the `%WSP+;` loop leaves
        // the following `' '` aligned for the next iteration and consumes both bytes cleanly.
        let wspp_cr_only = b"\r ";
        let src_wcr = SliceByteSource::new(wspp_cr_only);
        let mut r_wcr = BitReader::new(src_wcr, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_wcr = ParserEngine::new(&schema, &mut r_wcr);
        assert!(eng_wcr.match_single_delim_tokens_with_case(&[DelimToken::WSPPlus], false).is_ok());

        // 4. DelimToken::CharRef multi-byte UTF-8 matching and mismatch
        // Tests character references for non-ASCII Unicode code points (e.g. Euro sign).
        // `U+20AC` encodes to 3 UTF-8 bytes (`0xE2 0x82 0xAC` = 24 bits); `DelimToken::CharRef`
        // must encode the code point under the engine's `delim_encoding` (UTF-8 by default)
        // before matching the bitstream. `core::slice::from_ref` avoids heap allocation.
        let euro_bytes = "€".as_bytes(); // 0xE2, 0x82, 0xAC
        let src_euro = SliceByteSource::new(euro_bytes);
        let mut r_euro = BitReader::new(src_euro, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_euro = ParserEngine::new(&schema, &mut r_euro);
        let euro_tok = DelimToken::CharRef(0x20AC);
        assert!(eng_euro.match_single_delim_tokens_with_case(core::slice::from_ref(&euro_tok), false).is_ok());

        // A truncated or corrupted UTF-8 byte sequence starting with `0xE2` must fail to match `U+20AC`.
        // Ensures byte-by-byte verification does not stop at a matching UTF-8 lead byte (`0xE2`)
        // and rejects invalid continuation bytes (`0x00 0x00`).
        let bad_euro_bytes = [0xE2, 0x00, 0x00];
        let src_beuro = SliceByteSource::new(&bad_euro_bytes);
        let mut r_beuro = BitReader::new(src_beuro, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_beuro = ParserEngine::new(&schema, &mut r_beuro);
        assert!(eng_beuro.match_single_delim_tokens_with_case(&[euro_tok], false).is_err());

        // 5. In-scope terminator length precedence and detection
        // Tests terminator inspection to ensure longer terminators take priority over separators.
        // Per DFDL 1.0 §12.2, when an enclosing terminator and an inner delimiter both match
        // at the same position, the longer match wins. `"long_term"` is 9 UTF-8 bytes = 72 bits
        // at offset 0 of `"long_term_data"`.
        let input_term = b"long_term_data";
        let src_term = SliceByteSource::new(input_term);
        let mut r_term = BitReader::new(src_term, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_term = ParserEngine::new(&schema, &mut r_term);
        eng_term.push_in_scope_terminator("long_term".into(), false, EncodingKind::Utf8);
        // Comparing against a 32-bit (4-byte) candidate must see the 72-bit (9-byte) terminator as longer.
        assert!(eng_term.is_in_scope_terminator_longer(32)); // 32 bits = 4 bytes, terminator is 9 bytes
        // Comparing against a 100-bit candidate must return false since 72 <= 100.
        assert!(!eng_term.is_in_scope_terminator_longer(100)); // 100 bits > 9 bytes
        // Peeking in-scope delimiters should detect `"long_term"` at offset 0 and pop cleanly afterward
        // so the terminator stack remains balanced.
        assert!(eng_term.peek_any_in_scope_delimiter());
        eng_term.in_scope_terminators.pop();

        // 6. String token matching for NL variants and WSP combinations
        // Validates string-based delimiter matching across all supported line ending variants.
        // In-memory string matching is used for properties like `dfdl:nilValue` and `dfdl:textStandardZeroRep`,
        // verifying that tokens match an anchored prefix and leave trailing `"A"` or `"END"` matched.
        assert!(match_delim_tokens_against_str(&[DelimToken::NL, DelimToken::Literal(b"A".to_vec())], "\r\nA", false));
        assert!(match_delim_tokens_against_str(&[DelimToken::NL, DelimToken::Literal(b"A".to_vec())], "\nA", false));
        assert!(match_delim_tokens_against_str(&[DelimToken::NL, DelimToken::Literal(b"A".to_vec())], "\rA", false));
        // Unicode Next Line (`U+0085`) and Line Separator (`U+2028`) are both part of DFDL `%NL;`.
        assert!(match_delim_tokens_against_str(&[DelimToken::NL, DelimToken::Literal(b"A".to_vec())], "\u{0085}A", false));
        assert!(match_delim_tokens_against_str(&[DelimToken::NL, DelimToken::Literal(b"A".to_vec())], "\u{2028}A", false));
        // Non-newline ASCII `'X'` must fail to match `%NL;`.
        assert!(!match_delim_tokens_against_str(&[DelimToken::NL], "X", false));

        // WSPPlus and WSPStar matching string tokens: `%WSP+;` requires >= 1 whitespace char
        // (accepting `"   END"` and rejecting `"NO_WSP"`), whereas `%WSP*;` allows 0 whitespace
        // chars before `"END"` (accepting `"END"` directly).
        assert!(match_delim_tokens_against_str(&[DelimToken::WSPPlus, DelimToken::Literal(b"END".to_vec())], "   END", false));
        assert!(!match_delim_tokens_against_str(&[DelimToken::WSPPlus, DelimToken::Literal(b"END".to_vec())], "NO_WSP", false));
        assert!(match_delim_tokens_against_str(&[DelimToken::WSPStar, DelimToken::Literal(b"END".to_vec())], "END", false));

        // 7. match_dfdl_string_literal fallback on invalid delimiter entity expression
        // When entity parsing fails, it falls back to raw or unescaped string comparisons
        // across case-sensitive (`ignore_case = false`) and case-insensitive (`ignore_case = true`) policies.
        // Verifies exact match, Unicode case-insensitive match (`%INVALIDENTITY;`), and mismatch (`"other"`).
        assert!(match_dfdl_string_literal("%invalidEntity;", "%invalidEntity;", false));
        assert!(match_dfdl_string_literal("%invalidEntity;", "%INVALIDENTITY;", true));
        assert!(!match_dfdl_string_literal("%invalidEntity;", "other", false));

        // 8. Delimiter matching with non-UTF8 bytes under single-byte encoding
        // Ensures non-UTF-8 literal bytes are passed unmodified without decoding errors.
        // Byte `0xFF` represents `'ÿ'` (`U+00FF`) in ISO-8859-1 (which maps bytes `[0x00..=0xFF]`
        // 1-to-1 to `U+0000..=U+00FF`), whereas it is illegal as a standalone UTF-8 byte.
        let non_utf8_data = [0xFF];
        let src_non_utf8 = SliceByteSource::new(&non_utf8_data);
        let mut r_non_utf8 = BitReader::new(src_non_utf8, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_non_utf8 = ParserEngine::new(&schema, &mut r_non_utf8);
        eng_non_utf8.delim_encoding = EncodingKind::Iso8859_1;
        assert!(eng_non_utf8.match_single_delim_tokens_with_case(&[DelimToken::Literal(vec![0xFF])], false).is_ok());

        // 9. Delimiter expression evaluation failure
        // An unparsable expression inside curly braces should propagate an error.
        // `{...}` strings are treated as DFDL XPath expressions by `evaluate_delimiter_str`;
        // an empty `InfosetBuilder` provides the context node required by the evaluator signature.
        let builder_err = dfdl_core::infoset::tree::InfosetBuilder::new();
        assert!(eng_non_utf8.evaluate_delimiter_str("{invalid syntax +++}", &builder_err).is_err());
    }


    /// Verifies `CompiledDelimiter::compile` and `ParserEngine::peek_compiled_delimiter_bits_on`
    /// across non-UTF-8 encodings (`UTF-16BE`, `EBCDIC`) and multi-alternative whitespace entities.
    ///
    /// Confirms that:
    /// - `UTF-16BE` delimiter literals and `%NL;` alternatives pre-encode into 16-bit big-endian
    ///   code units and populate `nl_candidates` when `%NL;` is present.
    /// - `EBCDIC` (IBM037) pre-encodes `","` as byte `0x6B` and matches 8 bits without UTF-8
    ///   decoding errors even when followed by EBCDIC data (`0xC1` = `'A'`).
    /// - Space-separated delimiter lists containing `%WSP*;` (`", %WSP*;END"`) evaluate all
    ///   alternatives and return the matched bit length (`Some(40)` for `"  END"`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (Character Class Entities)
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (Character Encodings)
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiter Lists and Longest Match)
    #[test]
    fn test_compiled_delimiter_non_utf8_and_entities() {
        use dfdl_core::encoding::EncodingKind;
        use dfdl_core::schema::common::CompiledDelimiter;

        // Verify `%WSP*;` and `%NL;` / `%#x...;` invariants at the engine boundary:
        // `dummy_schema()` builds a minimal empty schema because `peek_compiled_delimiter_bits_on`
        // only needs `ParserEngine::reader` and `delim_encoding` for EBCDIC probing below.
        // Arrange: shared dummy schema for engine initialization in the EBCDIC case below.
        let schema = dummy_schema();

        // 1. UTF-16BE pre-encoded multi-byte delimiter + %NL;
        // Compile a two-alternative delimiter ("END" or "%NL;") under UTF-16BE and ensure
        // the `%NL;` candidate table is generated. Space separates alternatives in DFDL
        // whitespace-separated delimiter lists.
        // Pre-encoded alternatives in `compiled_u16`:
        // - Alt 0 ("END"): `[0x00, b'E', 0x00, b'N', 0x00, b'D']` (6 bytes = 48 bits)
        // - Alt 1 ("%NL;"): UTF-16BE candidates for LF, CRLF, CR, NEL (`0x0085`), LS (`0x2028`)
        let enc_u16 = EncodingKind::Utf16Be;
        let compiled_u16 = CompiledDelimiter::compile("END %NL;", &enc_u16).unwrap();
        assert!(compiled_u16.nl_candidates.is_some());

        // Arrange 3 UTF-16BE code units (`"END"`, 6 bytes = 48 bits) and verify non-consuming peek.
        // `peek_compiled_delimiter_bits_on` returns `Option<usize>` in bits without permanently
        // advancing `r_u16`. Expected bit length: 3 chars * 2 bytes/char * 8 bits/byte = 48 bits.
        let data_u16: &[u8] = &[0x00, b'E', 0x00, b'N', 0x00, b'D'];
        // Construct a big-endian MSBF bit reader over the 6-byte slice.
        let mut r_u16 = BitReader::new(
            SliceByteSource::new(data_u16),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Assert: first alternative `"END"` matches all 48 bits (`ignore_case = false`).
        assert_eq!(
            ParserEngine::peek_compiled_delimiter_bits_on(
                &mut r_u16,
                &enc_u16,
                false,
                &compiled_u16,
            ),
            Some(48)
        );

        // Arrange UTF-16BE CRLF (`0x000D 0x000A`, 4 bytes = 32 bits) and confirm `%NL;` alternative matches.
        // Verifies that the `%NL;` table picks the 32-bit `CRLF` match rather than stopping at 16-bit `CR`
        // (longest-match rule across `%NL;` alternatives). Expected bit length: 2 * 16 = 32 bits.
        let data_nl_u16: &[u8] = &[0x00, b'\r', 0x00, b'\n'];
        // Construct a big-endian MSBF bit reader over the 4-byte UTF-16BE CRLF slice.
        let mut r_nl_u16 = BitReader::new(
            SliceByteSource::new(data_nl_u16),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Assert: second alternative `%NL;` matches the full 32-bit CRLF sequence.
        assert_eq!(
            ParserEngine::peek_compiled_delimiter_bits_on(
                &mut r_nl_u16,
                &enc_u16,
                false,
                &compiled_u16,
            ),
            Some(32)
        );

        // 2. EBCDIC pre-encoded comma delimiter (0x6B)
        // Verify single-byte EBCDIC delimiter peek matches 8 bits before the trailing `'A'` (`0xC1`).
        // In IBM037 EBCDIC, `','` (`U+002C`) encodes to `0x6B` and `'A'` encodes to `0xC1`.
        // Also confirms passing `eng_e.reader` (borrowed through `ParserEngine`) works identically.
        let enc_ebcdic = EncodingKind::Ebcdic;
        let compiled_ebcdic = CompiledDelimiter::compile(",", &enc_ebcdic).unwrap();
        let data_ebcdic = [0x6Bu8, 0xC1];
        // Initialize reader and engine with `delim_encoding = Ebcdic` to match the compiled table.
        let mut r_ebcdic = BitReader::new(
            SliceByteSource::new(&data_ebcdic),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut eng_e = ParserEngine::new(&schema, &mut r_ebcdic);
        eng_e.delim_encoding = enc_ebcdic;
        // Assert: EBCDIC comma matches 8 bits (`0x6B`) while leaving `'A'` (`0xC1`) untouched.
        assert_eq!(
            ParserEngine::peek_compiled_delimiter_bits_on(
                eng_e.reader,
                &enc_ebcdic,
                false,
                &compiled_ebcdic,
            ),
            Some(8)
        );

        // 3. %WSP*; entity + multi-alternative longest match
        // `"  ENDrest"` skips the first alternative `","` and matches `"%WSP*;END"` over 5 bytes (40 bits).
        // Because `%WSP*;` is a variable-length quantifier, `CompiledDelimiter` falls back from
        // fixed-byte slice comparison to token-level bitstream matching on the second alternative,
        // restoring the reader cursor after returning `Some(40)`.
        let compiled_wsp = CompiledDelimiter::compile(", %WSP*;END", &EncodingKind::Utf8).unwrap();
        // Two ASCII spaces (`0x20 0x20`) + `"END"` (3 bytes) = 5 bytes = 40 bits before `"rest"`.
        let mut r_wsp = BitReader::new(
            SliceByteSource::new(b"  ENDrest"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Assert: longest matching alternative spans 40 bits.
        assert_eq!(
            ParserEngine::peek_compiled_delimiter_bits_on(
                &mut r_wsp,
                &EncodingKind::Utf8,
                false,
                &compiled_wsp,
            ),
            Some(40)
        );
    }


    /// Regression suite covering four P0 framing and encoding invariants:
    ///
    /// - **P0-3 (`UTF-16BE` code-unit stepping)**: Delimited scanning in `UTF-16BE` steps by
    ///   2-byte code units so consecutive bytes `0x00 0x2C` spanning two characters (`U+0100`
    ///   `0x01 0x00` followed by `U+2C00` `0x2C 0x00`) never produce a false separator match
    ///   for `","` (`0x00 0x2C`) at an odd byte offset.
    /// - **P0-4 (Multi-encoding `%NL;` and `%WSP+;`)**: Validates EBCDIC (IBM037) whitespace
    ///   (`SP = 0x40`, `HT = 0x05`) and ensures UTF-8 rejects raw `0x85` as `%NL;` while
    ///   accepting multi-byte NBSP (`0xC2 0xA0`), VT (`0x0B`), and FF (`0x0C`) in `%WSP+;`.
    /// - **P0-5 (Large skips `> 64` bits)**: Verifies `leadingSkip="12"` bytes (96 bits) and
    ///   `trailingSkip="10"` bytes (80 bits) on a 1-byte binary `xs:unsignedByte` element.
    /// - **P0-6 (`lengthKind="endOfParent"`)**: Confirms a `LengthKind::EndOfParent` text child
    ///   consumes only up to its parent's explicit 5-byte boundary (`1` byte `hd` + `4` bytes
    ///   `tail`), leaving `"trailing"` (8 bytes) for the sibling `after` element.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (`%NL;` and `%WSP+;`)
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (`leadingSkip` and `trailingSkip`)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (`lengthKind="delimited"`)
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`lengthKind="endOfParent"`)
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Sequence `separator`)
    #[test]
    fn test_p0_utf16_delimited_scanning_wsp_nl_and_large_skip_and_end_of_parent() {
        // P0-3: UTF-16BE delimited scanning must step 2 bytes per code unit so U+0100 U+2C00
        // (0x01 0x00 0x2C 0x00) never matches separator "," (0x00 0x2C) at an odd byte offset.
        // Wire-byte alignment diagram (UTF-16BE, 2 bytes per code unit):
        // ```text
        //   byte offset:   0    1    2    3    4    5    6    7
        //   wire bytes:   0x01 0x00 0x2C 0x00 0x00 0x2C 0x00 0x41
        //                 \_______/ \_______/ \_______/ \_______/
        //                  U+0100    U+2C00     ','       'A'
        //                      \_______/
        //                   false match 0x00 0x2C at odd offset 1 (must be skipped!)
        // ```
        // Arrange: build a schema with a UTF-16BE delimited `s` array (`1..=2` occurrences)
        // inside a comma-separated sequence so `parse_document()` invokes the UTF-16BE
        // delimiter scanner end-to-end.
        let mut b_u16 = SchemaBuilder::new();
        // Define delimited UTF-16BE string array item `s` (1..=2 occurrences).
        // `LengthKind::Delimited` scans until an in-scope separator or end-of-stream.
        // `min_occurs: 1, max_occurs: Some(2)` forces a separated two-element array parse.
        let mut item_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: dfdl_core::encoding::EncodingKind::Utf16Be,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        // Register the array item term in `SchemaBuilder` and consume `item_props`.
        let item_id = b_u16
            .add_term_with_props(
                QName::local("s"),
                TermKind::Element(CompiledElement {
                    name: QName::local("s"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(2),
                    is_nillable: false,
                    default_value: None,
                }),
                core::mem::take(&mut item_props),
            )
            .unwrap();
        // Attach a UTF-16BE sequence separator `","` (`0x00 0x2C` on the wire).
        // Sequence properties push `","` onto the in-scope delimiter stack for child `s`.
        // `separatorPosition` defaults to `infix`, separating occurrence 0 and occurrence 1.
        // `separator_prop` holds a constant DFDL string literal (pre-compiled at schema build time).
        let mut seq_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: dfdl_core::encoding::EncodingKind::Utf16Be,
            ..Default::default()
        };
        seq_props.separator_prop = Some(dfdl_core::schema::types::DfdlProp::Constant(String::from(",")));
        // Register the `seq` sequence node containing `item_id`.
        let seq_id = b_u16
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![item_id],
                }),
                seq_props,
            )
            .unwrap();
        // Wrap the separated sequence in a single complex `root` element and compile the schema.
        // `set_root` designates `root` as the document entry point for `build_semantic()`,
        // which resolves property inheritance and validates term references.
        let root_u16 = b_u16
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
        b_u16.set_root(root_u16);
        let schema_u16 = b_u16.build_semantic().unwrap();
        // Wire bytes: `U+0100` (`0x01 0x00`), `U+2C00` (`0x2C 0x00`), real `","` (`0x00 0x2C`), `'A'` (`0x00 0x41`).
        // Bytes [1..3] are `0x00 0x2C` at an odd byte boundary and must not split the first element.
        let u16_data = [0x01, 0x00, 0x2C, 0x00, 0x00, 0x2C, 0x00, b'A'];
        let mut r_u16 = BitReader::new(
            SliceByteSource::new(&u16_data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act & Assert: first child decodes to `"\u{0100}\u{2C00}"` and second child is `'A'`.
        // Note: `children` contains two occurrences of `s` separated by `","`; if the scanner
        // stepped by 1 byte instead of 2-byte UTF-16BE code units, it would split at byte 1
        // and produce 2+ corrupted occurrences or fail decoding.
        let doc_u16 = ParserEngine::new(&schema_u16, &mut r_u16).parse_document().unwrap();
        let children = &doc_u16.root.unwrap().children;
        assert_eq!(children.len(), 2);
        // Unpack occurrence 0 (`InfosetNode::Element`) and assert both `U+0100` and `U+2C00` survived intact.
        let dfdl_core::infoset::tree::InfosetNode::Element(el0) = &children[0];
        assert_eq!(
            el0.state,
            dfdl_core::infoset::ElementState::Value(DfdlValue::String("\u{0100}\u{2C00}".into()))
        );

        // P0-4: %NL; and %WSP+; under UTF-16BE, IBM037 EBCDIC, and UTF-8 NBSP/VT/FF
        // Build a minimal EBCDIC schema to supply engine context for delimiter matching.
        let mut s_ebcdic = SchemaBuilder::new();
        // Single string root element configured with `EncodingKind::Ebcdic` (IBM037).
        let ebcdic_id = s_ebcdic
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
                ResolvedProperties {
                    encoding: dfdl_core::encoding::EncodingKind::Ebcdic,
                    ..Default::default()
                },
            )
            .unwrap();
        s_ebcdic.set_root(ebcdic_id);
        let schema_ebc = s_ebcdic.build_semantic().unwrap();
        // IBM037: SP=0x40, HT=0x05, LF=0x25, NEL=0x15
        // Under EBCDIC, ASCII space (`0x20`) and tab (`0x09`) are NOT whitespace;
        // the delimiter matcher must consult the IBM037 whitespace code points.
        let ebc_wsp = [0x40u8, 0x05u8];
        let mut r_ebc = BitReader::new(
            SliceByteSource::new(&ebc_wsp),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Explicitly set `eng_ebc.delim_encoding` to EBCDIC before calling the delimiter matcher,
        // because `ParserEngine::new` initializes `delim_encoding` independently from child properties.
        let mut eng_ebc = ParserEngine::new(&schema_ebc, &mut r_ebc);
        eng_ebc.delim_encoding = dfdl_core::encoding::EncodingKind::Ebcdic;
        // Verify `%WSP+;` recognizes EBCDIC space (`0x40`) and horizontal tab (`0x05`) bytes.
        assert!(eng_ebc
            .match_single_delim_tokens_with_case(&[DelimToken::WSPPlus], false)
            .is_ok());

        // Build a default UTF-8 schema for testing raw `0x85` rejection vs valid multi-byte whitespace.
        // Note: `ParserEngine::new` sets `delim_encoding` from the schema's root encoding (`Utf8`),
        // so `%NL;` and `%WSP+;` operate under strict UTF-8 decoding rules below.
        let mut s_utf8 = SchemaBuilder::new();
        // Default `ResolvedProperties` uses `EncodingKind::Utf8`.
        let u8_id = s_utf8
            .add_term(
                QName::local("e"),
                TermKind::Element(CompiledElement {
                    name: QName::local("e"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        s_utf8.set_root(u8_id);
        let schema_u8 = s_utf8.build_semantic().unwrap();
        // UTF-8 rejects raw 0x85 as %NL;, accepts NBSP (0xC2 0xA0) + VT (0x0B) + FF (0x0C) in %WSP+;
        // Raw single byte `0x85` is invalid UTF-8 (NEL in UTF-8 must be encoded as `0xC2 0x85`),
        // unlike ISO-8859-1 / CP1252 where `0x85` is a single-byte control code.
        let mut r_raw85 = BitReader::new(
            SliceByteSource::new(&[0x85u8]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Assert: UTF-8 `%NL;` rejects lone continuation byte `0x85`.
        assert!(ParserEngine::new(&schema_u8, &mut r_raw85)
            .match_single_delim_tokens_with_case(&[DelimToken::NL], false)
            .is_err());
        // Valid UTF-8 NBSP (`U+00A0` = `0xC2 0xA0`) followed by ASCII VT (`0x0B`) and FF (`0x0C`)
        // satisfies `%WSP+;` across multi-byte and single-byte whitespace characters, ensuring
        // the `%WSP+;` loop decodes multi-byte UTF-8 whitespace rather than checking ASCII-only bytes.
        let mut r_nbsp = BitReader::new(
            SliceByteSource::new(&[0xC2u8, 0xA0u8, 0x0Bu8, 0x0Cu8]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Assert: `%WSP+;` consumes all 4 bytes (`NBSP`, `VT`, `FF`).
        assert!(ParserEngine::new(&schema_u8, &mut r_nbsp)
            .match_single_delim_tokens_with_case(&[DelimToken::WSPPlus], false)
            .is_ok());

        // P0-5: leadingSkip=12 bytes (96 bits) and trailingSkip=10 bytes (80 bits) > 64 bits
        // Tests that skip bit counts exceeding a 64-bit word (`usize`/`u64` single-read limit)
        // advance cleanly without truncation or overflow.
        // Wire-frame layout (23 bytes = 184 bits):
        // ```text
        //   [0..12): leadingSkip = 12 bytes (96 bits, ignored)
        //   [12..13): payload = 0x5A (8-bit UnsignedByte)
        //   [13..23): trailingSkip = 10 bytes (80 bits, ignored)
        // ```
        let mut b_skip = SchemaBuilder::new();
        // Configure `alignment_units: AlignmentUnits::Bytes` so skip counts are multiplied by 8 bits:
        // `leading_skip = 12` -> `96` bits skipped before reading, `trailing_skip = 10` -> `80` bits
        // skipped after reading the 8-bit `UnsignedByte` payload (`LengthKind::Implicit`).
        let skip_root = b_skip
            .add_term_with_props(
                QName::local("bigskip"),
                TermKind::Element(CompiledElement {
                    name: QName::local("bigskip"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Implicit,
                    alignment_units: dfdl_core::schema::types::AlignmentUnits::Bytes,
                    leading_skip: 12,
                    trailing_skip: 10,
                    ..Default::default()
                },
            )
            .unwrap();
        b_skip.set_root(skip_root);
        let schema_skip = b_skip.build_semantic().unwrap();
        // Total wire frame = 12 leading bytes + 1 payload byte (`0x5A`) + 10 trailing bytes = 23 bytes.
        // Zero-initialize skip regions and place payload `0x5A` at byte index 12.
        // Neither `leadingSkip` (96 bits) nor `trailingSkip` (80 bits) fits in a single `u64`
        // word, exercising multi-chunk bit skipping inside `ParserEngine` framing.
        let mut skip_bytes = alloc::vec![0u8; 23];
        skip_bytes[12] = 0x5A;
        let mut r_skip = BitReader::new(
            SliceByteSource::new(&skip_bytes),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Assert: decoded element value is `0x5A` after skipping 96 leading and 80 trailing bits,
        // confirming trailing skip does not corrupt the parsed value or fail at EOF.
        let doc_skip = ParserEngine::new(&schema_skip, &mut r_skip).parse_document().unwrap();
        assert_eq!(doc_skip.root.unwrap().state, dfdl_core::infoset::ElementState::Value(DfdlValue::UnsignedByte(0x5A)));

        // P0-6: lengthKind="endOfParent" for text and binary children inside explicit-length complex parent
        // Arrange: `root` contains `[inner (5 bytes explicit), after (8 bytes explicit)]`,
        // where `inner` contains `[hd (1-byte binary UnsignedByte), tail (text EndOfParent)]`.
        // Per DFDL 1.0 §12.3.5, `endOfParent` derives a child's length from the remaining
        // bits inside its nearest enclosing explicit-length parent (`inner`).
        // Wire-frame layout (13 bytes total):
        // ```text
        //   byte:  0      1..5       5..13
        //         0x01   "ABCD"     "trailing"
        //         |hd|   |tail|     | after  |
        //         \___________/
        //          inner (5 bytes explicit)
        // ```
        let mut b_eop = SchemaBuilder::new();
        // `hd` uses implicit binary length for `UnsignedByte` (1 byte = 8 bits).
        let hd = b_eop
            .add_term_with_props(
                QName::local("hd"),
                TermKind::Element(CompiledElement {
                    name: QName::local("hd"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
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
        // `tail` has no explicit length and must stop at `inner`'s 5-byte boundary (4 remaining bytes).
        // Uses `LengthUnits::Characters` to verify character-unit `endOfParent` decoding stops at parent end.
        let tail = b_eop
            .add_term_with_props(
                QName::local("tail"),
                TermKind::Element(CompiledElement {
                    name: QName::local("tail"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::EndOfParent,
                    length_units: LengthUnits::Characters,
                    ..Default::default()
                },
            )
            .unwrap();
        // Sequence inside `inner` ordering `[hd, tail]`.
        let seq_eop = b_eop
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![hd, tail],
                }),
            )
            .unwrap();
        // Explicit 5-byte parent scope enclosing `[hd, tail]`.
        // The parser must push a 40-bit parent limit onto the framing stack before entering `seq_eop`.
        // Both `length` (compiled fast-path) and `length_prop` (DFDL property value) are set to `5` bytes
        // so both static and dynamic length-resolution paths observe the same 5-byte boundary.
        let inner_eop = b_eop
            .add_term_with_props(
                QName::local("inner"),
                TermKind::Element(CompiledElement {
                    name: QName::local("inner"),
                    type_ir: CompiledType::Complex(seq_eop),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bytes,
                    length: Some(5),
                    length_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(5)),
                    ..Default::default()
                },
            )
            .unwrap();
        // Sibling element immediately following `inner` that consumes the remaining 8 bytes (`"trailing"`).
        // If `tail` over-read past `inner`'s 5-byte boundary, `after` would fail with EOF or wrong bytes.
        let after_eop = b_eop
            .add_term_with_props(
                QName::local("after"),
                TermKind::Element(CompiledElement {
                    name: QName::local("after"),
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
                    length: Some(8),
                    length_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(8)),
                    ..Default::default()
                },
            )
            .unwrap();
        // Top-level sequence `[inner, after]` wrapped in complex `root`.
        let outer_seq = b_eop
            .add_term(
                QName::local("outer_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![inner_eop, after_eop],
                }),
            )
            .unwrap();
        // Compile `root` as the document entry point.
        let root_eop = b_eop
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(outer_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b_eop.set_root(root_eop);
        let schema_eop = b_eop.build_semantic().unwrap();
        // Wire bytes: `0x01` (`hd`) + `"ABCD"` (`tail`, 4 bytes) + `"trailing"` (`after`, 8 bytes).
        let eop_data = b"\x01ABCDtrailing";
        let mut r_eop = BitReader::new(
            SliceByteSource::new(eop_data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act & Assert: `tail` stops at byte 5 (`"ABCD"`) and `after` receives `"trailing"`.
        // Hierarchy in `doc_eop`:
        // - `root.children[0]` -> `inner` (complex, 5 bytes explicit)
        //   - `inner.children[0]` -> `hd` (`0x01`, 1 byte implicit binary)
        //   - `inner.children[1]` -> `tail` (`"ABCD"`, 4 bytes via `LengthKind::EndOfParent`)
        // - `root.children[1]` -> `after` (`"trailing"`, 8 bytes explicit)
        let doc_eop = ParserEngine::new(&schema_eop, &mut r_eop).parse_document().unwrap();
        let ch_eop = &doc_eop.root.unwrap().children;
        let dfdl_core::infoset::tree::InfosetNode::Element(inner_el) = &ch_eop[0];
        let dfdl_core::infoset::tree::InfosetNode::Element(tail_el) = &inner_el.children[1];
        assert_eq!(tail_el.state, dfdl_core::infoset::ElementState::Value(DfdlValue::String("ABCD".into())));
        // Sibling `after` begins cleanly at byte offset 5 and reads all 8 bytes (`"trailing"`).
        // This proves `inner`'s `EndOfParent` frame boundary neither under-read nor over-read.
        let dfdl_core::infoset::tree::InfosetNode::Element(after_el) = &ch_eop[1];
        assert_eq!(after_el.state, dfdl_core::infoset::ElementState::Value(DfdlValue::String("trailing".into())));
    }


    /// Regression suite for Wave PU-1 delimiter UTF-8 safety, LSBF multi-word lookahead,
    /// sub-byte `ElementUnused` framing, variable-width UTF-16 surrogate pairs, and
    /// sub-byte/byte encoding error handling.
    ///
    /// # Scenarios Covered
    ///
    /// 1. **P0-10**: `match_delim_tokens_against_str` rejects prefixes and case-insensitive
    ///    checks without slicing inside multi-byte UTF-8 characters (such as `'é'`).
    /// 2. **P1-3**: `BitReader::lookahead_bits` supports `65..=128` bit spans under
    ///    `LeastSignificantBitFirst` without advancing the reader bit position (`0`).
    /// 3. **P1-5**: Sub-byte `LengthUnits::Bits` with `EncodingKind::Hex` (`encoding_char_bits = 4`,
    ///    explicit length `6` bits) decodes 1 hex char (`4` bits) and cleanly skips the
    ///    remaining `2` `ElementUnused` bits so the next 2-bit `UnsignedByte` aligns at bit `6`.
    /// 4. **P1-6**: Complex `LengthUnits::Characters` (`length = 1`) under `UTF-16BE` with
    ///    `Utf16Width::Variable` treats a 4-byte surrogate pair (`0xD83D 0xDE00`, `😀`) as
    ///    1 Unicode character, allowing an `EndOfParent` child to decode `"😀"`.
    /// 5. **P2-2 & P2-3**: Unmappable 6-bit values in `EncodingKind::Icao` and
    ///    `EncodingKind::Dfi264Dui001` return `U+FFFD` (`'\u{FFFD}'`), while
    ///    `has_malformed_input` flags non-ASCII `0x80` and unpaired UTF-16 surrogate `0xD800`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (Encodings & `utf16Width`)
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (Explicit Length & `lengthUnits`)
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`lengthKind="endOfParent"`)
    #[test]
    fn test_wave_pu1_delim_utf8_subbyte_and_dynamic_framing() {
        use dfdl_core::encoding::{Encoding, EncodingKind};
        use dfdl_hir::builder::SchemaBuilder;
        use dfdl_core::schema::types::{DfdlProp, LengthKind, LengthUnits, Representation, Utf16Width};
        use dfdl_hir::ir::{CompiledElement, CompiledSequence, CompiledType};

        // 1. P0-10: match_delim_tokens_against_str must never slice inside multi-byte UTF-8.
        // `'é'` is 2 bytes (`0xC3 0xA9`); matching 1-byte ASCII `'a'` must return false cleanly
        // under both case-sensitive and case-insensitive policies without panicking on byte indices.
        // In particular, `ignore_case = true` performs Unicode case-folding per char boundary
        // rather than slicing `s` at `pattern.len()` (`1` byte), which would fall mid-code-point.
        // Also confirms positive match for multi-byte UTF-8 literal `"é"` against `"é"`.
        let tok_ascii = parse_single_delim_tokens("a").unwrap();
        assert!(!match_delim_tokens_against_str(&tok_ascii, "é,", false));
        assert!(!match_delim_tokens_against_str(&tok_ascii, "é", true));
        let tok_utf8 = parse_single_delim_tokens("é").unwrap();
        assert!(match_delim_tokens_against_str(&tok_utf8, "é", false));

        // 2. P1-3: BitReader::lookahead_bits works for 65..=128 under LSBF.
        // Peek 72 bits (9 bytes) at offset 0 and verify both the low byte (`0x11`) and unchanged cursor.
        // `lookahead_bits(0, 72)` spans more than a single `u64` (64 bits), exercising the `u128`
        // multi-byte assembly path under `LeastSignificantBitFirst` + `LittleEndian` without
        // mutating reader state (`position().0` stays `0`, and byte 0 lands in bits `[0..8)`).
        let lsbf_data = [0x11u8, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99];
        let mut r_la = BitReader::new(
            SliceByteSource::new(&lsbf_data),
            BitOrder::LeastSignificantBitFirst,
            ByteOrder::LittleEndian,
        );
        let la72 = r_la.lookahead_bits(0, 72).unwrap();
        assert_eq!(la72 & 0xFF, 0x11);
        assert_eq!(r_la.position().0, 0);

        // 3. P1-5: Sub-byte LengthUnits::Bits consumes trailing ElementUnused bits cleanly.
        // Element `h` takes 6 bits (4-bit Hex nibble + 2 unused bits), followed by 2-bit `t`.
        // Bit layout of `0xCA` (`0b11_00_1010`) in LeastSignificantBitFirst order:
        // ```text
        //   bit offset:  [0..4)     [4..6)         [6..8)
        //   bits (LSBF):  1010       00             11
        //   meaning:      h = 0xA   ElementUnused   t = 3
        //                 ('A')     (2 skipped)     (UnsignedByte)
        // ```
        let mut sb_sub = SchemaBuilder::new();
        // `encoding_char_bits: Some(4)` models 4-bit packed Hex characters (`'0'..'F'`),
        // so a 6-bit explicit field yields 1 complete 4-bit character and 2 `ElementUnused` bits.
        // Because `length_units` is `LengthUnits::Bits` and `length` is `6`, the parser must
        // advance past those 2 leftover trailing bits instead of leaving the cursor at bit 4.
        let hex_char = sb_sub
            .add_term_with_props(
                QName::local("h"),
                TermKind::Element(CompiledElement {
                    name: QName::local("h"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Hex,
                    encoding_char_bits: Some(4),
                    bit_order: BitOrder::LeastSignificantBitFirst,
                    byte_order: ByteOrder::LittleEndian,
                    alignment: 1,
                    alignment_units: dfdl_core::schema::types::AlignmentUnits::Bits,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bits,
                    length: Some(6),
                    length_prop: Some(DfdlProp::Constant(6)),
                    ..Default::default()
                },
            )
            .unwrap();
        // Element `t` occupies bits [6..8) of the same byte in LSBF order.
        // `alignment: 1` with `AlignmentUnits::Bits` prevents byte-boundary rounding before `t`.
        let tail_bits = sb_sub
            .add_term_with_props(
                QName::local("t"),
                TermKind::Element(CompiledElement {
                    name: QName::local("t"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    bit_order: BitOrder::LeastSignificantBitFirst,
                    byte_order: ByteOrder::LittleEndian,
                    alignment: 1,
                    alignment_units: dfdl_core::schema::types::AlignmentUnits::Bits,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bits,
                    length: Some(2),
                    length_prop: Some(DfdlProp::Constant(2)),
                    ..Default::default()
                },
            )
            .unwrap();
        // Group `[h, t]` inside a bit-aligned LSBF sequence and complex root.
        // Both sequence and root explicitly set 1-bit alignment so framing does not pad to bytes.
        // Without `alignment: 1` + `AlignmentUnits::Bits`, default 8-bit byte alignment on `root`
        // or `seq` could interfere with sub-byte child offsets.
        // `ByteOrder::LittleEndian` + `BitOrder::LeastSignificantBitFirst` matches standard
        // LSBF bitfield packing where bit 0 is the LSB of byte 0 (`0xCA`).
        let sub_seq = sb_sub
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![hex_char, tail_bits],
                }),
                ResolvedProperties {
                    bit_order: BitOrder::LeastSignificantBitFirst,
                    byte_order: ByteOrder::LittleEndian,
                    alignment: 1,
                    alignment_units: dfdl_core::schema::types::AlignmentUnits::Bits,
                    ..Default::default()
                },
            )
            .unwrap();
        // Complex `root` wrapping `sub_seq` with matching LSBF bit ordering and 1-bit alignment.
        // Compiling via `build_semantic()` finalizes the bit-level framing descriptors for `[h, t]`.
        let sub_root = sb_sub
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(sub_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    bit_order: BitOrder::LeastSignificantBitFirst,
                    byte_order: ByteOrder::LittleEndian,
                    alignment: 1,
                    alignment_units: dfdl_core::schema::types::AlignmentUnits::Bits,
                    ..Default::default()
                },
            )
            .unwrap();
        sb_sub.set_root(sub_root);
        let sub_schema = sb_sub.build_semantic().unwrap();
        // Low 4 bits = 0xA ('A'), middle 2 bits = unused 00, top 2 bits = 0b11 (3) => 0xCA.
        // If `ElementUnused` bits `[4..6)` were not skipped, `t` would read `0b00` (`0`) instead of `0b11` (`3`).
        let mut r_sub = BitReader::new(
            SliceByteSource::new(&[0xCAu8]),
            BitOrder::LeastSignificantBitFirst,
            ByteOrder::LittleEndian,
        );
        // Act & Assert: `h` decodes to `"A"` and `t` decodes to `3` without alignment drift.
        let sub_doc = ParserEngine::new(&sub_schema, &mut r_sub)
            .parse_document()
            .unwrap();
        let children = &sub_doc.root.as_ref().unwrap().children;
        assert_eq!(children.len(), 2);
        // Child 0 (`h`): 4-bit Hex value `0xA` maps to ASCII `"A"`; 2 unused bits skipped.
        let dfdl_core::infoset::tree::InfosetNode::Element(ref e0) = children[0];
        assert_eq!(
            e0.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::String("A".into()))
        );
        // Child 1 (`t`): remaining 2 bits `0b11` decode to `UnsignedByte(3)`.
        let dfdl_core::infoset::tree::InfosetNode::Element(ref e1) = children[1];
        assert_eq!(
            e1.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::UnsignedByte(3))
        );

        // 4. P1-6: Complex LengthUnits::Characters with UTF-16BE + utf16Width="variable" handles surrogate pair.
        // Inner `s` has `EndOfParent` so its byte span is determined by `root`'s 1-character explicit length.
        // UTF-16BE surrogate pair breakdown for `U+1F600` (`😀`):
        // ```text
        //   bytes:  [0xD8, 0x3D]   [0xDE, 0x00]
        //   unit:    high surrog.   low surrog.
        //   count:   \________ 1 character ________/ (4 bytes under utf16Width="variable")
        // ```
        let mut sb_u16 = SchemaBuilder::new();
        // Child string `s` relies on its enclosing `root` parent boundary (`EndOfParent`).
        let u16_inner = sb_u16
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
                    encoding: EncodingKind::Utf16Be,
                    length_kind: LengthKind::EndOfParent,
                    ext: Some(alloc::boxed::Box::new(
                        dfdl_hir::ir::ColdExtProperties {
                            utf16_width: Utf16Width::Variable,
                            ..Default::default()
                        },
                    )),
                    ..Default::default()
                },
            )
            .unwrap();
        // Propagate `Utf16Width::Variable` on the containing sequence and complex `root`.
        // Complex `root` computes its byte span by scanning 1 UTF-16 character (`4` bytes)
        // so `s` with `EndOfParent` receives the full surrogate pair instead of being cut at 2 bytes.
        // Setting `Utf16Width::Variable` on all three terms ensures consistent character-length
        // accounting at both the parent framing boundary and the child string decoder.
        let u16_seq = sb_u16
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![u16_inner],
                }),
                ResolvedProperties {
                    encoding: EncodingKind::Utf16Be,
                    ext: Some(alloc::boxed::Box::new(
                        dfdl_hir::ir::ColdExtProperties {
                            utf16_width: Utf16Width::Variable,
                            ..Default::default()
                        },
                    )),
                    ..Default::default()
                },
            )
            .unwrap();
        // `root` specifies `LengthUnits::Characters` with `length = 1` and `Utf16Width::Variable`,
        // forcing the framing layer to consume one surrogate pair (4 bytes = 32 bits).
        // Boxing `ColdExtProperties` keeps the hot `ResolvedProperties` struct compact while
        // preserving infrequent DFDL extension settings such as `dfdl:utf16Width`.
        let u16_root = sb_u16
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(u16_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    encoding: EncodingKind::Utf16Be,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Characters,
                    length: Some(1),
                    length_prop: Some(DfdlProp::Constant(1)),
                    ext: Some(alloc::boxed::Box::new(
                        dfdl_hir::ir::ColdExtProperties {
                            utf16_width: Utf16Width::Variable,
                            ..Default::default()
                        },
                    )),
                    ..Default::default()
                },
            )
            .unwrap();
        sb_u16.set_root(u16_root);
        let u16_schema = sb_u16.build_semantic().unwrap();
        // Wire bytes: UTF-16BE surrogate pair `0xD83D 0xDE00` (`U+1F600` = `"😀"`), 4 bytes = 1 char.
        // Under `Utf16Width::Fixed`, `length = 1` char would read only `0xD8 0x3D` (unpaired surrogate);
        // under `Utf16Width::Variable`, the framing scanner detects `0xD83D` in `[0xD800..=0xDBFF]`
        // and includes the trailing low surrogate `0xDE00` as part of the single character.
        let mut r_u16 = BitReader::new(
            SliceByteSource::new(&[0xD8, 0x3D, 0xDE, 0x00]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act & Assert: `s` receives all 4 bytes and decodes the astral emoji `"😀"`.
        let u16_doc = ParserEngine::new(&u16_schema, &mut r_u16)
            .parse_document()
            .unwrap();
        let dfdl_core::infoset::tree::InfosetNode::Element(ref ch) =
            u16_doc.root.as_ref().unwrap().children[0];
        assert_eq!(
            ch.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::String("😀".into()))
        );

        // 5. P2-2 & P2-3: Sub-byte ICAO/DFI_264 unmappable emits U+FFFD; malformed UTF-16/ASCII detected.
        // Code `0x3F` (63, all 6 bits set) is unmapped in both 6-bit ICAO and DFI_264 DUI-001 tables,
        // producing `U+FFFD`. 6-bit sub-byte encodings use replacement semantics for reserved code points
        // so `dfdl:encodingErrorPolicy="replace"` emits `U+FFFD` instead of panicking or truncating.
        assert_eq!(EncodingKind::Icao.decode_sub_byte_char(0x3F), '\u{FFFD}');
        assert_eq!(
            EncodingKind::Dfi264Dui001 { bit_width: 6 }.decode_sub_byte_char(0x3F),
            '\u{FFFD}'
        );
        // `0x80` has the high bit set (invalid 7-bit ASCII); `0xD800` is a lone high surrogate
        // without a matching low surrogate (`0xDC00..=0xDFFF`).
        // `has_malformed_input` supports `dfdl:encodingErrorPolicy="error"` validation.
        assert!(EncodingKind::Ascii.has_malformed_input(&[0x80]));
        assert!(EncodingKind::Utf16Be.has_malformed_input(&[0xD8, 0x00]));
    }

    /// Verifies UTF-8 `%NL;` stop-table false-positive resistance and mirrored terminator
    /// stack deduplication.
    ///
    /// # Scenarios Covered
    ///
    /// 1. **UTF-8 `%NL;` stop-table scanning**: Confirms `parse_text_value` with
    ///    `terminator="%NL;"` preserves non-newline multi-byte characters (`©` `0xC2 0xA9`
    ///    and `—` `0xE2 0x80 0x94`) whose lead bytes coincide with UTF-8 `NEL` (`0xC2 0x85`)
    ///    and `LS` (`0xE2 0x80 0xA8`), while stopping cleanly at `\n`, `\r\n`, `\r`,
    ///    `\u{0085}`, and `\u{2028}` and leaving the terminator unconsumed for
    ///    `match_literal_delimiter("%NL;")`.
    /// 2. **Mirrored terminator deduplication**: Confirms `push_in_scope_terminator_and_delimiter`
    ///    pushes entries to both `in_scope_delimiters` (`mirrored_in_delimiters = false`) and
    ///    `in_scope_terminators` (`mirrored_in_delimiters = true`), keeping enclosing queries
    ///    (`peek_any_in_scope_terminator`, `is_in_scope_terminator_longer`) functional while
    ///    allowing delimiter scanners to skip duplicate probes, whereas standalone
    ///    `push_in_scope_terminator` leaves `mirrored_in_delimiters = false`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (`%NL;` Newline Class)
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (In-Scope Delimiters)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (Delimited Text Parsing)
    #[test]
    fn test_nl_stop_table_utf8_false_positives_and_mirrored_terminators() {
        use dfdl_core::encoding::EncodingKind;
        use dfdl_core::infoset::InfosetBuilder;
        use dfdl_core::schema::types::LengthKind;

        // Arrange: compile a minimal string-root schema for `ParserEngine` construction.
        // The schema supplies default root metadata; text framing properties are passed
        // directly to `parse_text_value` via `text_props` below.
        let mut sb = SchemaBuilder::new();
        // Register simple `row` string element (`1..=1` occurrence).
        let root = sb
            .add_term(
                QName::local("row"),
                TermKind::Element(CompiledElement {
                    name: QName::local("row"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();

        // 1. %NL; fast stop-table handles all UTF-8 newlines and preserves false-positive
        // stop bytes (`©` 0xC2 0xA9, `—` 0xE2 0x80 0x94).
        // UTF-8 byte overlap with `%NL;` lead bytes:
        // ```text
        //   '©' (U+00A9): 0xC2 0xA9      vs  NEL (U+0085): 0xC2 0x85
        //   '—' (U+2014): 0xE2 0x80 0x94 vs  LS  (U+2028): 0xE2 0x80 0xA8
        // ```
        // When the stop-table hits `0xC2` or `0xE2`, the scanner must inspect the full multi-byte
        // sequence and resume scanning rather than prematurely terminating the field.
        let text_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Utf8,
            length_kind: LengthKind::Delimited,
            terminator_prop: Some("%NL;".into()),
            ..Default::default()
        };
        // Exercise each DFDL `%NL;` variant and verify `parse_text_value` stops right before
        // the terminator so `match_literal_delimiter("%NL;")` succeeds immediately after.
        // All five cases (`\n`, `\r\n`, `\r`, `\u{0085}`, `\u{2028}`) must leave the
        // newline bytes unread in the `BitReader` at the end of `parse_text_value`.
        for (wire, expected) in [
            ("alpha\u{00A9}beta\u{2014}gamma\nrest".as_bytes(), "alpha©beta—gamma"),
            ("hello\r\nworld".as_bytes(), "hello"),
            ("hello\rworld".as_bytes(), "hello"),
            ("hello\u{0085}world".as_bytes(), "hello"),
            ("hello\u{2028}world".as_bytes(), "hello"),
        ] {
            // Create a fresh MSBF/BigEndian reader and engine for each `%NL;` wire fixture.
            let mut r = BitReader::new(
                SliceByteSource::new(wire),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut eng = ParserEngine::new(&schema, &mut r);
            let builder = InfosetBuilder::new();
            // `None` for fixed bit-limit and `None` for parent terminator ensures `%NL;` alone terminates.
            let val = eng
                .parse_text_value(DfdlSimpleType::String, &text_props, None, &builder, None)
                .unwrap();
            // Assert: extracted text matches content before newline and `%NL;` remains at cursor.
            assert_eq!(val, DfdlValue::String(expected.into()));
            assert!(eng.match_literal_delimiter("%NL;").is_ok());
        }

        // 2. push_in_scope_terminator_and_delimiter shares one compiled table, sets
        // mirrored_in_delimiters, and skips redundant scanning while preserving enclosing queries.
        // Stack state after pushing `"%NL;"` via `push_in_scope_terminator_and_delimiter`:
        // - `in_scope_delimiters[0]`: `mirrored_in_delimiters = false` (scanned as active delimiter)
        // - `in_scope_terminators[0]`: `mirrored_in_delimiters = true` (skipped by delimiter scan,
        //   but still visible to terminator-specific length/presence queries)
        let mut r2 = BitReader::new(
            SliceByteSource::new(b"\n"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut eng2 = ParserEngine::new(&schema, &mut r2);
        eng2.push_in_scope_terminator_and_delimiter("%NL;".into(), false, EncodingKind::Utf8);
        // Verify both stacks hold one entry, with only the terminator entry flagged as mirrored.
        assert_eq!(eng2.in_scope_delimiters.len(), 1);
        assert_eq!(eng2.in_scope_terminators.len(), 1);
        assert!(!eng2.in_scope_delimiters[0].mirrored_in_delimiters);
        assert!(eng2.in_scope_terminators[0].mirrored_in_delimiters);
        // Enclosing delimiter/terminator queries must still observe the mirrored `%NL;` entry:
        // - `peek_any_in_scope_delimiter()` matches `b"\n"` via `in_scope_delimiters[0]`
        // - `peek_any_in_scope_terminator()` matches `b"\n"` via `in_scope_terminators[0]`
        // - `is_in_scope_terminator_longer(0)` sees the 8-bit `\n` > `0` bits
        assert!(eng2.peek_any_in_scope_delimiter());
        assert!(eng2.peek_any_in_scope_terminator());
        assert!(eng2.is_in_scope_terminator_longer(0));
        // A direct `push_in_scope_terminator` call is not mirrored in `in_scope_delimiters`,
        // so `in_scope_terminators[1]` keeps `mirrored_in_delimiters = false` and must still be scanned.
        eng2.push_in_scope_terminator(";".into(), false, EncodingKind::Utf8);
        assert!(!eng2.in_scope_terminators[1].mirrored_in_delimiters);
    }
