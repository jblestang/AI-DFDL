//! 8-bit packed reverse character encoding implementation (`X-DFDL-ISO-8859-1-8-BIT-PACKED-LSB-FIRST-REVERSE`).
//!
//! Implements DFDL's value-inverted (bitwise-complemented) 8-bit packed ISO-8859-1
//! representation (`Packed8BitReverseEncoding`), where each 8-bit code unit `code` in
//! `0..=255` corresponds to Unicode scalar `255 - code` (`U+0000..=U+00FF`). Because the
//! mapping is involutive (`255 - (255 - x) == x`), both encoding and decoding apply the
//! same `255 - x` arithmetic inversion while preserving 1-bit stream alignment.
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

/// 8-bit packed inverted character encoding handler (`X-DFDL-ISO-8859-1-8-BIT-PACKED-LSB-FIRST-REVERSE`).
///
/// Maps between 8-bit wire code units `b` (`0..=255`) and ISO-8859-1 Unicode scalar values
/// via `255 - b`, supporting arbitrary 1-bit alignment (`unit_bits = 1`,
/// `mandatory_alignment_bits = 1`).
///
/// # Normative References
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
/// - [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Packed8BitReverseEncoding;

impl Encoding for Packed8BitReverseEncoding {
    /// Returns the canonical DFDL identifier
    /// `"X-DFDL-ISO-8859-1-8-BIT-PACKED-LSB-FIRST-REVERSE"`.
    #[inline]
    fn name(&self) -> &str {
        "X-DFDL-ISO-8859-1-8-BIT-PACKED-LSB-FIRST-REVERSE"
    }

    /// Decodes raw bytes by inverting each byte (`255 - b`) into `U+0000..=U+00FF`.
    ///
    /// # Arguments
    /// * `bytes` - Slice of packed 8-bit wire bytes.
    ///
    /// # Returns
    /// Decoded UTF-8 `String` with one ISO-8859-1 scalar per input byte.
    ///
    /// # Errors
    /// Never fails (`Ok` is always returned because `255 - b` is always a valid `u8` scalar).
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        // Reserve at least 1 byte per input unit (characters >= U+0080 expand to 2 UTF-8 bytes).
        let mut out = String::with_capacity(bytes.len());
        for &b in bytes {
            // Invert each wire byte (`255 - b`, equivalent to bitwise `!b`) into Latin-1.
            out.push((255u8.saturating_sub(b)) as char);
        }
        Ok(out)
    }

    /// Decodes raw bytes into a `String` together with 0-based byte offsets per character.
    ///
    /// Every input byte maps 1:1 to a decoded character, so `offsets` contains `0..=bytes.len()`.
    ///
    /// # Arguments
    /// * `bytes` - Slice of packed 8-bit wire bytes.
    ///
    /// # Returns
    /// `(text, offsets)` where `offsets[i] == i` and the final sentinel equals `bytes.len()`.
    fn decode_text_bytes_with_offsets(&self, bytes: &[u8]) -> (String, Vec<usize>) {
        // `decode_text_bytes` is infallible for 8-bit input, so `unwrap_or_default` never triggers.
        let text = self.decode_text_bytes(bytes).unwrap_or_default();
        let mut offsets = Vec::with_capacity(bytes.len().saturating_add(1));
        for i in 0..=bytes.len() {
            // Ignore allocation-limit errors to match the infallible trait contract.
            let _ = try_push(&mut offsets, i);
        }
        (text, offsets)
    }

    /// Encodes a Unicode string by inverting each Latin-1 character (`255 - c`).
    ///
    /// Characters outside `U+0000..=U+00FF` are replaced with `sub_byte_replacement_code()`
    /// (`0x00`).
    ///
    /// # Arguments
    /// * `text` - UTF-8 string slice to encode.
    ///
    /// # Returns
    /// Vector of inverted 8-bit wire code units, one per character in `text`.
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        let replacement = self.sub_byte_replacement_code() as u8;
        text.chars()
            .map(|c| {
                // Only scalars in `0..=255` fit in 8 bits; others use the replacement byte.
                if (c as u32) <= 255 {
                    255u8.saturating_sub(c as u8)
                } else {
                    replacement
                }
            })
            .collect()
    }

    /// Returns the first character in `text` outside the 8-bit range `0..=255`.
    ///
    /// # Arguments
    /// * `text` - UTF-8 string slice to validate.
    ///
    /// # Returns
    /// `Some(ch)` for the first unmappable scalar (`> U+00FF`), or `None` if all fit.
    #[inline]
    fn find_unmappable_char(&self, text: &str) -> Option<char> {
        text.chars().find(|c| (*c as u32) > 255)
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

    /// Decodes an inverted 8-bit integer code unit (`inv = 255 - code`) into a `char`.
    ///
    /// Truncates `code` to its low 8 bits (`code as u8`) before inverting, and falls back
    /// defensively to `'?'` if scalar conversion ever failed.
    ///
    /// # Arguments
    /// * `code` - 8-bit inverted code unit extracted from the bit stream.
    #[inline]
    fn decode_sub_byte_char(&self, code: u64) -> char {
        // Invert the low 8 bits to recover the ISO-8859-1 Unicode code point.
        let inv = 255u8.saturating_sub(code as u8);
        core::char::from_u32(inv as u32).unwrap_or('?')
    }

    /// Strictly maps a `char` in `U+0000..=U+00FF` to its inverted 8-bit code `255 - ch`.
    ///
    /// # Arguments
    /// * `ch` - Unicode scalar value to encode.
    ///
    /// # Returns
    /// `Some((255 - ch as u8) as u64)` when `(ch as u32) <= 255`, or `None` otherwise.
    #[inline]
    fn strict_sub_byte_code(&self, ch: char) -> Option<u64> {
        // Reject scalars outside the 8-bit ISO-8859-1 repertoire.
        if (ch as u32) <= 255 {
            Some((255u8.saturating_sub(ch as u8)) as u64)
        } else {
            None
        }
    }

    /// Returns the default replacement wire code unit (`0`) for unmappable characters.
    #[inline]
    fn sub_byte_replacement_code(&self) -> u64 {
        0
    }
}
