//! Byte, character, and sub-byte delimiter scanning and lookahead helpers for `ParserEngine`.
//!
//! # Architecture Role
//!
//! Implements the low-level bitstream matching primitives consumed by higher-level parser
//! components (elements, sequences, choices, and escape-scheme scanners). Specifically, this
//! module provides:
//! - Literal and DFDL entity token matching (`match_single_delim_tokens_on`,
//!   `match_compiled_tokens_on`, `match_literal_delimiter`) across byte-aligned, unaligned,
//!   variable-width (`Utf8`, `Utf16*`, `Utf32*`), single-byte, and sub-byte bit-packed encodings.
//! - Zero-allocation fast paths for byte-aligned 7-bit ASCII literals and `%NL;` probes
//!   (`peek_nl_bits_fast`).
//! - Longest-match delimiter alternative resolution and enclosing-delimiter / terminator
//!   preemption lookahead (`peek_compiled_delimiter_bits_on`, `peek_literal_delimiter_bits_on`,
//!   `find_longer_in_scope_terminator`, `match_own_terminator`).
//! - Lookahead predicates for `trailingEmpty` / `trailingEmptyStrict` separator scanning
//!   (`peek_only_separators_to_group_end`, `peek_one_or_more_separators_to_group_end`).
//!
//! # Fast-Path Hierarchy
//!
//! Hot-path delimiter probes (`match_literal_delimiter`, `peek_compiled_delimiter_bits_on`,
//! `peek_literal_delimiter_bits_on`) evaluate layers in increasing cost order:
//! 1. **Empty / standalone `%NL;`**: immediate return on empty strings, or 3-byte aligned
//!    `peek_nl_bits_fast` lookahead for `LF`, `CRLF`, `CR`, `NEL`, and `LS`.
//! 2. **Byte-aligned 7-bit ASCII literal**: zero-copy `peek_bytes` + byte equality (or
//!    `eq_ignore_ascii_case`) followed by `skip_bits(len * 8)`.
//! 3. **Single-alternative token/compiled sequence**: parses or reads a single alternative
//!    directly without allocating or comparing competing alternatives.
//! 4. **Multi-alternative longest-match scan**: checkpoints and probes every alternative,
//!    selecting the strictly longest match (`consumed > best`).
//!
//! # Key Invariants
//!
//! - **Atomic mismatch rollback**: Matching and peeking routines checkpoint `BitReader` state
//!   and restore the exact bit position on mismatch (or always on peek), leaving the reader
//!   unmodified when a probe fails.
//! - **Inherent encoding bit-order switching**: Encodings with a required `BitOrder`
//!   (`encoding_required_bit_order`) switch `reader.bit_order()` for token matching after
//!   verifying byte alignment and restore the prior bit order upon byte-aligned completion.
//! - **Greedy whitespace and longest-match precedence**: `%WSP*;` and `%WSP+;` consume all
//!   contiguous DFDL whitespace without backtracking, while multi-alternative delimiters select
//!   the alternative consuming the most bits (`DFDL 1.0 §12.3.2`).
//! - **Exact `%NL;` semantics**: Matches `CRLF`, `LF`, `CR`, `NEL` (`U+0085`), and `LS`
//!   (`U+2028`) when representable in the delimiter encoding, excluding `U+2029` (`PS`).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (DFDL String Literals and Entities)
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Bit Order)
//! - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (Character Encoding Error Handling and Bit Order)
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Properties for Delimiters)
//! - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (Delimiter Scanning Semantics)
//! - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (Sequence Separator Suppression Policies)

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::io::traits::ByteSource;
use dfdl_sir::semantic::{
    parse_single_delim_tokens, split_delimiter_alternatives, CompiledDelimToken, CompiledDelimiter,
    DelimToken,
};

use super::super::ParserEngine;

impl<'a> ParserEngine<'a> {
    /// Returns `true` if `delimiter` is a non-empty literal ASCII/UTF-8 delimiter with no
    /// whitespace alternatives, DFDL `%` entities, or escape backslashes.
    ///
    /// Delegates to `dfdl_sir::semantic::is_simple_ascii_delimiter` to identify strings
    /// eligible for zero-allocation byte-slice comparisons on byte-aligned `Utf8`/`Ascii` streams.
    ///
    /// # Arguments
    ///
    /// - `delimiter`: Raw DFDL delimiter property literal to classify.
    ///
    /// # Returns
    ///
    /// `true` when `delimiter` can be matched as an exact single-alternative byte literal.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
    #[inline]
    pub(crate) fn is_simple_ascii_delimiter(delimiter: &str) -> bool {
        dfdl_sir::semantic::is_simple_ascii_delimiter(delimiter)
    }

    /// Matches `expected_bytes` (interpreted as UTF-8 text) against `reader` under a sub-byte
    /// bit-packed encoding of `cb` bits per character.
    ///
    /// Iterates over each Unicode scalar in `expected_bytes`, reads `cb` bits from `reader`,
    /// decodes it strictly using `decode_sub_byte_char_strict`, and compares against the
    /// expected character (applying Unicode `to_lowercase()` folding when `ignore_case` is `true`).
    /// Does not roll back `reader` on partial mismatch; callers manage checkpoints.
    ///
    /// # Arguments
    ///
    /// - `reader`: Active `BitReader` positioned at the start of the candidate delimiter bits.
    /// - `delim_encoding`: Sub-byte `EncodingKind` (such as 5-bit, 6-bit, or 7-bit packed encodings).
    /// - `cb`: Fixed bit width per character (`encoding_char_bits(delim_encoding)`).
    /// - `expected_bytes`: UTF-8 bytes representing the expected delimiter literal.
    /// - `ignore_case`: Whether to perform case-insensitive matching (`dfdl:ignoreCase`).
    ///
    /// # Returns
    ///
    /// `Ok(())` after advancing `reader` by `chars * cb` bits on an exact match.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` if `expected_bytes` is invalid UTF-8, if fewer than `cb`
    /// bits remain at EOF, if the decoded bit pattern is invalid in `delim_encoding`, or if any
    /// character fails to match.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    fn match_sub_byte_on(
        reader: &mut dfdl_core::io::bitstream::BitReader<dyn ByteSource + '_>,
        delim_encoding: &dfdl_core::encoding::EncodingKind,
        cb: usize,
        expected_bytes: &[u8],
        ignore_case: bool,
    ) -> DFDLResult<()> {
        // Sub-byte encodings require decoding UTF-8 expected bytes scalar-by-scalar.
        let Ok(expected_str) = core::str::from_utf8(expected_bytes) else {
            return Err(DFDLError::parse_static(
                dfdl_core::ParseKind::DelimiterMismatch,
                "Delimiter mismatch in bitstream",
            ));
        };
        // Consume `cb` bits per Unicode scalar in delimiter order under `reader.bit_order()`.
        for expected in expected_str.chars() {
            // Read the fixed-width bit code for the next character in the bitstream.
            let code = reader.read_bits(cb).map_err(|_| {
                // Fewer than `cb` bits remain before EOF.
                DFDLError::parse_static(
                    dfdl_core::ParseKind::DelimiterMismatch,
                    "Delimiter mismatch: end of data reached",
                )
            })?;
            // Reject unmapped/out-of-range sub-byte code points strictly rather than substituting U+FFFD.
            let Some(actual) =
                dfdl_core::encoding::decode_sub_byte_char_strict(code, delim_encoding)
            else {
                return Err(DFDLError::parse_static(
                    dfdl_core::ParseKind::DelimiterMismatch,
                    "Delimiter mismatch in bitstream",
                ));
            };
            // Apply Unicode lowercase iterator equality when `dfdl:ignoreCase="yes"`,
            // which handles multi-code-point lowercase expansions accurately.
            let same = if ignore_case {
                actual.to_lowercase().eq(expected.to_lowercase())
            } else {
                actual == expected
            };
            if !same {
                // Caller retains its checkpoint and rolls back on failure.
                return Err(DFDLError::parse_static(
                    dfdl_core::ParseKind::DelimiterMismatch,
                    "Delimiter mismatch in bitstream",
                ));
            }
        }
        Ok(())
    }

    /// Matches a pre-encoded byte `slice` against `reader`, using a zero-copy `peek_bytes`
    /// comparison when byte-aligned and falling back to 8-bit `read_bits` reads otherwise.
    ///
    /// When `ignore_case` is `true`, bytes are compared via `eq_ignore_ascii_case`; callers must
    /// ensure non-ASCII case folding is handled by `match_str_ignore_case_on` prior to calling
    /// this routine. Does not roll back `reader` on partial unaligned failure; callers manage
    /// checkpoints.
    ///
    /// # Arguments
    ///
    /// - `reader`: Active `BitReader` at the candidate delimiter position.
    /// - `slice`: Exact target byte sequence in the active delimiter encoding.
    /// - `ignore_case`: Whether to compare bytes using ASCII case folding.
    ///
    /// # Returns
    ///
    /// `Ok(())` after advancing `reader` by `slice.len() * 8` bits.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` on byte mismatch or premature end of bitstream.
    fn match_byte_slice_on(
        reader: &mut dfdl_core::io::bitstream::BitReader<dyn ByteSource + '_>,
        slice: &[u8],
        ignore_case: bool,
    ) -> DFDLResult<()> {
        // Byte-aligned fast path: compare directly against contiguous buffered bytes and skip bits.
        if reader.is_byte_aligned() {
            if let Some(buf) = reader.peek_bytes(slice.len()) {
                // Only take the fast path when the peek buffer holds the entire target slice;
                // shorter buffers near EOF or chunk boundaries fall through to `read_bits(8)`.
                if buf.len() >= slice.len() {
                    if let Some(cand) = buf.get(..slice.len()) {
                        let matched = if ignore_case {
                            cand.eq_ignore_ascii_case(slice)
                        } else {
                            cand == slice
                        };
                        // Advance bit cursor only after verifying all bytes in the peeked slice match.
                        return if matched {
                            reader.skip_bits(slice.len().saturating_mul(8))
                        } else {
                            Err(DFDLError::parse_static(
                                dfdl_core::ParseKind::DelimiterMismatch,
                                "Delimiter mismatch in bitstream",
                            ))
                        };
                    }
                }
            }
        }
        // Fallback path for unaligned bit positions or streams that cannot peek the full slice.
        // `read_bits(8)` extracts each octet respecting the reader's active `BitOrder`.
        for &b in slice {
            let actual = reader.read_bits(8).map_err(|_| {
                DFDLError::parse_static(
                    dfdl_core::ParseKind::DelimiterMismatch,
                    "Delimiter mismatch: end of data reached",
                )
            })? as u8;
            // ASCII case folding suffices here; non-ASCII case folding routes through `match_str_ignore_case_on`.
            let matches = if ignore_case {
                actual.eq_ignore_ascii_case(&b)
            } else {
                actual == b
            };
            if !matches {
                return Err(DFDLError::parse_static(
                    dfdl_core::ParseKind::DelimiterMismatch,
                    "Delimiter mismatch in bitstream",
                ));
            }
        }
        Ok(())
    }

    /// Matches a single exact Unicode scalar `expected` from `reader` under `delim_encoding`
    /// (case-sensitively).
    ///
    /// Dispatches across three encoding classes:
    /// 1. Sub-byte encodings (`encoding_char_bits`): reads `cb` bits and compares strictly.
    /// 2. 7-bit ASCII characters (`<= 0x7F`) in ASCII-superset 8-bit encodings: reads one octet
    ///    directly with zero allocation.
    /// 3. All other characters/encodings: verifies `expected` is representable via
    ///    `find_unmappable_char`, encodes it with `encode_text_string`, and calls
    ///    `match_byte_slice_on`.
    ///
    /// # Arguments
    ///
    /// - `reader`: Active `BitReader` at the start of the candidate character.
    /// - `delim_encoding`: Encoding used to represent the delimiter on the wire.
    /// - `expected`: Exact Unicode scalar value expected next in the stream.
    ///
    /// # Returns
    ///
    /// `Ok(())` after consuming the encoded representation of `expected`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` if `expected` is unmappable in `delim_encoding`, on EOF,
    /// or when the decoded/encoded stream bytes do not match `expected`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    fn match_delim_char_on(
        reader: &mut dfdl_core::io::bitstream::BitReader<dyn ByteSource + '_>,
        delim_encoding: &dfdl_core::encoding::EncodingKind,
        expected: char,
    ) -> DFDLResult<()> {
        // Sub-byte bit-packed encodings decode one `cb`-bit code unit strictly.
        if let Some(cb) = dfdl_core::encoding::encoding_char_bits(delim_encoding) {
            let code = reader.read_bits(cb).map_err(|_| {
                DFDLError::parse_static(
                    dfdl_core::ParseKind::DelimiterMismatch,
                    "Delimiter mismatch: end of data reached",
                )
            })?;
            if dfdl_core::encoding::decode_sub_byte_char_strict(code, delim_encoding)
                == Some(expected)
            {
                return Ok(());
            }
            return Err(DFDLError::parse_static(
                dfdl_core::ParseKind::DelimiterMismatch,
                "Delimiter mismatch in bitstream",
            ));
        }
        // Fast path for 7-bit ASCII characters in single-byte ASCII-superset encodings
        // (EBCDIC variants are excluded because their ASCII byte values differ).
        if (expected as u32) <= 0x7F
            && matches!(
                delim_encoding,
                dfdl_core::encoding::EncodingKind::Utf8
                    | dfdl_core::encoding::EncodingKind::Ascii
                    | dfdl_core::encoding::EncodingKind::Iso8859_1
                    | dfdl_core::encoding::EncodingKind::Iso8859_13
                    | dfdl_core::encoding::EncodingKind::Cp1252
            )
        {
            let b = reader.read_bits(8).map_err(|_| {
                DFDLError::parse_static(
                    dfdl_core::ParseKind::DelimiterMismatch,
                    "Delimiter mismatch: end of data reached",
                )
            })? as u8;
            if b == expected as u8 {
                return Ok(());
            }
            return Err(DFDLError::parse_static(
                dfdl_core::ParseKind::DelimiterMismatch,
                "Delimiter mismatch in bitstream",
            ));
        }
        // General path: encode the character into `delim_encoding` bytes if representable.
        // Uses a 4-byte stack buffer to hold the UTF-8 encoding of `expected` without allocation.
        let mut buf = [0u8; 4];
        let ch_str = expected.encode_utf8(&mut buf);
        // Unmappable delimiter characters must fail matching rather than emitting substitution bytes.
        if dfdl_core::encoding::find_unmappable_char(ch_str, delim_encoding).is_some() {
            return Err(DFDLError::parse_static(
                dfdl_core::ParseKind::DelimiterMismatch,
                "Delimiter mismatch in bitstream",
            ));
        }
        // `match_delim_char_on` is always case-sensitive; ignore-case uses `match_str_ignore_case_on`.
        let encoded = dfdl_core::encoding::try_encode_text_string(ch_str, delim_encoding)?;
        Self::match_byte_slice_on(reader, &encoded, false)
    }

    /// Reads one decoded Unicode scalar value from `reader` under `delim_encoding`,
    /// rolling back on EOF or invalid encoding so callers can safely backtrack.
    ///
    /// Handles sub-byte packed encodings, variable-length `Utf8` sequences (1–4 bytes),
    /// `Utf16Be`/`Utf16Le` BMP code units and surrogate pairs, `Utf32Be`/`Utf32Le` 32-bit
    /// scalars, and single-byte character sets (ASCII, ISO-8859-*, CP1252, EBCDIC variants).
    ///
    /// # Arguments
    ///
    /// - `reader`: Active `BitReader` positioned at the start of the next encoded character.
    /// - `delim_encoding`: Encoding governing how bits/bytes map to Unicode scalar values.
    ///
    /// # Returns
    ///
    /// `Some(ch)` and advances `reader` past that character on success, or `None` with
    /// `reader` rolled back to its entry checkpoint on EOF or malformed byte sequences.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    fn read_one_char_on(
        reader: &mut dfdl_core::io::bitstream::BitReader<dyn ByteSource + '_>,
        delim_encoding: &dfdl_core::encoding::EncodingKind,
    ) -> Option<char> {
        // Capture entry bit position so every error/EOF branch restores `reader` atomically.
        let cp = reader.checkpoint();
        // Sub-byte encodings consume exactly `cb` bits per character.
        if let Some(cb) = dfdl_core::encoding::encoding_char_bits(delim_encoding) {
            let Ok(code) = reader.read_bits(cb) else {
                let _ = reader.rollback(cp);
                return None;
            };
            let ch_opt = dfdl_core::encoding::decode_sub_byte_char_strict(code, delim_encoding);
            if ch_opt.is_none() {
                let _ = reader.rollback(cp);
            }
            return ch_opt;
        }
        match delim_encoding {
            dfdl_core::encoding::EncodingKind::Utf8 => {
                // Decode UTF-8 leading byte to determine 1-, 2-, 3-, or 4-byte sequence width.
                let Ok(b0_u64) = reader.read_bits(8) else {
                    let _ = reader.rollback(cp);
                    return None;
                };
                let b0 = b0_u64 as u8;
                // 1-byte US-ASCII code point (`0x00..=0x7F`).
                if b0 < 0x80 {
                    return Some(b0 as char);
                }
                // Determine expected sequence width from the centralized UTF-8 lead-byte helper.
                let seq_len = dfdl_core::encoding::utf8_sequence_len(b0);
                if seq_len == 1 {
                    // Invalid UTF-8 lead byte (e.g., stray continuation `0x80..=0xBF` or `0xF5..`).
                    let _ = reader.rollback(cp);
                    return None;
                }
                let mut utf8_buf = [0u8; 4];
                utf8_buf[0] = b0;
                // Read remaining `seq_len - 1` continuation bytes, rolling back if truncated at EOF.
                for slot in utf8_buf.get_mut(1..seq_len).unwrap_or(&mut []) {
                    let Ok(bx) = reader.read_bits(8) else {
                        let _ = reader.rollback(cp);
                        return None;
                    };
                    *slot = bx as u8;
                }
                // Validate overlong/surrogate/out-of-range sequences via `str::from_utf8`.
                if let Some(ch) = core::str::from_utf8(utf8_buf.get(..seq_len).unwrap_or(&[]))
                    .ok()
                    .and_then(|s| s.chars().next())
                {
                    Some(ch)
                } else {
                    let _ = reader.rollback(cp);
                    None
                }
            }
            dfdl_core::encoding::EncodingKind::Utf16Be
            | dfdl_core::encoding::EncodingKind::Utf16Le => {
                // Read the first 16-bit code unit in the configured endianness.
                let (Ok(b0), Ok(b1)) = (reader.read_bits(8), reader.read_bits(8)) else {
                    let _ = reader.rollback(cp);
                    return None;
                };
                let pair = [b0 as u8, b1 as u8];
                // Assemble UTF-16 code unit according to BE vs LE byte order.
                let u1 = if *delim_encoding == dfdl_core::encoding::EncodingKind::Utf16Be {
                    u16::from_be_bytes(pair)
                } else {
                    u16::from_le_bytes(pair)
                };
                // High surrogate (`0xD800..=0xDBFF`): read trailing low surrogate code unit.
                if (0xD800..=0xDBFF).contains(&u1) {
                    if let (Ok(b2), Ok(b3)) = (reader.read_bits(8), reader.read_bits(8)) {
                        let p2 = [b2 as u8, b3 as u8];
                        let u2 = if *delim_encoding == dfdl_core::encoding::EncodingKind::Utf16Be {
                            u16::from_be_bytes(p2)
                        } else {
                            u16::from_le_bytes(p2)
                        };
                        // `decode_utf16` returns `Err` when `u2` is not in `0xDC00..=0xDFFF`.
                        if let Some(Ok(ch)) = char::decode_utf16([u1, u2]).next() {
                            return Some(ch);
                        }
                    }
                    let _ = reader.rollback(cp);
                    return None;
                }
                // Reject unpaired low surrogates (`0xDC00..=0xDFFF`) via `char::from_u32`.
                if let Some(ch) = char::from_u32(u32::from(u1)) {
                    Some(ch)
                } else {
                    let _ = reader.rollback(cp);
                    None
                }
            }
            dfdl_core::encoding::EncodingKind::Utf32Be
            | dfdl_core::encoding::EncodingKind::Utf32Le => {
                // Read 4 bytes and convert to a Unicode scalar value in configured endianness.
                let mut quad = [0u8; 4];
                for slot in &mut quad {
                    let Ok(b) = reader.read_bits(8) else {
                        let _ = reader.rollback(cp);
                        return None;
                    };
                    *slot = b as u8;
                }
                // Assemble 32-bit code point and validate it is a legal Unicode scalar.
                let unit = if *delim_encoding == dfdl_core::encoding::EncodingKind::Utf32Be {
                    u32::from_be_bytes(quad)
                } else {
                    u32::from_le_bytes(quad)
                };
                if let Some(ch) = char::from_u32(unit) {
                    Some(ch)
                } else {
                    let _ = reader.rollback(cp);
                    None
                }
            }
            _ => {
                // Single-byte encodings (ASCII, ISO-8859-*, CP1252, EBCDIC): decode 1 octet.
                let Ok(b0) = reader.read_bits(8) else {
                    let _ = reader.rollback(cp);
                    return None;
                };
                let byte = [b0 as u8];
                let ch_opt = dfdl_core::encoding::decode_text_bytes(&byte, delim_encoding)
                    .ok()
                    .and_then(|s| s.chars().next());
                // Roll back if the byte is unmapped or invalid in `delim_encoding`.
                if ch_opt.is_none() {
                    let _ = reader.rollback(cp);
                }
                ch_opt
            }
        }
    }

    /// Matches `expected` character-by-character using Unicode case folding across any encoding.
    ///
    /// Decodes one scalar at a time via `read_one_char_on` and compares `to_lowercase()`
    /// iterators against each character of `expected`. Rolls `reader` back atomically to `cp`
    /// if EOF, invalid encoding, or a character mismatch occurs.
    ///
    /// # Arguments
    ///
    /// - `reader`: Active `BitReader` positioned at the start of the candidate text.
    /// - `delim_encoding`: Character encoding active for the delimiter.
    /// - `expected`: Expected UTF-8 string literal to match case-insensitively.
    ///
    /// # Returns
    ///
    /// `Ok(())` after advancing past all matched characters in `reader`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` (after rolling back `reader`) if decoding fails or any
    /// character differs after Unicode lowercase folding.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (`dfdl:ignoreCase`)
    fn match_str_ignore_case_on(
        reader: &mut dfdl_core::io::bitstream::BitReader<dyn ByteSource + '_>,
        delim_encoding: &dfdl_core::encoding::EncodingKind,
        expected: &str,
    ) -> DFDLResult<()> {
        // Save entry position so any partial multi-character prefix match rolls back cleanly.
        let cp = reader.checkpoint();
        for exp_ch in expected.chars() {
            // Decode one character from the stream; restore checkpoint on EOF or decode error.
            let Some(actual_ch) = Self::read_one_char_on(reader, delim_encoding) else {
                let _ = reader.rollback(cp);
                return Err(DFDLError::parse_static(
                    dfdl_core::ParseKind::DelimiterMismatch,
                    "Delimiter mismatch in bitstream",
                ));
            };
            // Compare full Unicode lowercase expansions to handle multi-char folds (e.g. 'ß').
            if !actual_ch.to_lowercase().eq(exp_ch.to_lowercase()) {
                // Mismatch after reading >= 1 character: roll back to `cp` before returning.
                let _ = reader.rollback(cp);
                return Err(DFDLError::parse_static(
                    dfdl_core::ParseKind::DelimiterMismatch,
                    "Delimiter mismatch in bitstream",
                ));
            }
        }
        Ok(())
    }

    /// Consumes exactly ONE DFDL whitespace character (`DFDL 1.0 §6.3.1` Table 2).
    ///
    /// Uses an 8-bit fast path for `EncodingKind::Ascii` matching `0x20`, `0x09` (`\t`),
    /// `0x0A` (`\n`), `0x0B` (`VT`), `0x0C` (`FF`), and `0x0D` (`\r`), and delegates all other
    /// encodings to `read_one_char_on` + `super::is_dfdl_whitespace` (which covers all Unicode
    /// DFDL whitespace code points such as `U+0085`, `U+00A0`, `U+2028`, `U+2029`, `U+3000`).
    ///
    /// # Arguments
    ///
    /// - `reader`: Active `BitReader` at the candidate whitespace position.
    /// - `delim_encoding`: Character encoding active for the delimiter.
    ///
    /// # Returns
    ///
    /// `true` if one whitespace character was consumed; `false` with `reader` rolled back to its
    /// entry checkpoint otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
    fn consume_one_wsp_on(
        reader: &mut dfdl_core::io::bitstream::BitReader<dyn ByteSource + '_>,
        delim_encoding: &dfdl_core::encoding::EncodingKind,
    ) -> bool {
        let cp = reader.checkpoint();
        // ASCII fast path avoids full `EncodingKind` dispatch for the 6 ASCII whitespace bytes.
        if matches!(delim_encoding, dfdl_core::encoding::EncodingKind::Ascii) {
            let Ok(b0) = reader.read_bits(8) else {
                let _ = reader.rollback(cp);
                return false;
            };
            let ok = matches!(b0 as u8, b' ' | b'\t' | b'\n' | 0x0B | 0x0C | b'\r');
            if !ok {
                let _ = reader.rollback(cp);
            }
            return ok;
        }
        // General path: decode one character and test against DFDL §6.3.1.2 Table 2.
        if let Some(ch) = Self::read_one_char_on(reader, delim_encoding) {
            if super::is_dfdl_whitespace(ch) {
                return true;
            }
        }
        let _ = reader.rollback(cp);
        false
    }

    /// Fast byte-aligned `%NL;` probe using `reader.peek_bytes(3)`.
    ///
    /// Inspects up to 3 lookahead bytes without mutating `reader` when `reader.is_byte_aligned()`
    /// and `delim_encoding` is one of `Utf8`, `Ascii`, `Cp1252`, `Iso8859_1`, or `Iso8859_13`.
    /// Recognizes `LF` (`8` bits), `CRLF` (`16` bits), `CR` (`8` bits), `UTF-8` `NEL` (`16` bits,
    /// `0xC2 0x85`), `UTF-8` `LS` (`24` bits, `0xE2 0x80 0xA8`), and `ISO-8859-1`/`13` `NEL`
    /// (`8` bits, `0x85`).
    ///
    /// # Arguments
    ///
    /// - `reader`: Borrowed `BitReader` positioned at the candidate newline.
    /// - `delim_encoding`: Active delimiter `EncodingKind`.
    ///
    /// # Returns
    ///
    /// - `Some(Some(bits))`: Definite `%NL;` match of `8`, `16`, or `24` bits.
    /// - `Some(None)`: Definite non-match (including EOF with `remaining_bytes() == 0`).
    /// - `None`: Caller must fall back to general checkpointed matching (unaligned reader,
    ///   unsupported encoding, or insufficient peek window before EOF).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (`%NL;` entity)
    #[inline]
    fn peek_nl_bits_fast(
        reader: &dfdl_core::io::bitstream::BitReader<dyn ByteSource + '_>,
        delim_encoding: &dfdl_core::encoding::EncodingKind,
    ) -> Option<Option<usize>> {
        // Only handle byte-aligned single-byte/UTF-8 encodings where `%NL;` fits in <= 3 bytes.
        if !reader.is_byte_aligned()
            || !matches!(
                delim_encoding,
                dfdl_core::encoding::EncodingKind::Utf8
                    | dfdl_core::encoding::EncodingKind::Ascii
                    | dfdl_core::encoding::EncodingKind::Cp1252
                    | dfdl_core::encoding::EncodingKind::Iso8859_1
                    | dfdl_core::encoding::EncodingKind::Iso8859_13
            )
        {
            return None;
        }
        // Obtain up to 3 lookahead bytes; `None` delegates to checkpointed multi-byte matching.
        let slice = reader.peek_bytes(3)?;
        let rem = reader.remaining_bytes();
        // Empty peek slice is a definite mismatch at true EOF, or unknown if more bytes exist.
        let Some(&b0) = slice.first() else {
            return if rem == 0 { Some(None) } else { None };
        };
        match b0 {
            // Standalone `\n` (LF) is always an 8-bit `%NL;` match with no multi-byte extension.
            b'\n' => Some(Some(8)),
            b'\r' => {
                // Prefer longest-match CRLF (16 bits) when `\n` follows `\r`; return standalone CR
                // only when a second byte was peeked or the stream genuinely ends after `\r`.
                if slice.get(1) == Some(&b'\n') {
                    Some(Some(16))
                } else if slice.len() >= 2 || rem <= 1 {
                    Some(Some(8))
                } else {
                    // Peek buffer ended right after `\r` while more bytes remain; fall back safely.
                    None
                }
            }
            0xC2 if *delim_encoding == dfdl_core::encoding::EncodingKind::Utf8 => {
                // UTF-8 U+0085 (NEL) = 0xC2 0x85.
                if slice.get(1) == Some(&0x85) {
                    Some(Some(16))
                } else if slice.len() >= 2 || rem <= 1 {
                    Some(None)
                } else {
                    // Incomplete 2-byte lookahead across a buffer boundary; fall back.
                    None
                }
            }
            0xE2 if *delim_encoding == dfdl_core::encoding::EncodingKind::Utf8 => {
                // UTF-8 U+2028 (LS) = 0xE2 0x80 0xA8; U+2029 (PS = 0xE2 0x80 0xA9) is excluded.
                if slice.get(1) == Some(&0x80) && slice.get(2) == Some(&0xA8) {
                    Some(Some(24))
                } else if slice.len() >= 3 || rem <= 2 {
                    Some(None)
                } else {
                    // Incomplete 3-byte lookahead across a buffer boundary; fall back.
                    None
                }
            }
            0x85 if matches!(
                delim_encoding,
                dfdl_core::encoding::EncodingKind::Iso8859_1
                    | dfdl_core::encoding::EncodingKind::Iso8859_13
            ) =>
            {
                // Single-byte 0x85 is NEL in ISO-8859-1 and ISO-8859-13 (not in ASCII or CP1252).
                Some(Some(8))
            }
            // Lead byte cannot begin any valid `%NL;` sequence in this encoding.
            _ => Some(None),
        }
    }

    /// Matches a single non-literal `DelimToken` (character-class, control entity, whitespace
    /// class, raw byte, or numeric character reference) against `reader` under `delim_encoding`.
    ///
    /// - `DelimToken::NL`: tries `peek_nl_bits_fast` when `nl_candidates` is absent, otherwise
    ///   probes sub-byte encodings (`\r\n`, `\n`, `\r`), pre-encoded `nl_candidates`, or
    ///   encoding-specific newline byte sequences in longest-match order (`CRLF` before `CR`).
    /// - Control character entities (`CR`, `LF`, `NEL`, `LS`, `FF`, `VT`, `SP`, `HT`, `NUL`):
    ///   delegate to `match_delim_char_on`.
    /// - `DelimToken::ES`: matches zero bits without advancing `reader`.
    /// - `DelimToken::WSP`, `WSPStar`, `WSPPlus`: consume 1, `0+`, or `1+` DFDL whitespace
    ///   characters greedily via `consume_one_wsp_on`.
    /// - `DelimToken::RawByte`: matches an exact 8-bit octet independent of encoding.
    /// - `DelimToken::CharRef`: validates the Unicode scalar (`char::from_u32`), applies Unicode
    ///   case folding if `ignore_case`, or reads 8 bits directly for ASCII/Latin-1 single-byte fast paths.
    ///
    /// # Arguments
    ///
    /// - `reader`: Active `BitReader` positioned at the token boundary.
    /// - `delim_encoding`: Encoding governing character decoding/encoding.
    /// - `token`: Non-literal `DelimToken` variant to match (`Literal` is a no-op here).
    /// - `ignore_case`: Whether `CharRef` matching ignores Unicode case (`dfdl:ignoreCase`).
    /// - `nl_candidates`: Optional pre-encoded `%NL;` byte alternatives from `CompiledDelimiter`.
    ///
    /// # Returns
    ///
    /// `Ok(())` after advancing `reader` past the matched token.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` on delimiter mismatch, unmappable scalar, or premature EOF.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    fn match_non_literal_token_on(
        reader: &mut dfdl_core::io::bitstream::BitReader<dyn ByteSource + '_>,
        delim_encoding: &dfdl_core::encoding::EncodingKind,
        token: &DelimToken,
        ignore_case: bool,
        nl_candidates: Option<&[Vec<u8>]>,
    ) -> DFDLResult<()> {
        match token {
            // Literal tokens are handled directly by `match_single_delim_tokens_on` / `match_compiled_tokens_on`.
            DelimToken::Literal(_) => {}
            DelimToken::NL => {
                // Fast byte-aligned peek path when no pre-compiled candidate table is supplied.
                if nl_candidates.is_none() {
                    if let Some(res) = Self::peek_nl_bits_fast(reader, delim_encoding) {
                        return match res {
                            Some(bits) => reader.skip_bits(bits),
                            None => Err(DFDLError::parse_static(
                                dfdl_core::ParseKind::DelimiterMismatch,
                                "Delimiter mismatch in bitstream",
                            )),
                        };
                    }
                }
                let cp = reader.checkpoint();
                // Sub-byte encodings match CRLF, LF, or CR decoded at `cb` bits per character.
                if let Some(cb) = dfdl_core::encoding::encoding_char_bits(delim_encoding) {
                    let mut matched = false;
                    // Probe CRLF before LF/CR to honor longest-match preference in sub-byte streams.
                    for cand in [&b"\r\n"[..], &b"\n"[..], &b"\r"[..]] {
                        let trial = reader.checkpoint();
                        if Self::match_sub_byte_on(reader, delim_encoding, cb, cand, false).is_ok()
                        {
                            matched = true;
                            break;
                        }
                        let _ = reader.rollback(trial);
                    }
                    if !matched {
                        // Restore entry cursor before reporting `%NL;` mismatch.
                        let _ = reader.rollback(cp);
                        return Err(DFDLError::parse_static(
                            dfdl_core::ParseKind::DelimiterMismatch,
                            "Delimiter mismatch in bitstream",
                        ));
                    }
                    return Ok(());
                }

                let mut matched = false;
                // Prefer pre-encoded `%NL;` candidates from `CompiledDelimiter` (ordered longest-first).
                if let Some(pre) = nl_candidates {
                    for encoded in pre {
                        let trial = reader.checkpoint();
                        if Self::match_byte_slice_on(reader, encoded, false).is_ok() {
                            matched = true;
                            break;
                        }
                        let _ = reader.rollback(trial);
                    }
                } else {
                    match delim_encoding {
                        dfdl_core::encoding::EncodingKind::Utf8 => {
                            // DFDL §6.3.1.2 Table 2: %NL; does NOT match U+2029.
                            // Probe CRLF (2 bytes) before LF/CR (1 byte), NEL (2 bytes), and LS (3 bytes).
                            let cands: [&[u8]; 5] =
                                [b"\r\n", b"\n", b"\r", &[0xC2, 0x85], &[0xE2, 0x80, 0xA8]];
                            for cand in cands {
                                let trial = reader.checkpoint();
                                if Self::match_byte_slice_on(reader, cand, false).is_ok() {
                                    matched = true;
                                    break;
                                }
                                let _ = reader.rollback(trial);
                            }
                        }
                        dfdl_core::encoding::EncodingKind::Ascii
                        | dfdl_core::encoding::EncodingKind::Cp1252 => {
                            // Neither ASCII nor Windows-1252 maps U+0085 (NEL) or U+2028 (LS) at 0x85.
                            for cand in [&b"\r\n"[..], &b"\n"[..], &b"\r"[..]] {
                                let trial = reader.checkpoint();
                                if Self::match_byte_slice_on(reader, cand, false).is_ok() {
                                    matched = true;
                                    break;
                                }
                                let _ = reader.rollback(trial);
                            }
                        }
                        dfdl_core::encoding::EncodingKind::Iso8859_1
                        | dfdl_core::encoding::EncodingKind::Iso8859_13 => {
                            // ISO-8859-1 and ISO-8859-13 encode U+0085 (NEL) as single byte 0x85.
                            for cand in [&b"\r\n"[..], &b"\n"[..], &b"\r"[..], &[0x85][..]] {
                                let trial = reader.checkpoint();
                                if Self::match_byte_slice_on(reader, cand, false).is_ok() {
                                    matched = true;
                                    break;
                                }
                                let _ = reader.rollback(trial);
                            }
                        }
                        _ => {
                            // Only test newlines representable in `delim_encoding` (skip e.g. U+2028 on EBCDIC).
                            for cand in ["\r\n", "\n", "\r", "\u{0085}", "\u{2028}"] {
                                if dfdl_core::encoding::find_unmappable_char(cand, delim_encoding)
                                    .is_some()
                                {
                                    continue;
                                }
                                // Encode candidate into target byte order/codepage (e.g. UTF-16BE/EBCDIC).
                                let encoded = dfdl_core::encoding::try_encode_text_string(
                                    cand,
                                    delim_encoding,
                                )?;
                                let trial = reader.checkpoint();
                                if Self::match_byte_slice_on(reader, &encoded, false).is_ok() {
                                    matched = true;
                                    break;
                                }
                                let _ = reader.rollback(trial);
                            }
                        }
                    }
                }
                if !matched {
                    // None of the encoding's `%NL;` byte sequences matched; roll back to entry point.
                    let _ = reader.rollback(cp);
                    return Err(DFDLError::parse_static(
                        dfdl_core::ParseKind::DelimiterMismatch,
                        "Delimiter mismatch in bitstream",
                    ));
                }
            }
            // Named single-character DFDL entities (`DFDL 1.0 §6.3.1` Table 1).
            DelimToken::CR => Self::match_delim_char_on(reader, delim_encoding, '\r')?,
            DelimToken::LF => Self::match_delim_char_on(reader, delim_encoding, '\n')?,
            // `NEL` (U+0085) and `LS` (U+2028) require representability in `delim_encoding`.
            DelimToken::NEL => Self::match_delim_char_on(reader, delim_encoding, '\u{0085}')?,
            DelimToken::LS => Self::match_delim_char_on(reader, delim_encoding, '\u{2028}')?,
            DelimToken::FF => Self::match_delim_char_on(reader, delim_encoding, '\u{000C}')?,
            DelimToken::VT => Self::match_delim_char_on(reader, delim_encoding, '\u{000B}')?,
            // ASCII space (`0x20`), horizontal tab (`0x09`), and NUL (`0x00`).
            DelimToken::SP => Self::match_delim_char_on(reader, delim_encoding, ' ')?,
            DelimToken::HT => Self::match_delim_char_on(reader, delim_encoding, '\t')?,
            DelimToken::NUL => Self::match_delim_char_on(reader, delim_encoding, '\0')?,
            // `%ES;` represents an empty-string delimiter and consumes 0 bits.
            DelimToken::ES => {}
            DelimToken::WSP => {
                // `%WSP;` requires exactly one DFDL whitespace character.
                if !Self::consume_one_wsp_on(reader, delim_encoding) {
                    return Err(DFDLError::parse_static(
                        dfdl_core::ParseKind::DelimiterMismatch,
                        "Delimiter mismatch in bitstream",
                    ));
                }
            }
            DelimToken::WSPStar => {
                // `%WSP*;` consumes zero or more whitespace characters greedily and never fails
                // on its own (0 matches is valid, including at EOF).
                while Self::consume_one_wsp_on(reader, delim_encoding) {}
            }
            DelimToken::WSPPlus => {
                // `%WSP+;` requires at least one whitespace character, then consumes greedily.
                if !Self::consume_one_wsp_on(reader, delim_encoding) {
                    return Err(DFDLError::parse_static(
                        dfdl_core::ParseKind::DelimiterMismatch,
                        "Delimiter mismatch in bitstream",
                    ));
                }
                while Self::consume_one_wsp_on(reader, delim_encoding) {}
            }
            DelimToken::RawByte(raw_b) => {
                // `%#rXX;` compares raw byte value independent of character encoding and works at
                // any bit alignment.
                let b = reader.read_bits(8).map_err(|_| {
                    DFDLError::parse_static(
                        dfdl_core::ParseKind::DelimiterMismatch,
                        "Delimiter mismatch: end of data reached",
                    )
                })? as u8;
                if b != *raw_b {
                    return Err(DFDLError::parse_static(
                        dfdl_core::ParseKind::DelimiterMismatch,
                        "Delimiter mismatch in bitstream",
                    ));
                }
            }
            DelimToken::CharRef(val) => {
                // Validate that the numeric character reference is a valid Unicode scalar value.
                let Some(ch) = char::from_u32(*val) else {
                    return Err(DFDLError::parse_static(
                        dfdl_core::ParseKind::DelimiterMismatch,
                        "Delimiter mismatch in bitstream",
                    ));
                };
                if ignore_case {
                    // Encode scalar to UTF-8 slice and delegate to Unicode-aware case-folding matcher.
                    let mut buf = [0u8; 4];
                    let ch_str = ch.encode_utf8(&mut buf);
                    Self::match_str_ignore_case_on(reader, delim_encoding, ch_str)?;
                    return Ok(());
                }
                // Direct 8-bit check for Latin-1 (`0..=0xFF`) and 7-bit ASCII supersets; guarded by
                // `encoding_char_bits().is_none()` so sub-byte encodings still decode `cb`-bit units.
                let is_latin1_direct = *val <= 0xFF
                    && matches!(delim_encoding, dfdl_core::encoding::EncodingKind::Iso8859_1);
                let is_ascii_direct = *val < 0x80
                    && matches!(
                        delim_encoding,
                        dfdl_core::encoding::EncodingKind::Utf8
                            | dfdl_core::encoding::EncodingKind::Ascii
                            | dfdl_core::encoding::EncodingKind::Iso8859_13
                            | dfdl_core::encoding::EncodingKind::Cp1252
                    );
                if dfdl_core::encoding::encoding_char_bits(delim_encoding).is_none()
                    && (is_latin1_direct || is_ascii_direct)
                {
                    // Single-octet identity comparison avoids UTF-8 encoding and slice allocation.
                    let b = reader.read_bits(8).map_err(|_| {
                        DFDLError::parse_static(
                            dfdl_core::ParseKind::DelimiterMismatch,
                            "Delimiter mismatch: end of data reached",
                        )
                    })? as u8;
                    if b != *val as u8 {
                        return Err(DFDLError::parse_static(
                            dfdl_core::ParseKind::DelimiterMismatch,
                            "Delimiter mismatch in bitstream",
                        ));
                    }
                } else {
                    // Sub-byte, multi-byte, and non-ASCII encodings (e.g. EBCDIC, UTF-16) encode via `match_delim_char_on`.
                    Self::match_delim_char_on(reader, delim_encoding, ch)?;
                }
            }
        }
        Ok(())
    }

    /// Matches a single parsed `DelimToken` sequence against `reader` under `delim_encoding`,
    /// rolling back atomically on failure and restoring bit order when byte-aligned.
    ///
    /// If `delim_encoding` requires a specific `BitOrder` (`encoding_required_bit_order`) that
    /// differs from `reader.bit_order()`, verifies the stream is on a byte boundary first
    /// (`check_bit_order_byte_boundary`) and switches bit order for the duration of the match,
    /// restoring the previous bit order upon success if `reader.is_byte_aligned()`.
    ///
    /// # Arguments
    ///
    /// - `reader`: Active `BitReader` positioned at the start of the candidate delimiter.
    /// - `delim_encoding`: Encoding used to encode/decode delimiter tokens.
    /// - `tokens`: Ordered sequence of `DelimToken`s forming a single delimiter alternative.
    /// - `ignore_case`: Whether literal and `CharRef` matching ignores case (`dfdl:ignoreCase`).
    ///
    /// # Returns
    ///
    /// `Ok(())` after advancing `reader` past every token in `tokens`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` (and restores `start_cp`) if bit-order boundary validation
    /// fails, a literal contains unmappable characters for `delim_encoding`, or any token fails
    /// to match.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    pub(crate) fn match_single_delim_tokens_on(
        reader: &mut dfdl_core::io::bitstream::BitReader<dyn ByteSource + '_>,
        delim_encoding: &dfdl_core::encoding::EncodingKind,
        tokens: &[DelimToken],
        ignore_case: bool,
    ) -> DFDLResult<()> {
        // TDML-governed (DelimitedTests.tdml::delimsCheck): %WSP*; / %WSP+; are greedy
        // and consume any trailing whitespace including '\n' without backtracking.
        // Switch bit order if `delim_encoding` mandates a different inherent `BitOrder`.
        let req_bo = dfdl_core::encoding::encoding_required_bit_order(delim_encoding);
        let prev_bo = reader.bit_order();
        let switched_bo = req_bo.is_some_and(|bo| bo != prev_bo);
        let start_cp = reader.checkpoint();
        if let Some(bo) = req_bo.filter(|&bo| bo != prev_bo) {
            // DFDL §11.3/§11.4 forbids switching bitOrder mid-byte; verify byte alignment first.
            dfdl_kernel::shared::framing::check_bit_order_byte_boundary(reader.position().0)?;
            reader.set_bit_order(bo);
        }
        for token in tokens {
            let res = match token {
                DelimToken::Literal(expected_bytes) => {
                    if let Some(cb) = dfdl_core::encoding::encoding_char_bits(delim_encoding) {
                        // Sub-byte encoding: decode `cb`-bit units character by character.
                        Self::match_sub_byte_on(
                            reader,
                            delim_encoding,
                            cb,
                            expected_bytes,
                            ignore_case,
                        )
                    } else if !matches!(delim_encoding, dfdl_core::encoding::EncodingKind::Utf8)
                        && core::str::from_utf8(expected_bytes).is_ok_and(|s| {
                            dfdl_core::encoding::find_unmappable_char(s, delim_encoding).is_some()
                        })
                    {
                        // Literal contains a character unmappable in the target non-UTF-8 encoding.
                        Err(DFDLError::parse_static(
                            dfdl_core::ParseKind::DelimiterMismatch,
                            "Delimiter mismatch in bitstream",
                        ))
                    } else if ignore_case
                        && (!expected_bytes.is_ascii() || !delim_encoding.is_ascii_superset())
                    {
                        // Non-ASCII or non-ASCII-superset case-insensitive matching uses Unicode folding.
                        if let Ok(s) = core::str::from_utf8(expected_bytes) {
                            Self::match_str_ignore_case_on(reader, delim_encoding, s)
                        } else {
                            // Non-UTF-8 raw literal fallback compares byte-by-byte.
                            Self::match_byte_slice_on(reader, expected_bytes, ignore_case)
                        }
                    } else {
                        // Re-encode UTF-8 literal bytes into `delim_encoding` unless already directly comparable
                        // (i.e. target is UTF-8, or literal is 7-bit ASCII on an ASCII-superset encoding).
                        let dyn_bytes;
                        let slice: &[u8] = if !(delim_encoding.is_utf8()
                            || (expected_bytes.is_ascii() && delim_encoding.is_ascii_superset()))
                        {
                            if let Ok(s) = core::str::from_utf8(expected_bytes) {
                                dyn_bytes =
                                    dfdl_core::encoding::try_encode_text_string(s, delim_encoding)?;
                                &dyn_bytes
                            } else {
                                expected_bytes.as_slice()
                            }
                        } else {
                            expected_bytes.as_slice()
                        };
                        Self::match_byte_slice_on(reader, slice, ignore_case)
                    }
                }
                // Uncompiled token sequences have no pre-computed `%NL;` candidate table.
                other => Self::match_non_literal_token_on(
                    reader,
                    delim_encoding,
                    other,
                    ignore_case,
                    None,
                ),
            };
            // Roll back all partially consumed tokens (and bit-order state) on any token failure.
            if let Err(e) = res {
                let _ = reader.rollback(start_cp);
                return Err(e);
            }
        }
        // Only restore prior bit order when ending on a byte boundary (preserves sub-byte flow
        // if a sub-byte delimiter leaves `reader` mid-byte; `rollback` handles failure paths).
        if switched_bo && reader.is_byte_aligned() {
            reader.set_bit_order(prev_bo);
        }
        Ok(())
    }

    /// Matches a pre-compiled `CompiledDelimToken` slice against `reader` under `delim_encoding`,
    /// avoiding repeated literal parsing and character re-encoding on hot scan paths.
    ///
    /// Manages inherent encoding `BitOrder` switching at byte boundaries and rolls `reader` back
    /// atomically to `start_cp` on any token mismatch.
    ///
    /// # Arguments
    ///
    /// - `reader`: Active `BitReader` positioned at the start of the candidate delimiter.
    /// - `delim_encoding`: Encoding used when `tokens` were compiled.
    /// - `tokens`: Pre-compiled token sequence for a single delimiter alternative.
    /// - `ignore_case`: Whether to compare case-insensitively (`dfdl:ignoreCase`).
    /// - `nl_candidates`: Optional pre-encoded `%NL;` byte candidates from `CompiledDelimiter`.
    ///
    /// # Returns
    ///
    /// `Ok(())` after advancing `reader` past all tokens in `tokens`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` (rolling back to `start_cp`) if bit-order alignment fails,
    /// a `CompiledDelimToken::Unmatchable` sentinel is encountered, or any token fails to match.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    pub(crate) fn match_compiled_tokens_on(
        reader: &mut dfdl_core::io::bitstream::BitReader<dyn ByteSource + '_>,
        delim_encoding: &dfdl_core::encoding::EncodingKind,
        tokens: &[CompiledDelimToken],
        ignore_case: bool,
        nl_candidates: Option<&[Vec<u8>]>,
    ) -> DFDLResult<()> {
        // Switch bit order when the delimiter encoding mandates a distinct inherent `BitOrder`.
        let req_bo = dfdl_core::encoding::encoding_required_bit_order(delim_encoding);
        let prev_bo = reader.bit_order();
        let switched_bo = req_bo.is_some_and(|bo| bo != prev_bo);
        let start_cp = reader.checkpoint();
        if let Some(bo) = req_bo.filter(|&bo| bo != prev_bo) {
            // Enforce byte-boundary alignment before applying encoding-mandated `BitOrder`.
            dfdl_kernel::shared::framing::check_bit_order_byte_boundary(reader.position().0)?;
            reader.set_bit_order(bo);
        }
        for token in tokens {
            let res = match token {
                CompiledDelimToken::PreEncodedBytes(slice) => {
                    // Non-ASCII or non-ASCII/UTF-8 case-insensitive matching decodes back to Unicode scalars
                    // so multi-byte / EBCDIC / Latin-1 case pairs fold accurately.
                    if ignore_case
                        && (!slice.is_ascii()
                            || !matches!(
                                delim_encoding,
                                dfdl_core::encoding::EncodingKind::Utf8
                                    | dfdl_core::encoding::EncodingKind::Ascii
                            ))
                    {
                        if let Ok(decoded) =
                            dfdl_core::encoding::decode_text_bytes(slice, delim_encoding)
                        {
                            Self::match_str_ignore_case_on(reader, delim_encoding, &decoded)
                        } else {
                            Self::match_byte_slice_on(reader, slice, ignore_case)
                        }
                    } else {
                        // Direct byte-slice comparison (exact or ASCII case-insensitive).
                        Self::match_byte_slice_on(reader, slice, ignore_case)
                    }
                }
                CompiledDelimToken::SubByteLiteral(expected_bytes) => {
                    // Match sub-byte characters bit-packed at `cb` bits, or fall back to byte slices
                    // if the encoding does not define a fixed sub-byte character width.
                    if let Some(cb) = dfdl_core::encoding::encoding_char_bits(delim_encoding) {
                        Self::match_sub_byte_on(
                            reader,
                            delim_encoding,
                            cb,
                            expected_bytes,
                            ignore_case,
                        )
                    } else {
                        Self::match_byte_slice_on(reader, expected_bytes, ignore_case)
                    }
                }
                // Delegate control/entity tokens (`%NL;`, `%WSP*;`, `%#rXX;`, etc.) with cached `%NL;` table.
                CompiledDelimToken::Control(tok) => Self::match_non_literal_token_on(
                    reader,
                    delim_encoding,
                    tok,
                    ignore_case,
                    nl_candidates,
                ),
                // Compile-time unmappable character sentinel: always fails to match.
                CompiledDelimToken::Unmatchable => Err(DFDLError::parse_static(
                    dfdl_core::ParseKind::DelimiterMismatch,
                    "Delimiter mismatch in bitstream",
                )),
            };
            // Roll back `reader` to `start_cp` (restoring bit position and bit order) on failure.
            if let Err(e) = res {
                let _ = reader.rollback(start_cp);
                return Err(e);
            }
        }
        // Restore caller's bit order when returning on a byte boundary (avoid mid-byte switches).
        if switched_bo && reader.is_byte_aligned() {
            reader.set_bit_order(prev_bo);
        }
        Ok(())
    }

    /// Matches a single parsed `DelimToken` sequence against `self.reader` using
    /// `self.delim_encoding` and the explicit `ignore_case` flag.
    ///
    /// Convenience instance wrapper over `ParserEngine::match_single_delim_tokens_on`.
    ///
    /// # Arguments
    ///
    /// - `tokens`: Ordered sequence of `DelimToken`s forming one delimiter alternative.
    /// - `ignore_case`: Whether matching is case-insensitive.
    ///
    /// # Returns
    ///
    /// `Ok(())` on match, advancing `self.reader` past the delimiter.
    ///
    /// # Errors
    ///
    /// Propagates `DFDLErrorKind::Parse` (with `self.reader` rolled back) on mismatch.
    pub(crate) fn match_single_delim_tokens_with_case(
        &mut self,
        tokens: &[DelimToken],
        ignore_case: bool,
    ) -> DFDLResult<()> {
        Self::match_single_delim_tokens_on(
            self.reader,
            &self.delim_scope.encoding,
            tokens,
            ignore_case,
        )
    }

    /// Formats a short human-readable preview of the next byte or bits at `self.reader`
    /// for diagnostic delimiter-mismatch error messages without advancing the stream.
    ///
    /// Returns `"end of input"` at EOF, a printable ASCII character when byte-aligned on
    /// `0x20..=0x7E`, `"0xXX"` for non-printable aligned bytes or unaligned up-to-8-bit
    /// lookahead, and `"EOF"` if lookahead itself fails.
    ///
    /// # Returns
    ///
    /// Diagnostic preview string describing what was actually found in the bitstream.
    fn peek_found_delim_preview(&mut self) -> String {
        // Report EOF explicitly before attempting byte/bit lookahead.
        if self.reader.is_eof() {
            return String::from("end of input");
        }
        // Byte-aligned preview: show printable ASCII glyph directly or hex byte otherwise.
        if self.reader.is_byte_aligned() {
            if let Some(&b) = self.reader.peek_bytes(1).and_then(|s| s.first()) {
                // Treat space (`0x20`) and ASCII graphics (`0x21..=0x7E`) as readable glyphs.
                return if b.is_ascii_graphic() || b == b' ' {
                    alloc::format!("{}", b as char)
                } else {
                    alloc::format!("0x{:02X}", b)
                };
            }
        } else if let Ok(v) = self
            .reader
            .lookahead_bits(0, 8.min(self.reader.available_bits()))
        {
            // Unaligned position: preview up to 8 available bits in hex without moving cursor.
            return alloc::format!("0x{:02X}", v);
        }
        // Fallback if peeking failed unexpectedly at a boundary.
        String::from("EOF")
    }

    /// Matches and consumes a DFDL `delimiter` specification (single literal or
    /// whitespace-separated list of alternatives) at `self.reader`, preferring the longest
    /// matching alternative per `DFDL 1.0 §12.3.2`.
    ///
    /// Execution proceeds through layered fast paths:
    /// 1. Empty `delimiter`: returns `Ok(())` immediately without reading.
    /// 2. Standalone `"%NL;"`: uses `peek_nl_bits_fast` when byte-aligned on supported encodings.
    /// 3. Byte-aligned simple ASCII/UTF-8 literal (no whitespace, `%`, or `\`): compares directly
    ///    via `peek_bytes` (or 8-bit checkpointed fallback) and skips `delimiter.len() * 8` bits.
    /// 4. Single-alternative token match: parses and matches once without scanning competitors.
    /// 5. Multi-alternative longest match: evaluates every alternative in `split_delimiter_alternatives`,
    ///    tracks the one consuming the strictly greatest number of bits, and re-applies that
    ///    winning alternative (propagating fatal errors immediately).
    ///
    /// # Arguments
    ///
    /// - `delimiter`: Raw DFDL delimiter string (`initiator`, `separator`, or `terminator`).
    ///
    /// # Returns
    ///
    /// `Ok(())` after advancing `self.reader` past the matched delimiter.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` (with `self.reader` rolled back and a diagnostic preview
    /// of the found byte/bits) when no alternative matches, or propagates fatal errors and
    /// entity syntax errors from `parse_single_delim_tokens`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    pub(crate) fn match_literal_delimiter(&mut self, delimiter: &str) -> DFDLResult<()> {
        // An empty DFDL delimiter specification is a no-op match.
        if delimiter.is_empty() {
            return Ok(());
        }
        // Dedicated fast path for standalone `%NL;` on byte-aligned standard encodings.
        // If `peek_nl_bits_fast` returns `None`, execution falls through to token parsing.
        if delimiter == "%NL;" {
            if let Some(res) = Self::peek_nl_bits_fast(self.reader, &self.delim_scope.encoding) {
                if let Some(bits) = res {
                    return self.reader.skip_bits(bits);
                }
                // Definite non-match: format diagnostic preview without re-evaluating `%NL;`.
                let found = self.peek_found_delim_preview();
                let err_msg = alloc::format!(
                    "Delimiter not found! Was looking for ({}) but found \"{}\" instead (Delimiter mismatch in bitstream: delimiter='{}')",
                    delimiter, found, delimiter
                );
                return Err(DFDLError::parse(
                    dfdl_core::ParseKind::DelimiterMismatch,
                    &err_msg,
                ));
            }
        }
        // Byte-aligned fast-path for literal delimiter without % entities or whitespace alternatives.
        // Requires UTF-8 or ASCII-compatible encoding, ASCII-only case folding when `delim_ignore_case`
        // is enabled, and absence of alternative-splitting whitespace, `%` entities, or `\` escapes.
        if self.reader.is_byte_aligned()
            && (matches!(
                self.delim_scope.encoding,
                dfdl_core::encoding::EncodingKind::Utf8
            ) || (matches!(
                self.delim_scope.encoding,
                dfdl_core::encoding::EncodingKind::Ascii
            ) && delimiter.is_ascii()))
            && (!self.delim_scope.ignore_case || delimiter.is_ascii())
            && !delimiter.bytes().any(|b| {
                b == b' ' || b == b'\t' || b == b'\r' || b == b'\n' || b == b'%' || b == b'\\'
            })
        {
            let matched = if let Some(slice) = self.reader.peek_bytes(delimiter.len()) {
                // Contiguous buffer path: compare directly without allocating or checkpointing.
                slice.get(..delimiter.len()).is_some_and(|cand| {
                    if self.delim_scope.ignore_case {
                        cand.eq_ignore_ascii_case(delimiter.as_bytes())
                    } else {
                        cand == delimiter.as_bytes()
                    }
                })
            } else {
                // Stream did not return a full peek slice; verify byte-by-byte and roll back.
                let cp = self.reader.checkpoint();
                let mut ok = true;
                for &expected in delimiter.as_bytes() {
                    match self.reader.read_bits(8) {
                        Ok(b)
                            if self.delim_scope.ignore_case
                                && (b as u8).eq_ignore_ascii_case(&expected) => {}
                        Ok(b) if !self.delim_scope.ignore_case && (b as u8) == expected => {}
                        _ => {
                            ok = false;
                            break;
                        }
                    }
                }
                let _ = self.reader.rollback(cp);
                ok
            };
            if matched {
                // Advance cursor past the verified literal bytes.
                self.reader.skip_bits(delimiter.len().saturating_mul(8))?;
                return Ok(());
            }
            // Fast-path mismatch: surface next byte/bits in parse error without touching cursor.
            let found = self.peek_found_delim_preview();
            let err_msg = alloc::format!(
                "Delimiter not found! Was looking for ({}) but found \"{}\" instead (Delimiter mismatch in bitstream: delimiter='{}')",
                delimiter, found, delimiter
            );
            return Err(DFDLError::parse(
                dfdl_core::ParseKind::DelimiterMismatch,
                &err_msg,
            ));
        }

        // P1 fast path: reuse SIR-pretokenized alternatives without re-splitting or re-parsing.
        if let Some((_, csd)) = self.core.schema.static_delim_by_raw(delimiter) {
            if let Some(ref pre_alts) = csd.parsed_alts {
                if pre_alts.is_empty() {
                    return Ok(());
                }
                if let [only] = pre_alts.as_ref() {
                    let cp = self.reader.checkpoint();
                    match self
                        .match_single_delim_tokens_with_case(only, self.delim_scope.ignore_case)
                    {
                        Ok(()) => return Ok(()),
                        Err(e) if e.is_fatal() => {
                            let _ = self.reader.rollback(cp);
                            return Err(e);
                        }
                        Err(_) => {
                            let _ = self.reader.rollback(cp);
                            let found = self.peek_found_delim_preview();
                            let err_msg = alloc::format!(
                                "Delimiter not found! Was looking for ({}) but found \"{}\" instead (Delimiter mismatch in bitstream: delimiter='{}')",
                                delimiter, found, delimiter
                            );
                            return Err(DFDLError::parse(
                                dfdl_core::ParseKind::DelimiterMismatch,
                                &err_msg,
                            ));
                        }
                    }
                }
                let start = self.reader.checkpoint();
                let mut best: Option<(usize, &[DelimToken])> = None;
                for alt_tokens in pre_alts.iter() {
                    let cp = self.reader.checkpoint();
                    match self.match_single_delim_tokens_with_case(
                        alt_tokens,
                        self.delim_scope.ignore_case,
                    ) {
                        Ok(()) => {
                            let consumed = self
                                .reader
                                .position()
                                .0
                                .saturating_sub(start.bit_position.0);
                            if best.is_none_or(|(len, _)| consumed > len) {
                                best = Some((consumed, alt_tokens.as_ref()));
                            }
                        }
                        Err(e) if e.is_fatal() => {
                            let _ = self.reader.rollback(cp);
                            return Err(e);
                        }
                        Err(_) => {}
                    }
                    let _ = self.reader.rollback(cp);
                }
                if let Some((_, winning_tokens)) = best {
                    return self.match_single_delim_tokens_with_case(
                        winning_tokens,
                        self.delim_scope.ignore_case,
                    );
                }
                let found = self.peek_found_delim_preview();
                let err_msg = alloc::format!(
                    "Delimiter not found! Was looking for ({}) but found \"{}\" instead (Delimiter mismatch in bitstream: delimiter='{}')",
                    delimiter, found, delimiter
                );
                return Err(DFDLError::parse(
                    dfdl_core::ParseKind::DelimiterMismatch,
                    &err_msg,
                ));
            }
        }

        // Split whitespace-separated DFDL delimiter alternatives while honoring `%...;` entities.
        let alternatives = split_delimiter_alternatives(delimiter);
        // Whitespace-only delimiter strings yield zero alternatives and match trivially.
        if alternatives.is_empty() {
            return Ok(());
        }

        // Single-alternative fast-path: match once directly without redundant token re-parsing
        if alternatives.len() == 1 {
            // Defensive bounds check (guarded by `len() == 1`).
            let alt = match alternatives.first() {
                Some(a) => a,
                None => return Ok(()),
            };
            let cp = self.reader.checkpoint();
            let tokens = parse_single_delim_tokens(alt)?;
            match self.match_single_delim_tokens_with_case(&tokens, self.delim_scope.ignore_case) {
                Ok(()) => return Ok(()),
                Err(e) if e.is_fatal() => {
                    // Fatal errors (e.g. unrecoverable IO/framing violations) bypass mismatch formatting.
                    let _ = self.reader.rollback(cp);
                    return Err(e);
                }
                Err(_) => {
                    // Non-fatal mismatch: restore cursor and emit contextual diagnostic error.
                    let _ = self.reader.rollback(cp);
                    let found = self.peek_found_delim_preview();
                    let err_msg = alloc::format!(
                        "Delimiter not found! Was looking for ({}) but found \"{}\" instead (Delimiter mismatch in bitstream: delimiter='{}')",
                        delimiter, found, delimiter
                    );
                    return Err(DFDLError::parse(
                        dfdl_core::ParseKind::DelimiterMismatch,
                        &err_msg,
                    ));
                }
            }
        }

        // Multi-alternative scan: probe each alternative and pick the longest match (DFDL §12.3.2).
        let start = self.reader.checkpoint();
        let mut best: Option<(usize, &String)> = None; // (consumed bits, alternative)
        for alt in &alternatives {
            // Checkpoint each trial independently so the next alternative starts from `start`.
            let cp = self.reader.checkpoint();
            let tokens = parse_single_delim_tokens(alt)?;
            match self.match_single_delim_tokens_with_case(&tokens, self.delim_scope.ignore_case) {
                Ok(()) => {
                    // Measure exact bit span consumed by this alternative relative to `start`.
                    let consumed = self
                        .reader
                        .position()
                        .0
                        .saturating_sub(start.bit_position.0);
                    // Strictly greater preserves first-listed alternative on equal bit lengths.
                    if best.is_none_or(|(len, _)| consumed > len) {
                        best = Some((consumed, alt));
                    }
                }
                Err(e) if e.is_fatal() => {
                    // Propagate fatal errors immediately rather than treating them as non-matches.
                    let _ = self.reader.rollback(cp);
                    return Err(e);
                }
                // Ignore non-fatal mismatches while probing remaining alternatives.
                Err(_) => {}
            }
            // Always restore cursor before evaluating the next alternative.
            let _ = self.reader.rollback(cp);
        }
        // Re-match the winning alternative to advance `self.reader` to the exact end position.
        if let Some((_, alt)) = best {
            let tokens = parse_single_delim_tokens(alt)?;
            return self.match_single_delim_tokens_with_case(&tokens, self.delim_scope.ignore_case);
        }
        // All alternatives failed: emit formatted mismatch error at original cursor position.
        let found = self.peek_found_delim_preview();
        let err_msg = alloc::format!(
            "Delimiter not found! Was looking for ({}) but found \"{}\" instead (Delimiter mismatch in bitstream: delimiter='{}')",
            delimiter, found, delimiter
        );
        Err(DFDLError::parse(
            dfdl_core::ParseKind::DelimiterMismatch,
            &err_msg,
        ))
    }

    /// Non-destructively probes a pre-compiled `CompiledDelimiter` at `reader`'s current position
    /// and returns the longest matched bit length, always leaving `reader` at its original position.
    ///
    /// Fast paths:
    /// 1. `compiled.simple_ascii`: byte-aligned `peek_bytes` comparison without checkpointing.
    /// 2. Standalone `[Control(DelimToken::NL)]` without `nl_candidates`: delegates to `peek_nl_bits_fast`.
    /// 3. Single alternative: runs `match_compiled_tokens_on` once with checkpoint/rollback.
    /// 4. Multiple alternatives: evaluates all alternatives and returns the maximum consumed bits
    ///    (`DFDL 1.0 §12.3.2` longest-match rule).
    ///
    /// # Arguments
    ///
    /// - `reader`: Active `BitReader` at the candidate delimiter position (position preserved).
    /// - `delim_encoding`: Encoding under which `compiled` was built.
    /// - `delim_ignore_case`: Whether matching is case-insensitive (`dfdl:ignoreCase`).
    /// - `compiled`: Pre-compiled delimiter table from `InScopeDelimiter::compiled`.
    ///
    /// # Returns
    ///
    /// `Some(bit_len)` for the longest matching alternative (possibly `0` for `%ES;` or `%WSP*;`),
    /// or `None` if no alternative matches.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    pub(crate) fn peek_compiled_delimiter_bits_on(
        reader: &mut dfdl_core::io::bitstream::BitReader<dyn ByteSource + '_>,
        delim_encoding: &dfdl_core::encoding::EncodingKind,
        delim_ignore_case: bool,
        compiled: &CompiledDelimiter,
    ) -> Option<usize> {
        // Fast path: byte-aligned simple 7-bit ASCII literal needs no checkpoint or decoding.
        if let Some(ref raw) = compiled.simple_ascii {
            if reader.is_byte_aligned() && (!delim_ignore_case || raw.is_ascii()) {
                if let Some(slice) = reader.peek_bytes(raw.len()) {
                    // Only treat slice as matched when at least `raw.len()` bytes were peekable.
                    let matched = slice.get(..raw.len()).is_some_and(|cand| {
                        if delim_ignore_case {
                            cand.eq_ignore_ascii_case(raw)
                        } else {
                            cand == raw.as_slice()
                        }
                    });
                    return if matched {
                        Some(raw.len().saturating_mul(8))
                    } else {
                        None
                    };
                }
            }
        }

        // Fast path: standalone `%NL;` on standard encodings without custom candidate tables.
        if compiled.nl_candidates.is_none()
            && matches!(
                compiled.alternatives.as_slice(),
                [single] if matches!(single.as_slice(), [CompiledDelimToken::Control(DelimToken::NL)])
            )
        {
            // Only return early when `peek_nl_bits_fast` gave a definite match or mismatch (`Some`).
            if let Some(res) = Self::peek_nl_bits_fast(reader, delim_encoding) {
                return res;
            }
        }

        // Single-alternative compiled sequence: match once and roll back to entry checkpoint.
        if let [single] = compiled.alternatives.as_slice() {
            let cp = reader.checkpoint();
            let matched = Self::match_compiled_tokens_on(
                reader,
                delim_encoding,
                single,
                delim_ignore_case,
                compiled.nl_candidates.as_deref(),
            )
            .is_ok();
            // Compute bit length before rolling `reader` back to `cp`.
            let consumed = if matched {
                Some(reader.position().0.saturating_sub(cp.bit_position.0))
            } else {
                None
            };
            let _ = reader.rollback(cp);
            return consumed;
        }

        // Multi-alternative probe: select the maximum bit length among matching alternatives.
        let cp = reader.checkpoint();
        let mut best_len: Option<usize> = None;
        for alt_tokens in &compiled.alternatives {
            let trial_cp = reader.checkpoint();
            if Self::match_compiled_tokens_on(
                reader,
                delim_encoding,
                alt_tokens,
                delim_ignore_case,
                compiled.nl_candidates.as_deref(),
            )
            .is_ok()
            {
                let consumed = reader.position().0.saturating_sub(trial_cp.bit_position.0);
                // Keep the longest alternative match (strict `>` preserves earlier ties).
                if best_len.is_none() || Some(consumed) > best_len {
                    best_len = Some(consumed);
                }
            }
            // Restore before testing the next alternative so every candidate probes from `cp`.
            let _ = reader.rollback(trial_cp);
        }
        let _ = reader.rollback(cp);
        best_len
    }

    /// Non-destructively probes a raw DFDL `delimiter` string at `reader`'s current position
    /// under `delim_encoding` and returns the longest matched bit length, leaving `reader`
    /// unchanged.
    ///
    /// Applies fast paths for empty delimiters (`None`), byte-aligned simple ASCII literals
    /// under `Utf8`/`Ascii`, standalone `"%NL;"`, and single-alternative delimiters without
    /// allocating an alternatives `Vec<String>`. For whitespace-separated multi-alternative
    /// strings, evaluates every alternative and returns the maximum matched bit length per
    /// `DFDL 1.0 §12.3.2`.
    ///
    /// # Arguments
    ///
    /// - `reader`: Active `BitReader` at the probe position (cursor always restored).
    /// - `delim_encoding`: Encoding active for the delimiter.
    /// - `delim_ignore_case`: Whether matching ignores case (`dfdl:ignoreCase`).
    /// - `delimiter`: Raw DFDL delimiter specification string.
    ///
    /// # Returns
    ///
    /// `Some(bit_len)` for the longest matching alternative, or `None` if `delimiter` is empty,
    /// invalid, or does not match at the current position.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    pub(crate) fn peek_literal_delimiter_bits_on(
        reader: &mut dfdl_core::io::bitstream::BitReader<dyn ByteSource + '_>,
        delim_encoding: &dfdl_core::encoding::EncodingKind,
        delim_ignore_case: bool,
        delimiter: &str,
    ) -> Option<usize> {
        // Empty delimiter specifications cannot act as a lookahead match.
        if delimiter.is_empty() {
            return None;
        }
        // Byte-aligned zero-allocation fast-path for single literal delimiter without % entities or whitespace
        if reader.is_byte_aligned()
            && matches!(
                delim_encoding,
                dfdl_core::encoding::EncodingKind::Utf8 | dfdl_core::encoding::EncodingKind::Ascii
            )
            && (!delim_ignore_case || delimiter.is_ascii())
            && Self::is_simple_ascii_delimiter(delimiter)
        {
            if let Some(slice) = reader.peek_bytes(delimiter.len()) {
                // Compare contiguous slice directly and report exact bit length on match.
                let matched = slice.get(..delimiter.len()).is_some_and(|cand| {
                    if delim_ignore_case {
                        cand.eq_ignore_ascii_case(delimiter.as_bytes())
                    } else {
                        cand == delimiter.as_bytes()
                    }
                });
                return if matched {
                    Some(delimiter.len().saturating_mul(8))
                } else {
                    None
                };
            }
        }

        // Fast path for standalone `%NL;` on byte-aligned standard encodings; avoids parsing
        // tokens unless `peek_nl_bits_fast` returns `None` (unaligned or non-standard encoding).
        if delimiter == "%NL;" {
            if let Some(res) = Self::peek_nl_bits_fast(reader, delim_encoding) {
                return res;
            }
        }
        // Single-alternative path without splitting Vec<String>: absence of ASCII whitespace
        // guarantees a single alternative (spaces inside `%...;` entities are invalid).
        if !delimiter
            .bytes()
            .any(|b| b == b' ' || b == b'\t' || b == b'\r' || b == b'\n')
        {
            let tokens = parse_single_delim_tokens(delimiter).ok()?;
            let cp = reader.checkpoint();
            let matched = Self::match_single_delim_tokens_on(
                reader,
                delim_encoding,
                &tokens,
                delim_ignore_case,
            )
            .is_ok();
            // Record consumed bit span before restoring `reader` to `cp`.
            let consumed = if matched {
                Some(reader.position().0.saturating_sub(cp.bit_position.0))
            } else {
                None
            };
            let _ = reader.rollback(cp);
            return consumed;
        }

        // Multi-alternative scan: split alternatives and find the longest matching bit length.
        let alternatives = split_delimiter_alternatives(delimiter);
        if alternatives.is_empty() {
            return None;
        }
        let cp = reader.checkpoint();
        let mut best_len: Option<usize> = None;
        for alt in &alternatives {
            let trial_cp = reader.checkpoint();
            // Skip any malformed alternative gracefully during non-destructive lookahead.
            if let Ok(tokens) = parse_single_delim_tokens(alt) {
                if Self::match_single_delim_tokens_on(
                    reader,
                    delim_encoding,
                    &tokens,
                    delim_ignore_case,
                )
                .is_ok()
                {
                    let consumed = reader.position().0.saturating_sub(trial_cp.bit_position.0);
                    // Update longest match (`Some(0)` from `%ES;` is also a valid `Some` result).
                    if best_len.is_none() || Some(consumed) > best_len {
                        best_len = Some(consumed);
                    }
                }
            }
            let _ = reader.rollback(trial_cp);
        }
        let _ = reader.rollback(cp);
        best_len
    }

    /// Non-destructively tests whether `delimiter` matches at `self.reader`'s current position
    /// under `self.delim_encoding` and `self.delim_ignore_case`.
    ///
    /// Leaves `self.reader` unmodified on both match and mismatch. Intended for lookahead guards
    /// before consuming elements, initiators, separators, or terminators.
    ///
    /// # Arguments
    ///
    /// - `delimiter`: Raw DFDL delimiter specification string.
    ///
    /// # Returns
    ///
    /// `true` if `peek_literal_delimiter_bits_on` finds a match (including zero-bit `%ES;`);
    /// `false` if `delimiter` is empty, invalid, or does not match at the cursor.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    pub(crate) fn peek_literal_delimiter(&mut self, delimiter: &str) -> bool {
        Self::peek_literal_delimiter_bits_on(
            self.reader,
            &self.delim_scope.encoding,
            self.delim_scope.ignore_case,
            delimiter,
        )
        .is_some()
    }

    /// Like [`Self::peek_literal_delimiter`], but surfaces fatal `SchemaDefinition` errors
    /// from invalid dynamic delimiter entity syntax (e.g. `"%BOGUS;"`) instead of swallowing
    /// them as non-matches (`AUD-F08`).
    pub(crate) fn try_peek_literal_delimiter(&mut self, delimiter: &str) -> DFDLResult<bool> {
        if delimiter.is_empty() {
            return Ok(false);
        }
        // Validate delimiter token syntax upfront when not on the plain ASCII literal fast path.
        if !Self::is_simple_ascii_delimiter(delimiter) && delimiter != "%NL;" {
            if !delimiter
                .bytes()
                .any(|b| b == b' ' || b == b'\t' || b == b'\r' || b == b'\n')
            {
                let _ = parse_single_delim_tokens(delimiter)?;
            } else {
                let alternatives = split_delimiter_alternatives(delimiter);
                for alt in &alternatives {
                    let _ = parse_single_delim_tokens(alt)?;
                }
            }
        }
        Ok(self.peek_literal_delimiter(delimiter))
    }

    /// Non-destructively measures the longest match length (in bits) of `delimiter` at
    /// `self.reader`'s current position under `self.delim_encoding` and `self.delim_ignore_case`.
    ///
    /// Used when callers need the bit length of a local delimiter to compare against enclosing
    /// delimiters or terminators for `DFDL 1.0 §12.3.2` longest-match preemption.
    ///
    /// # Arguments
    ///
    /// - `delimiter`: Raw DFDL delimiter specification string.
    ///
    /// # Returns
    ///
    /// `Some(bit_len)` for the longest matching alternative (`0` for `%ES;` or empty `%WSP*;`),
    /// or `None` if `delimiter` does not match at the cursor.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    pub(crate) fn peek_delimiter_match_length(&mut self, delimiter: &str) -> Option<usize> {
        Self::peek_literal_delimiter_bits_on(
            self.reader,
            &self.delim_scope.encoding,
            self.delim_scope.ignore_case,
            delimiter,
        )
    }

    /// Searches `delims` in iteration order for any delimiter matching strictly more than
    /// `match_len` bits at `reader`'s current position, returning the first such delimiter's text.
    ///
    /// Uses pre-compiled `CompiledDelimiter` tables when present and falls back to
    /// `peek_literal_delimiter_bits_on` otherwise. Callers typically pass reversed slices so
    /// innermost enclosing scopes are checked first.
    ///
    /// # Arguments
    ///
    /// - `reader`: Active `BitReader` at the candidate delimiter boundary (position preserved).
    /// - `delims`: Iterator yielding candidate `InScopeDelimiter` entries to probe.
    /// - `match_len`: Matched bit length of the local separator or terminator being tested for
    ///   preemption.
    ///
    /// # Returns
    ///
    /// `Some(delim.text.clone())` for the first delimiter whose match length strictly exceeds
    /// `match_len`, or `None` if none is strictly longer.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    fn find_longer_in_delim_iter<'b, I>(
        reader: &mut dfdl_core::io::bitstream::BitReader<dyn ByteSource + '_>,
        delims: I,
        match_len: usize,
    ) -> Option<String>
    where
        I: Iterator<Item = &'b dfdl_sir::semantic::InScopeDelimiter>,
    {
        for delim in delims {
            // Prefer the pre-compiled delimiter table when cached on `InScopeDelimiter`.
            let d_len = match delim.compiled {
                Some(ref compiled) => Self::peek_compiled_delimiter_bits_on(
                    reader,
                    &delim.encoding,
                    delim.ignore_case,
                    compiled,
                ),
                None => Self::peek_literal_delimiter_bits_on(
                    reader,
                    &delim.encoding,
                    delim.ignore_case,
                    &delim.text,
                ),
            };
            // Only strictly longer matches preempt per DFDL longest-match / inner-wins rules;
            // equal-length matches favor the innermost local delimiter.
            if let Some(d_len) = d_len {
                if d_len > match_len {
                    return Some(delim.text.clone());
                }
            }
        }
        None
    }

    /// Searches all in-scope enclosing delimiters and non-mirrored terminators (innermost first)
    /// for a delimiter matching strictly more bits than `sep_match_len`.
    ///
    /// Used during sequence/array separator scanning to detect when an enclosing terminator or
    /// outer delimiter preempts a shorter local separator (e.g., `","` vs `",;"` or `"]"`).
    /// Skips terminators with `mirrored_in_delimiters == true` to avoid probing the same entry
    /// twice.
    ///
    /// # Arguments
    ///
    /// - `sep_match_len`: Bit length matched by the local separator at `self.reader`.
    ///
    /// # Returns
    ///
    /// `Some(text)` of the first strictly longer in-scope delimiter/terminator, or `None`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    pub(crate) fn find_longer_in_scope_terminator(
        &mut self,
        sep_match_len: usize,
    ) -> Option<String> {
        // Skip iteration completely when neither stack holds an enclosing delimiter.
        if self.delim_scope.in_scope_delimiters.is_empty()
            && self.delim_scope.in_scope_terminators.is_empty()
        {
            return None;
        }
        let reader = &mut *self.reader;
        // Iterate innermost-to-outermost across `in_scope_delimiters` then unmirrored terminators
        // (`!mirrored_in_delimiters` avoids re-probing terminators already pushed onto `in_scope_delimiters`).
        Self::find_longer_in_delim_iter(
            reader,
            self.delim_scope.in_scope_delimiters.iter().rev().chain(
                self.delim_scope
                    .in_scope_terminators
                    .iter()
                    .rev()
                    .filter(|d| !d.mirrored_in_delimiters),
            ),
            sep_match_len,
        )
    }

    /// Checks only enclosing component terminators (excluding outer sequence separators),
    /// because an outer separator such as ADEXP's `%WSP*;-%WSP*; -` must not preempt a child's
    /// required own terminator (`%WSP+; %SP;`) before a nested `-SUBFIELD`.
    ///
    /// Probes `self.in_scope_terminators` from innermost to outermost and returns the first
    /// terminator whose matched bit length strictly exceeds `term_match_len`.
    ///
    /// # Arguments
    ///
    /// - `term_match_len`: Bit length matched by the component's own terminator at `self.reader`.
    ///
    /// # Returns
    ///
    /// `Some(text)` of the first strictly longer enclosing terminator in `in_scope_terminators`,
    /// or `None` if the component's own terminator is not preempted.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    pub(crate) fn find_longer_enclosing_terminator(
        &mut self,
        term_match_len: usize,
    ) -> Option<String> {
        // Fast exit when no enclosing component terminators are currently in scope.
        if self.delim_scope.in_scope_terminators.is_empty() {
            return None;
        }
        let reader = &mut *self.reader;
        // Reverse order ensures innermost enclosing terminators are tested before outer ones.
        Self::find_longer_in_delim_iter(
            reader,
            self.delim_scope.in_scope_terminators.iter().rev(),
            term_match_len,
        )
    }

    /// Returns `true` if any in-scope enclosing delimiter or terminator matches strictly more than
    /// `sep_match_len` bits at `self.reader`'s current position.
    ///
    /// Boolean predicate wrapper over `find_longer_in_scope_terminator` used when callers only
    /// need to know whether a local separator is preempted without formatting its text.
    ///
    /// # Arguments
    ///
    /// - `sep_match_len`: Bit length matched by the candidate local separator.
    ///
    /// # Returns
    ///
    /// `true` when `find_longer_in_scope_terminator` finds a strictly longer enclosing match.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    pub(crate) fn is_in_scope_terminator_longer(&mut self, sep_match_len: usize) -> bool {
        self.find_longer_in_scope_terminator(sep_match_len)
            .is_some()
    }

    /// Matches a component's own `terminator`, enforcing `DFDL 1.0 §12.2`/`§12.3.2` longest-match
    /// preemption against strictly longer enclosing terminators.
    ///
    /// Before consuming `terminator`, checks `in_scope_terminators` (deliberately excluding outer
    /// sequence separators via `find_longer_enclosing_terminator`) when `terminator` matches a
    /// positive number of bits (`t_len > 0`). Zero-bit terminators such as `%ES;` skip preemption
    /// here. If a strictly longer enclosing terminator matches at the same position, returns a
    /// parse error without advancing `self.reader`; otherwise consumes `terminator` via
    /// `match_literal_delimiter`.
    ///
    /// # Arguments
    ///
    /// - `terminator`: Raw DFDL `terminator` property string of the current component.
    ///
    /// # Returns
    ///
    /// `Ok(())` after advancing past `terminator`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` if `terminator` is preempted by a strictly longer enclosing
    /// terminator or if `match_literal_delimiter` fails to match `terminator`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    pub(crate) fn match_own_terminator(&mut self, terminator: &str) -> DFDLResult<()> {
        if !self.delim_scope.in_scope_terminators.is_empty() {
            // Measure how many bits the component's own terminator matches at the current cursor;
            // if `None`, fall through to `match_literal_delimiter` for standard mismatch reporting.
            if let Some(t_len) = self.peek_delimiter_match_length(terminator) {
                // Zero-length terminators (e.g. `%ES;`) are not subject to length preemption here.
                if t_len > 0 {
                    // Abort if an enclosing component's terminator claims strictly more bits here.
                    if let Some(longer) = self.find_longer_enclosing_terminator(t_len) {
                        let msg = alloc::format!(
                            "Parse Error: Terminator '{}' preempted by longer enclosing delimiter '{}'",
                            terminator, longer
                        );
                        return Err(DFDLError::parse(
                            dfdl_core::ParseKind::DelimiterMismatch,
                            &msg,
                        ));
                    }
                }
            }
        }
        // Not preempted: consume `terminator` (or report normal mismatch if `t_len` was `None`).
        self.match_literal_delimiter(terminator)
    }

    /// Non-destructively checks whether any enclosing terminator in `self.in_scope_terminators`
    /// matches at `self.reader`'s current position (checked innermost-first).
    ///
    /// Uses pre-compiled `CompiledDelimiter` entries when available and falls back to raw
    /// `peek_literal_delimiter_bits_on` probing, preserving each terminator's own `encoding` and
    /// `ignore_case` settings.
    ///
    /// # Returns
    ///
    /// `true` if at least one in-scope terminator matches at the cursor.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    pub(crate) fn peek_any_in_scope_terminator(&mut self) -> bool {
        // Iterate innermost-to-outermost so common inner terminators short-circuit first.
        self.delim_scope
            .in_scope_terminators
            .iter()
            .rev()
            .any(|delim| match delim.compiled {
                // Fast probe via pre-compiled token table when available on `InScopeDelimiter`.
                Some(ref compiled) => Self::peek_compiled_delimiter_bits_on(
                    self.reader,
                    &delim.encoding,
                    delim.ignore_case,
                    compiled,
                )
                .is_some(),
                // Fallback probe for dynamically built or uncompiled terminator entries.
                None => Self::peek_literal_delimiter_bits_on(
                    self.reader,
                    &delim.encoding,
                    delim.ignore_case,
                    &delim.text,
                )
                .is_some(),
            })
    }

    /// Non-destructively checks whether any active in-scope delimiter or non-mirrored terminator
    /// matches at `self.reader`'s current position (checked innermost-first).
    ///
    /// Used by delimited text scanners and empty-element detectors to stop before an enclosing
    /// initiator, separator, or terminator. Terminators flagged `mirrored_in_delimiters == true`
    /// are skipped in the second chain because they are already present in `in_scope_delimiters`.
    ///
    /// # Returns
    ///
    /// `true` if any delimiter in `in_scope_delimiters` or non-mirrored entry in
    /// `in_scope_terminators` matches at the cursor; `false` when both stacks are empty or none
    /// match.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    pub(crate) fn peek_any_in_scope_delimiter(&mut self) -> bool {
        // Fast exit when no enclosing delimiters or terminators are active.
        if self.delim_scope.in_scope_delimiters.is_empty()
            && self.delim_scope.in_scope_terminators.is_empty()
        {
            return false;
        }
        // Probe `in_scope_delimiters` first, then any unmirrored `in_scope_terminators`.
        self.delim_scope
            .in_scope_delimiters
            .iter()
            .rev()
            .chain(
                self.delim_scope
                    .in_scope_terminators
                    .iter()
                    .rev()
                    .filter(|d| !d.mirrored_in_delimiters),
            )
            .any(|delim| match delim.compiled {
                // Probe pre-compiled delimiter bytes/tokens under this entry's own encoding/case.
                Some(ref compiled) => Self::peek_compiled_delimiter_bits_on(
                    self.reader,
                    &delim.encoding,
                    delim.ignore_case,
                    compiled,
                )
                .is_some(),
                // Fallback to literal string tokenization when `compiled` is `None`.
                None => Self::peek_literal_delimiter_bits_on(
                    self.reader,
                    &delim.encoding,
                    delim.ignore_case,
                    &delim.text,
                )
                .is_some(),
            })
    }

    /// Non-destructively checks whether any outer in-scope delimiter within the prefix slice
    /// `self.in_scope_delimiters[..outer_delims_len]` matches at `self.reader`'s current position.
    ///
    /// Used by nested constructs to probe only delimiters pushed by enclosing scopes prior to the
    /// current component's own delimiters (`outer_delims_len`), probing from innermost outer scope
    /// (`outer_delims_len - 1`) down to `0`.
    ///
    /// # Arguments
    ///
    /// - `outer_delims_len`: Stack depth prefix length of enclosing `in_scope_delimiters`.
    ///
    /// # Returns
    ///
    /// `true` if any delimiter in the `[0..outer_delims_len]` prefix matches at the cursor;
    /// `false` if `outer_delims_len` exceeds the stack length or none match.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    pub(crate) fn peek_outer_in_scope_delimiter(&mut self, outer_delims_len: usize) -> bool {
        // Guard against out-of-bounds prefix lengths if stack depth changed unexpectedly.
        let Some(outer_delims) = self.delim_scope.in_scope_delimiters.get(..outer_delims_len)
        else {
            return false;
        };
        // Check from nearest outer delimiter backward to the outermost delimiter.
        outer_delims.iter().rev().any(|delim| match delim.compiled {
            // Probe pre-compiled delimiter when present.
            Some(ref compiled) => Self::peek_compiled_delimiter_bits_on(
                self.reader,
                &delim.encoding,
                delim.ignore_case,
                compiled,
            )
            .is_some(),
            // Probe raw delimiter text otherwise.
            None => Self::peek_literal_delimiter_bits_on(
                self.reader,
                &delim.encoding,
                delim.ignore_case,
                &delim.text,
            )
            .is_some(),
        })
    }

    /// Unified trailing-separator lookahead checking whether at least `min_matches` occurrences of
    /// `delimiter` lead directly to EOF or a distinct non-empty/`%ES;` enclosing delimiter.
    ///
    /// Always restores `self.reader` to entry position before returning. Enforces
    /// `self.core.limits.max_backtrack_bytes` as a fatal `ImplementationLimit` error (`AUD-H03`) and
    /// propagates any fatal `DFDLError` from `match_literal_delimiter` rather than swallowing it
    /// as `false`.
    pub(crate) fn peek_separators_to_group_end(
        &mut self,
        delimiter: &str,
        min_matches: usize,
    ) -> DFDLResult<bool> {
        // An empty delimiter cannot match as a physical separator.
        if delimiter.is_empty() {
            return Ok(false);
        }
        // Save entry position and enforce `max_backtrack_bytes` (`AUD-H03`).
        let cp = self.reader.checkpoint();
        let start_bit = self.reader.position().0;
        let max_bits = self.core.limits.max_backtrack_bytes.saturating_mul(8);
        let mut count: usize = 0;
        while !self.reader.is_eof() {
            if self.reader.position().0.saturating_sub(start_bit) > max_bits {
                let _ = self.reader.rollback(cp);
                return Err(DFDLError::limit_static(dfdl_core::LimitKind::BacktrackBytes,
                    "Implementation Limit: Backtrack window exceeded while scanning trailing separators",
                ));
            }
            // Stop successfully once an enclosing delimiter or unmirrored terminator distinct
            // from `delimiter` is reached; ignore empty or `%ES;` entries.
            let at_outer_delim = self
                .delim_scope
                .in_scope_delimiters
                .iter()
                .rev()
                .chain(
                    self.delim_scope
                        .in_scope_terminators
                        .iter()
                        .rev()
                        .filter(|d| !d.mirrored_in_delimiters),
                )
                .any(|d| {
                    !d.text.is_empty()
                        && d.text != "%ES;"
                        && d.text != delimiter
                        && match d.compiled {
                            Some(ref compiled) => Self::peek_compiled_delimiter_bits_on(
                                self.reader,
                                &d.encoding,
                                d.ignore_case,
                                compiled,
                            )
                            .is_some(),
                            None => Self::peek_literal_delimiter_bits_on(
                                self.reader,
                                &d.encoding,
                                d.ignore_case,
                                &d.text,
                            )
                            .is_some(),
                        }
                });
            if at_outer_delim {
                break;
            }
            // Record pre-match bit offset to detect zero-width separator matches.
            let pre_sep_bit = self.reader.position().0;
            // Propagate fatal errors immediately; non-fatal mismatch disqualifies trailing run.
            if let Err(e) = self.match_literal_delimiter(delimiter) {
                let _ = self.reader.rollback(cp);
                if e.is_fatal() {
                    return Err(e);
                }
                return Ok(false);
            }
            // Only count non-empty physical separators; break on zero-width matches to avoid loops.
            if self.reader.position().0 > pre_sep_bit {
                count = count.saturating_add(1);
            } else {
                break;
            }
        }
        // Always restore entry position; this is a pure lookahead predicate.
        let _ = self.reader.rollback(cp);
        Ok(count >= min_matches)
    }

    /// Returns `Ok(true)` when zero or more occurrences of `delimiter` lead directly to EOF or an
    /// outer enclosing delimiter (other than `delimiter`), used for `trailingEmptyStrict` checks.
    #[inline]
    pub(crate) fn peek_only_separators_to_group_end(
        &mut self,
        delimiter: &str,
    ) -> DFDLResult<bool> {
        self.peek_separators_to_group_end(delimiter, 0)
    }

    /// Returns `Ok(true)` when ONE or more occurrences of `delimiter` lead directly to EOF or an
    /// outer enclosing delimiter (other than `delimiter`), used for `trailingEmpty`/`trailingEmptyStrict`.
    #[inline]
    pub(crate) fn peek_one_or_more_separators_to_group_end(
        &mut self,
        delimiter: &str,
    ) -> DFDLResult<bool> {
        self.peek_separators_to_group_end(delimiter, 1)
    }
}
