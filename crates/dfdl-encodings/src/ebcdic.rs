//! EBCDIC (IBM037 / CP037) character encoding implementation.
//!
//! Provides `EbcdicEncoding`, implementing the `Encoding` trait for IBM Code
//! Page 037 (US/Canada EBCDIC) using a 256-entry static translation table.
//!
//! # Architecture Role
//! Dispatched by `EncodingKind::Ebcdic` for schemas specifying EBCDIC encodings
//! such as `IBM037`, `CP037`, or `EBCDIC-CP-US`.
//!
//! # Key Invariants
//! - `EBCDIC_IBM037_TABLE` defines a complete 1-to-1 bijection between raw
//!   EBCDIC bytes `0x00..=0xFF` and Unicode code points `U+0000..=U+00FF`,
//!   including IBM037/OGF DFDL positions (`0x4A` = `U+00A2`, `0x4F` = `|`,
//!   `0x5A` = `!`, `0x5F` = `U+00AC`, `0xBA` = `[`, `0xBB` = `]`).
//! - Because every 8-bit value is defined in IBM037, decoding never encounters
//!   malformed byte sequences (`has_malformed_input` remains `false`).
//! - Encoding replaces any Unicode scalar absent from `EBCDIC_IBM037_TABLE`
//!   with `0x6F` (EBCDIC `'?'`, matching Apache Daffodil / JVM charset replacement
//!   rather than ICU `0x3F` SUB) via the O(1) `EBCDIC_IBM037_REVERSE` lookup table.
//! - Each character occupies an 8-bit unit with mandatory 8-bit byte alignment.
//!
//! Normative references (GFD-R-P.240): [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133), [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135), [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144), [DFDL 1.0 §33 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use super::traits::Encoding;
use crate::error::{try_push, try_push_char, try_reserve_string, try_reserve_vec, EncodingResult};

/// Standard IBM037 / EBCDIC-US byte-to-Unicode mapping table (`0x00..=0xFF`).
///
/// Indexed directly by raw EBCDIC byte value in 16-byte rows (`0x00..=0x0F`
/// through `0xF0..=0xFF`). Preserves IBM037 C0/C1 control mappings (`0x15` =
/// `U+0085` NEL, `0x25` = `U+000A` LF) and standard US punctuation slots
/// (`0x40` = space, `0x6F` = `'?'`, `0x4A` = `¢`, `0x4F` = `|`, `0x5A` = `!`,
/// `0x5F` = `¬`, `0xBA` = `[`, `0xBB` = `]`).
///
/// # Normative References
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)
#[rustfmt::skip]
static EBCDIC_IBM037_TABLE: [char; 256] = [
    '\u{0000}', '\u{0001}', '\u{0002}', '\u{0003}', '\u{009C}', '\u{0009}', '\u{0086}', '\u{007F}',
    '\u{0097}', '\u{008D}', '\u{008E}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{000E}', '\u{000F}',
    '\u{0010}', '\u{0011}', '\u{0012}', '\u{0013}', '\u{009D}', '\u{0085}', '\u{0008}', '\u{0087}',
    '\u{0018}', '\u{0019}', '\u{0092}', '\u{008F}', '\u{001C}', '\u{001D}', '\u{001E}', '\u{001F}',
    '\u{0080}', '\u{0081}', '\u{0082}', '\u{0083}', '\u{0084}', '\u{000A}', '\u{0017}', '\u{001B}',
    '\u{0088}', '\u{0089}', '\u{008A}', '\u{008B}', '\u{008C}', '\u{0005}', '\u{0006}', '\u{0007}',
    '\u{0090}', '\u{0091}', '\u{0016}', '\u{0093}', '\u{0094}', '\u{0095}', '\u{0096}', '\u{0004}',
    '\u{0098}', '\u{0099}', '\u{009A}', '\u{009B}', '\u{0014}', '\u{0015}', '\u{009E}', '\u{001A}',
    ' ',        '\u{00A0}', '\u{00E2}', '\u{00E4}', '\u{00E0}', '\u{00E1}', '\u{00E3}', '\u{00E5}',
    '\u{00E7}', '\u{00F1}', '\u{00A2}', '.',  '<',        '(',        '+',        '|',
    '&',        '\u{00E9}', '\u{00EA}', '\u{00EB}', '\u{00E8}', '\u{00ED}', '\u{00EE}', '\u{00EF}',
    '\u{00EC}', '\u{00DF}', '!',        '$',        '*',        ')',        ';',        '\u{00AC}',
    '-',        '/',        '\u{00C2}', '\u{00C4}', '\u{00C0}', '\u{00C1}', '\u{00C3}', '\u{00C5}',
    '\u{00C7}', '\u{00D1}', '¦',        ',',        '%',        '_',        '>',        '?',
    '\u{00F8}', '\u{00C9}', '\u{00CA}', '\u{00CB}', '\u{00C8}', '\u{00CD}', '\u{00CE}', '\u{00CF}',
    '\u{00CC}', '`',        ':',        '#',        '@',        '\'',       '=',        '"',
    '\u{00D8}', 'a',        'b',        'c',        'd',        'e',        'f',        'g',
    'h',        'i',        '\u{00AB}', '\u{00BB}', '\u{00F0}', '\u{00FD}', '\u{00FE}', '\u{00B1}',
    '\u{00B0}', 'j',        'k',        'l',        'm',        'n',        'o',        'p',
    'q',        'r',        '\u{00AA}', '\u{00BA}', '\u{00E6}', '\u{00B8}', '\u{00C6}', '\u{00A4}',
    '\u{00B5}', '~',        's',        't',        'u',        'v',        'w',        'x',
    'y',        'z',        '\u{00A1}', '\u{00BF}', '\u{00D0}', '\u{00DD}', '\u{00DE}', '\u{00AE}',
    '^',        '£',        '¥',        '·',        '©',        '§',        '¶',        '¼',
    '½',        '¾',        '[',        ']',        '¯',        '¨',        '´',        '×',
    '{',        'A',        'B',        'C',        'D',        'E',        'F',        'G',
    'H',        'I',        '\u{00AD}', '\u{00F4}', '\u{00F6}', '\u{00F2}', '\u{00F3}', '\u{00F5}',
    '}',        'J',        'K',        'L',        'M',        'N',        'O',        'P',
    'Q',        'R',        '\u{00B9}', '\u{00FB}', '\u{00FC}', '\u{00F9}', '\u{00FA}', '\u{00FF}',
    '\\',       '\u{00F7}', 'S',        'T',        'U',        'V',        'W',        'X',
    'Y',        'Z',        '\u{00B2}', '\u{00D4}', '\u{00D6}', '\u{00D2}', '\u{00D3}', '\u{00D5}',
    '0',        '1',        '2',        '3',        '4',        '5',        '6',        '7',
    '8',        '9',        '\u{00B3}', '\u{00DB}', '\u{00DC}', '\u{00D9}', '\u{00DA}', '\u{009F}',
];

/// Exact O(1) reverse lookup table mapping Unicode code points `U+0000..=U+00FF` to IBM037 bytes.
///
/// Inverse bijection of `EBCDIC_IBM037_TABLE`.
#[rustfmt::skip]
static EBCDIC_IBM037_REVERSE: [u8; 256] = [
    0x00, 0x01, 0x02, 0x03, 0x37, 0x2D, 0x2E, 0x2F, 0x16, 0x05, 0x25, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F,
    0x10, 0x11, 0x12, 0x13, 0x3C, 0x3D, 0x32, 0x26, 0x18, 0x19, 0x3F, 0x27, 0x1C, 0x1D, 0x1E, 0x1F,
    0x40, 0x5A, 0x7F, 0x7B, 0x5B, 0x6C, 0x50, 0x7D, 0x4D, 0x5D, 0x5C, 0x4E, 0x6B, 0x60, 0x4B, 0x61,
    0xF0, 0xF1, 0xF2, 0xF3, 0xF4, 0xF5, 0xF6, 0xF7, 0xF8, 0xF9, 0x7A, 0x5E, 0x4C, 0x7E, 0x6E, 0x6F,
    0x7C, 0xC1, 0xC2, 0xC3, 0xC4, 0xC5, 0xC6, 0xC7, 0xC8, 0xC9, 0xD1, 0xD2, 0xD3, 0xD4, 0xD5, 0xD6,
    0xD7, 0xD8, 0xD9, 0xE2, 0xE3, 0xE4, 0xE5, 0xE6, 0xE7, 0xE8, 0xE9, 0xBA, 0xE0, 0xBB, 0xB0, 0x6D,
    0x79, 0x81, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x91, 0x92, 0x93, 0x94, 0x95, 0x96,
    0x97, 0x98, 0x99, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7, 0xA8, 0xA9, 0xC0, 0x4F, 0xD0, 0xA1, 0x07,
    0x20, 0x21, 0x22, 0x23, 0x24, 0x15, 0x06, 0x17, 0x28, 0x29, 0x2A, 0x2B, 0x2C, 0x09, 0x0A, 0x1B,
    0x30, 0x31, 0x1A, 0x33, 0x34, 0x35, 0x36, 0x08, 0x38, 0x39, 0x3A, 0x3B, 0x04, 0x14, 0x3E, 0xFF,
    0x41, 0xAA, 0x4A, 0xB1, 0x9F, 0xB2, 0x6A, 0xB5, 0xBD, 0xB4, 0x9A, 0x8A, 0x5F, 0xCA, 0xAF, 0xBC,
    0x90, 0x8F, 0xEA, 0xFA, 0xBE, 0xA0, 0xB6, 0xB3, 0x9D, 0xDA, 0x9B, 0x8B, 0xB7, 0xB8, 0xB9, 0xAB,
    0x64, 0x65, 0x62, 0x66, 0x63, 0x67, 0x9E, 0x68, 0x74, 0x71, 0x72, 0x73, 0x78, 0x75, 0x76, 0x77,
    0xAC, 0x69, 0xED, 0xEE, 0xEB, 0xEF, 0xEC, 0xBF, 0x80, 0xFD, 0xFE, 0xFB, 0xFC, 0xAD, 0xAE, 0x59,
    0x44, 0x45, 0x42, 0x46, 0x43, 0x47, 0x9C, 0x48, 0x54, 0x51, 0x52, 0x53, 0x58, 0x55, 0x56, 0x57,
    0x8C, 0x49, 0xCD, 0xCE, 0xCB, 0xCF, 0xCC, 0xE1, 0x70, 0xDD, 0xDE, 0xDB, 0xDC, 0x8D, 0x8E, 0xDF,
];

/// EBCDIC (IBM037 / CP037) character encoding handler.
///
/// Stateless zero-sized implementation of `Encoding` for 8-bit IBM037 text.
///
/// # Normative References
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct EbcdicEncoding;

impl EbcdicEncoding {
    /// Decodes a single IBM037 EBCDIC byte into its Unicode scalar value.
    #[inline]
    #[must_use]
    pub(crate) fn decode_byte(b: u8) -> char {
        EBCDIC_IBM037_TABLE
            .get(b as usize)
            .copied()
            .unwrap_or('\u{FFFD}')
    }

    /// Encodes a single Unicode scalar value into its IBM037 byte in O(1) time.
    #[inline]
    #[must_use]
    pub(crate) fn encode_char(ch: char) -> Option<u8> {
        usize::try_from(ch as u32)
            .ok()
            .and_then(|idx| EBCDIC_IBM037_REVERSE.get(idx).copied())
    }
}

impl Encoding for EbcdicEncoding {
    /// Returns the canonical charset name `"IBM037"`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    #[inline]
    fn name(&self) -> &str {
        "IBM037"
    }

    /// Decodes a raw IBM037 EBCDIC byte slice into a Unicode `String`.
    ///
    /// Each byte `b` in `0x00..=0xFF` is translated via `EBCDIC_IBM037_TABLE`,
    /// yielding one Unicode `char` in `U+0000..=U+00FF` per input byte.
    ///
    /// # Arguments
    /// - `bytes`: Raw IBM037 octets to decode.
    ///
    /// # Returns
    /// Always returns `Ok(String)` with character count equal to `bytes.len()`.
    ///
    /// # Errors
    /// Returns [`EncodingError::AllocationFailed`](crate::EncodingError::AllocationFailed) on OOM.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        let mut out = String::new();
        try_reserve_string(&mut out, bytes.len())?;
        for &b in bytes {
            try_push_char(&mut out, Self::decode_byte(b))?;
        }
        Ok(out)
    }

    /// Decodes `bytes` as IBM037 and returns 1:1 character starting byte offsets.
    ///
    /// On OOM, stops cleanly keeping `offsets` aligned with decoded characters.
    fn decode_text_bytes_with_offsets(&self, bytes: &[u8]) -> (String, Vec<usize>) {
        let mut text = String::new();
        let mut offsets = Vec::new();
        let _ = try_reserve_string(&mut text, bytes.len());
        let _ = try_reserve_vec(&mut offsets, bytes.len().saturating_add(1));
        for (i, &b) in bytes.iter().enumerate() {
            if try_push(&mut offsets, i).is_err()
                || try_push_char(&mut text, Self::decode_byte(b)).is_err()
            {
                if offsets.len() > text.chars().count() {
                    offsets.pop();
                }
                return (text, offsets);
            }
        }
        let _ = try_push(&mut offsets, bytes.len());
        (text, offsets)
    }

    /// Encodes a Unicode string into IBM037 EBCDIC bytes in O(N) time.
    ///
    /// Uses the O(1) `EBCDIC_IBM037_REVERSE` lookup table. Unmappable characters are
    /// replaced with `0x6F` (IBM037 `'?'`, matching Apache Daffodil / JVM replacement
    /// rather than ICU `0x3F` SUB).
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        let _ = try_reserve_vec(&mut out, text.len());
        for c in text.chars() {
            // Unmappable characters substitute with EBCDIC '?' (0x6F) under replace semantics.
            let b = Self::encode_char(c).unwrap_or(0x6F);
            if try_push(&mut out, b).is_err() {
                break;
            }
        }
        out
    }

    /// Finds the first character in `text` that cannot be represented in IBM037 (O(N)).
    fn find_unmappable_char(&self, text: &str) -> Option<char> {
        text.chars().find(|&c| Self::encode_char(c).is_none())
    }

    /// Returns the character storage unit width in bits (`8`).
    #[inline]
    fn unit_bits(&self) -> usize {
        8
    }

    /// Returns the mandatory alignment requirement in bits (`8`, i.e., byte-aligned).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        8
    }
}

/// Unit tests verifying IBM037 codepoint mappings and round-trip invariants.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Verifies Wave PU1 `P0-1`: OGF DFDL / IBM037 codepoints at `0x4A`, `0x4F`, `0x5A`, `0x5F`, `0xBA`, `0xBB`.
    ///
    /// Ensures the six punctuation characters that frequently differ across
    /// EBCDIC variants decode to `¢|!¬[]` and round-trip back identically.
    #[test]
    fn test_wave_pu1_ibm037_spec_positions() {
        // Arrange: construct handler and the six IBM037 test byte positions.
        let enc = EbcdicEncoding;
        let bytes = [0x4Au8, 0x4F, 0x5A, 0x5F, 0xBA, 0xBB];
        // Act: decode IBM037 bytes into Unicode.
        let decoded = enc.decode_text_bytes(&bytes).unwrap();
        // Assert: verify exact Unicode code points and lossless re-encoding.
        assert_eq!(decoded, "\u{00A2}|!\u{00AC}[]");
        assert_eq!(enc.encode_text_string(&decoded), bytes);
    }

    /// Verifies that `EBCDIC_IBM037_REVERSE` is the exact inverse bijection of `EBCDIC_IBM037_TABLE`.
    #[test]
    fn test_ibm037_reverse_table_bijection() {
        for b in 0u8..=255 {
            let ch = EbcdicEncoding::decode_byte(b);
            assert_eq!(EbcdicEncoding::encode_char(ch), Some(b));
        }
        assert_eq!(EbcdicEncoding::encode_char('\u{20AC}'), None);
        assert_eq!(EbcdicEncoding::encode_char('\u{0100}'), None);
    }
}
