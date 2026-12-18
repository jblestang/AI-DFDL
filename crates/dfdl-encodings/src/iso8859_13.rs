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
//!   character; encoding falls back to ASCII `'?'` (`0x3F`) for characters
//!   outside the ISO-8859-13 repertoire.
//! - Fixed 8-bit code-unit width and 8-bit mandatory text alignment mean byte
//!   offsets advance by 1 per character.
//!
//! # Normative References
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Text encoding properties)
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`dfdl:encodingErrorPolicy`)
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Mandatory text alignment and character widths)

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::EncodingResult;
use crate::error::try_push;
use super::traits::Encoding;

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
    /// `DFDLResult<String>` containing the decoded Unicode text. Because every
    /// byte in `[0x00..=0xFF]` has a valid ISO-8859-13 mapping, this always
    /// succeeds with `Ok(String)` of character length `bytes.len()`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        // Pre-allocate for at least 1 byte per input byte (ASCII is exact; non-ASCII UTF-8 grows up to 3 bytes/char).
        let mut out = String::with_capacity(bytes.len());
        for &b in bytes {
            if b < 0xA0 {
                // Lower 160 values (US-ASCII 0x00..=0x7F and C1 controls 0x80..=0x9F) match Unicode scalar values 1:1.
                out.push(b as char);
            } else {
                // Translate 0xA0..=0xFF via ISO_8859_13_HIGH; checked arithmetic + fallback to U+FFFD avoids panics.
                let ch = b
                    .checked_sub(0xA0)
                    .and_then(|idx| ISO_8859_13_HIGH.get(idx as usize).copied())
                    .unwrap_or('\u{FFFD}');
                out.push(ch);
            }
        }
        Ok(out)
    }

    /// Decodes raw ISO-8859-13 bytes and computes character-to-byte offset mappings.
    ///
    /// # Arguments
    /// - `bytes`: Raw input byte slice encoded in ISO-8859-13.
    ///
    /// # Returns
    /// A `(String, Vec<usize>)` tuple where the first element is the decoded
    /// Unicode text and the second element contains `bytes.len() + 1` byte
    /// offsets `[0, 1, ..., bytes.len()]`, mapping each 0-based character index
    /// to its starting byte offset plus a sentinel end offset.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
    fn decode_text_bytes_with_offsets(&self, bytes: &[u8]) -> (String, Vec<usize>) {
        // Decode full byte slice; infallible for ISO-8859-13, so unwrap_or_default is a safe defensive guard.
        let text = self.decode_text_bytes(bytes).unwrap_or_default();
        // Saturating add avoids overflow on hypothetical usize::MAX slices; holds N char starts + 1 end sentinel.
        let mut offsets = Vec::with_capacity(bytes.len().saturating_add(1));
        for i in 0..=bytes.len() {
            // Fixed single-byte encoding: character index i always begins at byte offset i.
            // Ignore allocation errors from try_push since the offset vector is best-effort here.
            let _ = try_push(&mut offsets, i);
        }
        (text, offsets)
    }

    /// Encodes a UTF-8 `&str` into ISO-8859-13 bytes using replacement fallback.
    ///
    /// Characters in `U+0000..=U+009F` encode directly to their single-byte value.
    /// Characters in `ISO_8859_13_HIGH` encode to `0xA0 + table_index`. Any
    /// character outside the ISO-8859-13 repertoire is replaced with ASCII `'?'`
    /// (`0x3F`) per replacement error policy; callers needing strict error
    /// reporting should invoke `find_unmappable_char` beforehand.
    ///
    /// # Arguments
    /// - `text`: Unicode string slice to encode into ISO-8859-13 bytes.
    ///
    /// # Returns
    /// A `Vec<u8>` containing exactly 1 byte per Unicode scalar value in `text`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        // Output is at most text.len() bytes because every multi-byte UTF-8 char becomes 1 byte.
        let mut out = Vec::with_capacity(text.len());
        for c in text.chars() {
            let u = c as u32;
            if u < 0xA0 {
                // Direct 1:1 mapping for U+0000..=U+009F.
                out.push(u as u8);
            } else if let Some(pos) = ISO_8859_13_HIGH.iter().position(|&hc| hc == c) {
                // Compute 0xA0 + table index safely via checked_add and u8::try_from.
                let byte_val = 0xA0_usize
                    .checked_add(pos)
                    .and_then(|val| u8::try_from(val).ok())
                    .unwrap_or(b'?');
                out.push(byte_val);
            } else {
                // Unmappable Unicode scalar value: substitute ASCII '?' (0x3F).
                out.push(b'?');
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
        text.chars().find(|c| {
            // Characters < 0xA0 are always valid; others must appear in ISO_8859_13_HIGH.
            let u = *c as u32;
            u >= 0xA0 && !ISO_8859_13_HIGH.contains(c)
        })
    }

    /// Returns the character code-unit width in bits (`8`).
    ///
    /// # Returns
    /// `8` bits, as ISO-8859-13 is a fixed-width single-byte encoding.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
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
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        8
    }
}
