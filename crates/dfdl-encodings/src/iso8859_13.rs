//! ISO-8859-13 (Latin-7 / Baltic Rim) character encoding implementation.
//!
//! Provides a fixed-width, single-byte `Encoding` handler for ISO/IEC 8859-13,
//! used when DFDL schemas specify `dfdl:encoding="ISO-8859-13"` for text
//! elements, initiators, terminators, and delimiters.
//!
//! # Architecture & Mapping Invariants
//! - Bytes in `[0x00..=0x9F]` (ASCII and C1 controls) map 1:1 to Unicode code
//!   points `U+0000..=U+009F`.
//! - Bytes in `[0xA0..=0xFF]` map via the 96-entry static table
//!   `ISO_8859_13_HIGH`, covering Baltic Rim (Latvian, Lithuanian, Estonian),
//!   Polish, German, and Nordic characters as well as typographic quotes.
//! - Every 8-bit byte value `[0x00..=0xFF]` decodes to a defined Unicode
//!   character; encoding falls back to ASCII `'?'` (`0x3F`, matching Apache Daffodil /
//!   JVM charset replacement rather than ICU `0x1A` SUB) for characters outside the
//!   ISO-8859-13 repertoire.
//! - Fixed 8-bit code-unit width and 8-bit mandatory text alignment mean byte
//!   offsets advance by 1 per character.
//!
//! # Normative References (GFD-R-P.240)
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) — Common Content and Framing Properties
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) — Character Encoding and Decoding Errors
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Mandatory Text Alignment

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use super::traits::Encoding;
use crate::error::{try_push, try_push_char, try_reserve_string, try_reserve_vec, EncodingResult};

/// Standard ISO-8859-13 / Latin-7 byte-to-Unicode lookup table for `[0xA0..=0xFF]`.
///
/// Entry `i` (`0 <= i < 96`) corresponds to raw byte value `0xA0 + i`. Unlike
/// ISO-8859-1 (Latin-1), all 96 high-byte slots are populated with Baltic Rim,
/// Polish, and typographic punctuation code points (for example `0xA1` -> `U+201D`
/// right double quotation mark, `0xFF` -> `U+2019` right single quotation mark).
///
/// # Normative References
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
#[rustfmt::skip]
static ISO_8859_13_HIGH: [char; 96] = [
    '\u{00A0}', '\u{201D}', '\u{00A2}', '\u{00A3}', '\u{00A4}', '\u{201E}', '\u{00A6}', '\u{00A7}',
    '\u{00D8}', '\u{00A9}', '\u{0156}', '\u{00AB}', '\u{00AC}', '\u{00AD}', '\u{00AE}', '\u{00C6}',
    '\u{00B0}', '\u{00B1}', '\u{00B2}', '\u{00B3}', '\u{201C}', '\u{00B5}', '\u{00B6}', '\u{00B7}',
    '\u{00F8}', '\u{00B9}', '\u{0157}', '\u{00BB}', '\u{00BC}', '\u{00BD}', '\u{00BE}', '\u{00E6}',
    '\u{0104}', '\u{012E}', '\u{0100}', '\u{0106}', '\u{00C4}', '\u{00C5}', '\u{0118}', '\u{0112}',
    '\u{010C}', '\u{00C9}', '\u{0179}', '\u{0116}', '\u{0122}', '\u{0136}', '\u{012A}', '\u{013B}',
    '\u{0160}', '\u{0143}', '\u{0145}', '\u{00D3}', '\u{014C}', '\u{00D5}', '\u{00D6}', '\u{00D7}',
    '\u{0172}', '\u{0141}', '\u{015A}', '\u{016A}', '\u{00DC}', '\u{017B}', '\u{017D}', '\u{00DF}',
    '\u{0105}', '\u{012F}', '\u{0101}', '\u{0107}', '\u{00E4}', '\u{00E5}', '\u{0119}', '\u{0113}',
    '\u{010D}', '\u{00E9}', '\u{017A}', '\u{0117}', '\u{0123}', '\u{0137}', '\u{012B}', '\u{013C}',
    '\u{0161}', '\u{0144}', '\u{0146}', '\u{00F3}', '\u{014D}', '\u{00F5}', '\u{00F6}', '\u{00F7}',
    '\u{0173}', '\u{0142}', '\u{015B}', '\u{016B}', '\u{00FC}', '\u{017C}', '\u{017E}', '\u{2019}',
];

/// ISO-8859-13 (Latin-7) character encoding handler implementing `Encoding`.
///
/// Stateless unit struct representing the fixed 8-bit ISO/IEC 8859-13 encoding.
/// It is `Send + Sync + 'static` and zero-sized, allowing cheap copying and
/// sharing across parser and unparser contexts.
///
/// # Normative References
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Iso8859_13Encoding;

impl Iso8859_13Encoding {
    /// Decodes a single ISO-8859-13 byte into its Unicode scalar value.
    #[inline]
    #[must_use]
    pub(crate) fn decode_byte(b: u8) -> char {
        if b < 0xA0 {
            b as char
        } else {
            b.checked_sub(0xA0)
                .and_then(|idx| ISO_8859_13_HIGH.get(idx as usize).copied())
                .unwrap_or('\u{FFFD}')
        }
    }

    /// Encodes a single Unicode scalar value into its ISO-8859-13 byte, or `None` if unmappable.
    #[inline]
    #[must_use]
    pub(crate) fn encode_char(c: char) -> Option<u8> {
        let u = c as u32;
        if u < 0xA0 {
            // Direct 1:1 mapping for U+0000..=U+009F.
            Some(u as u8)
        } else {
            ISO_8859_13_HIGH
                .iter()
                .position(|&hc| hc == c)
                .and_then(|pos| 0xA0_usize.checked_add(pos))
                .and_then(|val| u8::try_from(val).ok())
        }
    }
}

impl Encoding for Iso8859_13Encoding {
    /// Returns the canonical IANA / DFDL encoding name (`"ISO-8859-13"`).
    ///
    /// # Returns
    /// The static uppercase encoding identifier `"ISO-8859-13"`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
    #[inline]
    fn name(&self) -> &str {
        "ISO-8859-13"
    }

    /// Decodes a raw byte slice from ISO-8859-13 into a UTF-8 `String`.
    ///
    /// # Arguments
    /// - `bytes`: Raw input byte slice encoded in ISO-8859-13 (1 byte per character).
    ///
    /// # Returns
    /// `EncodingResult<String>` containing the decoded Unicode text. Because every
    /// byte in `[0x00..=0xFF]` has a valid ISO-8859-13 mapping, this succeeds with
    /// character length `bytes.len()` unless allocation fails.
    ///
    /// # Errors
    /// Returns [`EncodingError::AllocationFailed`](crate::EncodingError::AllocationFailed) on OOM.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        let mut out = String::new();
        try_reserve_string(&mut out, bytes.len())?;
        for &b in bytes {
            try_push_char(&mut out, Self::decode_byte(b))?;
        }
        Ok(out)
    }

    /// Decodes raw ISO-8859-13 bytes and computes character-to-byte offset mappings.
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

    /// Encodes a UTF-8 `&str` into ISO-8859-13 bytes using replacement fallback.
    ///
    /// Characters outside the ISO-8859-13 repertoire are replaced with ASCII `'?'`
    /// (`0x3F`, matching Apache Daffodil / JVM replacement rather than ICU `0x1A` SUB).
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        let _ = try_reserve_vec(&mut out, text.len());
        for c in text.chars() {
            // Unmappable Unicode scalar value: substitute ASCII '?' (0x3F).
            let byte_val = Self::encode_char(c).unwrap_or(b'?');
            if try_push(&mut out, byte_val).is_err() {
                break;
            }
        }
        out
    }

    /// Scans `text` for the first character that cannot be represented in ISO-8859-13.
    ///
    /// Used by unparsing paths when `dfdl:encodingErrorPolicy="error"` is active
    /// to reject unencodable characters before lossy replacement occurs.
    ///
    /// # Arguments
    /// - `text`: Unicode string slice to validate against the ISO-8859-13 repertoire.
    ///
    /// # Returns
    /// `Some(char)` for the first character with scalar value `>= 0xA0` absent
    /// from `ISO_8859_13_HIGH`, or `None` if all characters are encodable.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    fn find_unmappable_char(&self, text: &str) -> Option<char> {
        text.chars().find(|&c| Self::encode_char(c).is_none())
    }

    /// Returns the character code-unit width in bits (`8`).
    ///
    /// # Returns
    /// `8` bits, as ISO-8859-13 is a fixed-width single-byte encoding.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
    #[inline]
    fn unit_bits(&self) -> usize {
        8
    }

    /// Returns the mandatory text alignment in bits (`8`).
    ///
    /// # Returns
    /// `8` bits (1 byte boundary), required for single-byte ISO-8859 encodings.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        8
    }
}
