//! ISO-8859-1 (Latin-1) and Windows-1252 (CP1252) character encoding implementations.
//!
//! Provides two closely related 8-bit single-byte `Encoding` handlers:
//! - `Iso8859_1Encoding`: strict identity mapping of `0x00..=0xFF` to Unicode
//!   `U+0000..=U+00FF`.
//! - `Cp1252Encoding`: Windows-1252 superset of Latin-1 printable characters
//!   that assigns printable Unicode scalars to `0x80..=0x9F` while treating the
//!   five undefined holes (`0x81`, `0x8D`, `0x8F`, `0x90`, `0x9D`) as malformed.
//!
//! # Architecture Role
//! Dispatched by `EncodingKind::Iso8859_1` and `EncodingKind::Cp1252` for
//! single-byte Western European text schemas.
//!
//! # Key Invariants
//! - Both codecs use fixed 8-bit storage units (`unit_bits = 8`) and mandatory
//!   8-bit byte alignment (`mandatory_alignment_bits = 8`).
//! - Every input byte decodes to exactly one Unicode `char`, so offset vectors
//!   always hold `bytes.len() + 1` entries (`0..=bytes.len()`).
//! - Unmappable Unicode characters encode to `b'?'` (`0x3F`, matching Apache Daffodil /
//!   JVM charset replacement rather than ICU `0x1A` SUB) in lossy mode; strict unparsing
//!   inspects `find_unmappable_char` beforehand.
//!
//! Normative references (GFD-R-P.240): [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133), [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135), [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144), [DFDL 1.0 §33 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use super::traits::Encoding;
use crate::error::{try_push, try_push_char, try_reserve_string, try_reserve_vec, EncodingResult};

/// ISO-8859-1 (Latin-1) character encoding handler.
///
/// Stateless zero-sized implementation of `Encoding` mapping every byte
/// `0x00..=0xFF` directly to Unicode scalar `U+0000..=U+00FF`.
///
/// # Normative References
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Iso8859_1Encoding;

impl Encoding for Iso8859_1Encoding {
    /// Returns the canonical IANA charset name `"ISO-8859-1"`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    #[inline]
    fn name(&self) -> &str {
        "ISO-8859-1"
    }

    /// Decodes a raw byte slice as ISO-8859-1 into a UTF-8 `String`.
    ///
    /// Every byte `b` widens directly to `b as char` (`U+0000..=U+00FF`),
    /// preserving both C0/C1 control codes and Latin-1 characters losslessly.
    ///
    /// # Arguments
    /// - `bytes`: Raw input octets to decode.
    ///
    /// # Returns
    /// Always returns `Ok(String)` with character count equal to `bytes.len()`.
    ///
    /// # Errors
    /// Returns [`EncodingError::AllocationFailed`](crate::EncodingError::AllocationFailed) on OOM.
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        let mut out = String::new();
        try_reserve_string(&mut out, bytes.len())?;
        for &b in bytes {
            // Identity mapping between ISO-8859-1 bytes and the first 256 Unicode code points.
            try_push_char(&mut out, b as char)?;
        }
        Ok(out)
    }

    /// Decodes `bytes` as ISO-8859-1 and returns 1:1 character starting byte offsets.
    ///
    /// On OOM, stops cleanly keeping `offsets` aligned with decoded characters.
    fn decode_text_bytes_with_offsets(&self, bytes: &[u8]) -> (String, Vec<usize>) {
        let mut text = String::new();
        let mut offsets = Vec::new();
        let _ = try_reserve_string(&mut text, bytes.len());
        let _ = try_reserve_vec(&mut offsets, bytes.len().saturating_add(1));
        for (i, &b) in bytes.iter().enumerate() {
            if try_push(&mut offsets, i).is_err() || try_push_char(&mut text, b as char).is_err() {
                if offsets.len() > text.chars().count() {
                    offsets.pop();
                }
                return (text, offsets);
            }
        }
        let _ = try_push(&mut offsets, bytes.len());
        (text, offsets)
    }

    /// Encodes a Unicode string into ISO-8859-1 bytes.
    ///
    /// Scalars in `U+0000..=U+00FF` are truncated to `u8`; scalars above
    /// `U+00FF` are replaced with `b'?'` (`0x3F`, matching Apache Daffodil / JVM replacement).
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        let _ = try_reserve_vec(&mut out, text.len());
        for ch in text.chars() {
            let u = ch as u32;
            // Only code points <= 255 exist in ISO-8859-1; higher code points fall back to '?'.
            let b = if u <= 255 { u as u8 } else { b'?' };
            if try_push(&mut out, b).is_err() {
                break;
            }
        }
        out
    }

    /// Finds the first character in `text` outside `U+0000..=U+00FF`.
    ///
    /// # Arguments
    /// - `text`: Unicode string to validate prior to strict unparsing.
    ///
    /// # Returns
    /// `Some(char)` for the first scalar with code point `> 255`, or `None` if
    /// all characters fit in ISO-8859-1.
    #[inline]
    fn find_unmappable_char(&self, text: &str) -> Option<char> {
        text.chars().find(|c| (*c as u32) > 255)
    }

    /// Returns the character storage unit width in bits (`8`).
    #[inline]
    fn unit_bits(&self) -> usize {
        8
    }

    /// Returns the mandatory alignment width in bits (`8`, i.e., byte-aligned).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        8
    }
}

/// Windows-1252 (`0x80..=0x9F` printable codepage extension over Latin-1) encoding handler.
///
/// Matches ISO-8859-1 on `0x00..=0x7F` and `0xA0..=0xFF`, while mapping the
/// `0x80..=0x9F` C1 region through `CP1252_HIGH_MAP`.
///
/// # Normative References
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Cp1252Encoding;

/// Microsoft Windows-1252 Unicode mapping table for bytes `0x80..=0x9F`.
///
/// Entry `i` corresponds to byte `0x80 + i`. Undefined Windows-1252 codepage
/// holes (`0x81`, `0x8D`, `0x8F`, `0x90`, `0x9D`) store `'\u{FFFD}'` so
/// decoding replaces malformed bytes while `encode_char` skips them.
const CP1252_HIGH_MAP: [char; 32] = [
    '\u{20AC}', '\u{FFFD}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{FFFD}', '\u{017D}', '\u{FFFD}',
    '\u{FFFD}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{FFFD}', '\u{017E}', '\u{0178}',
];

impl Cp1252Encoding {
    /// Decodes a single Windows-1252 byte into its Unicode scalar value.
    ///
    /// Bytes in `0x80..=0x9F` are resolved via `CP1252_HIGH_MAP` (returning
    /// `U+FFFD` for the five undefined holes); all other bytes widen directly
    /// as Latin-1 (`b as char`).
    ///
    /// # Arguments
    /// - `b`: Single Windows-1252 input byte.
    ///
    /// # Returns
    /// The decoded Unicode `char`, or `U+FFFD` if `b` is an undefined hole.
    #[inline]
    pub(crate) fn decode_byte(b: u8) -> char {
        // Windows-1252 diverges from ISO-8859-1 solely in the 0x80..=0x9F range.
        if (0x80..=0x9F).contains(&b) {
            CP1252_HIGH_MAP
                .get(b.saturating_sub(0x80) as usize)
                .copied()
                .unwrap_or('\u{FFFD}')
        } else {
            b as char
        }
    }

    /// Encodes a Unicode scalar into a single Windows-1252 byte if representable.
    ///
    /// Accepts `U+0000..=U+007F` and `U+00A0..=U+00FF` directly, and searches
    /// `CP1252_HIGH_MAP` for the 27 defined characters in `0x80..=0x9F`. Notice
    /// that C1 control scalars `U+0080..=U+009F` and `U+FFFD` are excluded.
    ///
    /// # Arguments
    /// - `ch`: Unicode scalar value to encode.
    ///
    /// # Returns
    /// `Some(byte)` if `ch` is valid in Windows-1252, or `None` if unmappable.
    #[inline]
    pub(crate) fn encode_char(ch: char) -> Option<u8> {
        let u = ch as u32;
        // Fast path for ASCII and upper Latin-1 characters outside the 0x80..=0x9F codepage window.
        if u <= 0x7F || (0xA0..=0xFF).contains(&u) {
            return Some(u as u8);
        }
        // Exclude U+FFFD placeholders so the replacement character itself is not falsely mapped.
        CP1252_HIGH_MAP
            .iter()
            .position(|&mapped| mapped != '\u{FFFD}' && mapped == ch)
            .map(|idx| 0x80u8.saturating_add(idx as u8))
    }

    /// Returns `true` if `bytes` contains any undefined Windows-1252 hole (`0x81`, `0x8D`, `0x8F`, `0x90`, `0x9D`).
    ///
    /// # Arguments
    /// - `bytes`: Raw Windows-1252 input octets to inspect.
    ///
    /// # Returns
    /// `true` if at least one undefined codepoint is present, `false` otherwise.
    #[inline]
    pub(crate) fn has_malformed_bytes(bytes: &[u8]) -> bool {
        bytes
            .iter()
            .any(|&b| matches!(b, 0x81 | 0x8D | 0x8F | 0x90 | 0x9D))
    }
}

impl Encoding for Cp1252Encoding {
    /// Returns the canonical charset name `"windows-1252"`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    #[inline]
    fn name(&self) -> &str {
        "windows-1252"
    }

    /// Decodes a raw Windows-1252 byte slice into a Unicode `String`.
    ///
    /// Undefined holes (`0x81`, `0x8D`, `0x8F`, `0x90`, `0x9D`) decode to
    /// `U+FFFD` (`encodingErrorPolicy="replace"` semantics).
    ///
    /// # Arguments
    /// - `bytes`: Raw input octets to decode.
    ///
    /// # Returns
    /// Always returns `Ok(String)` containing one Unicode `char` per input byte.
    ///
    /// # Errors
    /// Returns [`EncodingError::AllocationFailed`](crate::EncodingError::AllocationFailed) on OOM;
    /// callers enforcing strict error policy must check `has_malformed_input`.
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        let mut out = String::new();
        try_reserve_string(&mut out, bytes.len())?;
        for &b in bytes {
            try_push_char(&mut out, Self::decode_byte(b))?;
        }
        Ok(out)
    }

    /// Decodes `bytes` as Windows-1252 and returns 1:1 character starting byte offsets.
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

    /// Encodes a Unicode string into Windows-1252 bytes.
    ///
    /// Unmappable characters fall back to `b'?'` (`0x3F`, matching Apache Daffodil / JVM replacement).
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        let _ = try_reserve_vec(&mut out, text.len());
        for ch in text.chars() {
            // Substitute unrepresentable scalars with '?' under replace semantics.
            if try_push(&mut out, Self::encode_char(ch).unwrap_or(b'?')).is_err() {
                break;
            }
        }
        out
    }

    /// Finds the first character in `text` that is unmappable in Windows-1252.
    ///
    /// # Arguments
    /// - `text`: Unicode string to validate prior to strict unparsing.
    ///
    /// # Returns
    /// `Some(char)` for the first character where `encode_char` returns `None`,
    /// or `None` if all characters are representable.
    #[inline]
    fn find_unmappable_char(&self, text: &str) -> Option<char> {
        text.chars().find(|&c| Self::encode_char(c).is_none())
    }

    /// Checks whether `bytes` contains any undefined Windows-1252 codepage hole.
    ///
    /// # Arguments
    /// - `bytes`: Raw input octets to check for `encodingErrorPolicy="error"`.
    ///
    /// # Returns
    /// `true` if `bytes` contains `0x81`, `0x8D`, `0x8F`, `0x90`, or `0x9D`.
    #[inline]
    fn has_malformed_input(&self, bytes: &[u8]) -> bool {
        Self::has_malformed_bytes(bytes)
    }

    /// Returns the character storage unit width in bits (`8`).
    #[inline]
    fn unit_bits(&self) -> usize {
        8
    }

    /// Returns the mandatory alignment width in bits (`8`, i.e., byte-aligned).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        8
    }
}
