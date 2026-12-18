//! 8-bit packed character encoding implementation (`X-DFDL-8-BIT-PACKED`).
//!
//! Implements the DFDL sub-byte 8-bit packed ISO-8859-1 encoding (`Packed8BitEncoding`).
//! Unlike standard byte-aligned `ISO-8859-1`, each 8-bit character code in `0..=255` may
//! begin on any 1-bit boundary (`unit_bits = 1`, `mandatory_alignment_bits = 1`), while
//! preserving a direct identity mapping to Unicode scalar code points `U+0000..=U+00FF`.
//!
//! Normative references:
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
//! - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
//! - [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::traits::Encoding;
use crate::error::EncodingResult;
use crate::error::try_push;

/// 8-bit packed character encoding handler (`X-DFDL-8-BIT-PACKED`).
///
/// Maps each 8-bit code unit in `0..=255` directly to its corresponding ISO-8859-1 Unicode
/// scalar value (`U+0000..=U+00FF`) while permitting arbitrary 1-bit stream alignment.
///
/// # Normative References
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
/// - [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Packed8BitEncoding;

impl Encoding for Packed8BitEncoding {
    /// Returns the canonical DFDL encoding identifier `"X-DFDL-8-BIT-PACKED"`.
    #[inline]
    fn name(&self) -> &str {
        "X-DFDL-8-BIT-PACKED"
    }

    /// Decodes byte-aligned slices of 8-bit packed codes into a UTF-8 `String`.
    ///
    /// Every byte `0..=255` maps bijectively to `U+0000..=U+00FF`, so no byte value is
    /// malformed.
    ///
    /// # Arguments
    /// * `bytes` - Slice of 8-bit packed code units (already extracted to byte boundaries).
    ///
    /// # Returns
    /// Decoded `String` containing one Unicode scalar per input byte.
    ///
    /// # Errors
    /// Never fails under current implementation (`Ok` is always returned).
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        // Reserve at least 1 UTF-8 byte per input byte (Latin-1 >= 0x80 expands to 2 bytes).
        let mut out = String::with_capacity(bytes.len());
        for &b in bytes {
            // Identity-promote each byte to `u64` and decode as `U+0000..=U+00FF`.
            out.push(self.decode_sub_byte_char(b as u64));
        }
        Ok(out)
    }

    /// Decodes raw bytes into a `String` together with 0-based byte offsets per character.
    ///
    /// Because every input byte produces exactly one character, character `i` starts at byte
    /// offset `i`, and the trailing sentinel equals `bytes.len()`.
    ///
    /// # Arguments
    /// * `bytes` - Slice of 8-bit packed code units.
    ///
    /// # Returns
    /// `(text, offsets)` with `offsets.len() == bytes.len() + 1` (bounded by allocation limits).
    fn decode_text_bytes_with_offsets(&self, bytes: &[u8]) -> (String, Vec<usize>) {
        // `decode_text_bytes` is infallible for this encoding, so `unwrap_or_default` is safe.
        let text = self.decode_text_bytes(bytes).unwrap_or_default();
        let mut offsets = Vec::with_capacity(bytes.len().saturating_add(1));
        for i in 0..=bytes.len() {
            // Ignore allocation-limit errors here to satisfy the infallible signature.
            let _ = try_push(&mut offsets, i);
        }
        (text, offsets)
    }

    /// Encodes a Unicode string into 8-bit packed bytes.
    ///
    /// Characters in `U+0000..=U+00FF` encode to their low byte value; characters above
    /// `U+00FF` fall back to `sub_byte_replacement_code()` (`0x00`).
    ///
    /// # Arguments
    /// * `text` - UTF-8 string slice to encode.
    ///
    /// # Returns
    /// Vector containing one packed 8-bit code unit per character in `text`.
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(text.len());
        for ch in text.chars() {
            // Map valid Latin-1 scalars or substitute `0` under replacement policy.
            let (code, _) = self
                .encode_sub_byte_char(ch)
                .unwrap_or((self.sub_byte_replacement_code(), 8));
            // `code` is guaranteed to lie in `0..=255`.
            out.push(code as u8);
        }
        out
    }

    /// Returns the first character in `text` outside the 8-bit range `0..=255`.
    ///
    /// # Arguments
    /// * `text` - UTF-8 string slice to check for strict representability.
    ///
    /// # Returns
    /// `Some(ch)` for the first scalar `> U+00FF`, or `None` if all characters fit in 8 bits.
    #[inline]
    fn find_unmappable_char(&self, text: &str) -> Option<char> {
        text.chars().find(|&c| self.strict_sub_byte_code(c).is_none())
    }

    /// Returns `Some(8)`, the bit width of each packed character code unit.
    #[inline]
    fn char_bits(&self) -> Option<usize> {
        Some(8)
    }

    /// Returns `1` bit as the stream unit width for sub-byte packed traversal.
    #[inline]
    fn unit_bits(&self) -> usize {
        1
    }

    /// Returns `1` bit as the mandatory text alignment (no byte-boundary padding required).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        1
    }

    /// Decodes an 8-bit integer code point (`0..=255`) into a Unicode `char`.
    ///
    /// Falls back to `'?'` if `code` exceeds valid Unicode scalar bounds when cast to `u32`.
    ///
    /// # Arguments
    /// * `code` - 8-bit character code extracted from the bit stream.
    #[inline]
    fn decode_sub_byte_char(&self, code: u64) -> char {
        core::char::from_u32(code as u32).unwrap_or('?')
    }

    /// Strictly maps a `char` in `U+0000..=U+00FF` to its 8-bit code unit.
    ///
    /// # Arguments
    /// * `ch` - Unicode scalar value to map.
    ///
    /// # Returns
    /// `Some(ch as u64)` when `(ch as u32) <= 255`, or `None` for non-Latin-1 characters.
    #[inline]
    fn strict_sub_byte_code(&self, ch: char) -> Option<u64> {
        ((ch as u32) <= 255).then_some(ch as u64)
    }

    /// Returns the default replacement code unit (`0`, `NUL`) for unmappable characters.
    #[inline]
    fn sub_byte_replacement_code(&self) -> u64 {
        0
    }
}
