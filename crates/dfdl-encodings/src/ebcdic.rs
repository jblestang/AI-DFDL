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
//!   with `0x6F` (EBCDIC `'?'`).
//! - Each character occupies an 8-bit unit with mandatory 8-bit byte alignment.
//!
//! Normative references: [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133), [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135), [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146), [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::EncodingResult;
use crate::error::try_push;
use super::traits::Encoding;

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
    /// Infallible because all 256 byte values are mapped in `EBCDIC_IBM037_TABLE`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        // Reserve at least 1 byte per character (non-ASCII U+0080..=U+00FF chars take 2 UTF-8 bytes).
        let mut out = String::with_capacity(bytes.len());
        for &b in bytes {
            // Bounds-checked lookup into the 256-entry IBM037 table; fallback is defensive only.
            let ch = EBCDIC_IBM037_TABLE.get(b as usize).copied().unwrap_or('\u{FFFD}');
            out.push(ch);
        }
        Ok(out)
    }

    /// Decodes `bytes` as IBM037 and returns 1:1 character starting byte offsets.
    ///
    /// # Arguments
    /// - `bytes`: Raw IBM037 octets to decode.
    ///
    /// # Returns
    /// A tuple `(text, offsets)` where `offsets[i] == i` for `0 <= i <= bytes.len()`.
    fn decode_text_bytes_with_offsets(&self, bytes: &[u8]) -> (String, Vec<usize>) {
        // Decode via table lookup (infallible for 8-bit IBM037).
        let text = self.decode_text_bytes(bytes).unwrap_or_default();
        // Pre-allocate space for bytes.len() character offsets plus the end sentinel.
        let mut offsets = Vec::with_capacity(bytes.len().saturating_add(1));
        for i in 0..=bytes.len() {
            let _ = try_push(&mut offsets, i);
        }
        (text, offsets)
    }

    /// Encodes a Unicode string into IBM037 EBCDIC bytes.
    ///
    /// Performs a reverse lookup in `EBCDIC_IBM037_TABLE` for each Unicode
    /// scalar. Any character not representable in IBM037 is replaced with
    /// `0x6F` (the EBCDIC `'?'` code point).
    ///
    /// # Arguments
    /// - `text`: Unicode string to encode.
    ///
    /// # Returns
    /// A `Vec<u8>` containing one IBM037 byte per scalar value in `text`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        // Each Unicode scalar encodes to exactly one EBCDIC byte.
        let mut out = Vec::with_capacity(text.len());
        for c in text.chars() {
            // Linear scan over the 256-entry table avoids maintaining a separate reverse map.
            if let Some(pos) = EBCDIC_IBM037_TABLE.iter().position(|&tc| tc == c) {
                out.push(pos as u8);
            } else {
                // Unmappable characters substitute with EBCDIC '?' (0x6F) under replace semantics.
                out.push(0x6F); // '?' in EBCDIC IBM037 is 0x6F
            }
        }
        out
    }

    /// Finds the first character in `text` that cannot be represented in IBM037.
    ///
    /// # Arguments
    /// - `text`: Unicode string to inspect before strict unparsing.
    ///
    /// # Returns
    /// `Some(char)` for the first scalar absent from `EBCDIC_IBM037_TABLE`, or
    /// `None` if all characters are representable.
    fn find_unmappable_char(&self, text: &str) -> Option<char> {
        text.chars().find(|c| !EBCDIC_IBM037_TABLE.contains(c))
    }

    /// Returns the character storage unit width in bits (`8`).
    #[inline]
    fn unit_bits(&self) -> usize {
        8
    }

    /// Returns the mandatory alignment requirement in bits (`8`, i.e., byte-aligned).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146)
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
}
