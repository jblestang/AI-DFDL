//! 8-bit packed reverse character encoding implementation (`X-DFDL-ISO-8859-1-8-BIT-PACKED-LSB-FIRST-REVERSE`).
//!
//! Implements DFDL's value-inverted (bitwise-complemented) 8-bit packed ISO-8859-1
//! representation (`Packed8BitReverseEncoding`), where each 8-bit code unit `code` in
//! `0..=255` corresponds to Unicode scalar `255 - code` (`U+0000..=U+00FF`). Because the
//! mapping is involutive (`255 - (255 - x) == x`), both encoding and decoding apply the
//! same `255 - x` arithmetic inversion while preserving 1-bit stream alignment.
//!
//! Normative references (GFD-R-P.240):
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
//! - [DFDL 1.0 §33 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{try_push, try_push_char, try_reserve_string, try_reserve_vec, EncodingResult};
use crate::traits::Encoding;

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
    /// Returns [`EncodingError::AllocationFailed`](crate::EncodingError::AllocationFailed) on OOM.
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        let mut out = String::new();
        try_reserve_string(&mut out, bytes.len())?;
        for &b in bytes {
            // Invert each wire byte (`255 - b`, equivalent to bitwise `!b`) into Latin-1.
            try_push_char(&mut out, (255u8.saturating_sub(b)) as char)?;
        }
        Ok(out)
    }

    /// Decodes raw bytes into a `String` together with 0-based byte offsets per character.
    ///
    /// On OOM, stops cleanly keeping `offsets` aligned with decoded characters.
    fn decode_text_bytes_with_offsets(&self, bytes: &[u8]) -> (String, Vec<usize>) {
        let mut text = String::new();
        let mut offsets = Vec::new();
        let _ = try_reserve_string(&mut text, bytes.len());
        let _ = try_reserve_vec(&mut offsets, bytes.len().saturating_add(1));
        for (i, &b) in bytes.iter().enumerate() {
            if try_push(&mut offsets, i).is_err()
                || try_push_char(&mut text, (255u8.saturating_sub(b)) as char).is_err()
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

    /// Encodes a Unicode string by inverting each Latin-1 character (`255 - c`).
    ///
    /// Characters outside `U+0000..=U+00FF` are replaced with `sub_byte_replacement_code()`
    /// (`0xC0`, which decodes back to `'?'` via `255 - 0xC0 == 0x3F`).
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        let replacement = self.sub_byte_replacement_code() as u8;
        let mut out = Vec::new();
        let _ = try_reserve_vec(&mut out, text.len());
        for c in text.chars() {
            let b = if (c as u32) <= 255 {
                255u8.saturating_sub(c as u8)
            } else {
                replacement
            };
            if try_push(&mut out, b).is_err() {
                break;
            }
        }
        out
    }

    /// Bijective 8-bit encoding: every byte `0..=255` is defined.
    #[inline]
    fn has_malformed_input(&self, _bytes: &[u8]) -> bool {
        false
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

    /// Decodes an inverted 8-bit code unit (`255 - code`), returning `'\u{FFFD}'` if `code > 255`.
    ///
    /// # Arguments
    /// * `code` - 8-bit inverted code unit extracted from the bit stream.
    #[inline]
    fn decode_sub_byte_char(&self, code: u64) -> char {
        // Invert the low 8 bits to recover the ISO-8859-1 Unicode code point.
        self.decode_sub_byte_char_strict(code).unwrap_or('\u{FFFD}')
    }

    /// Strictly decodes an inverted 8-bit ISO-8859-1 code point (`0..=255`), returning `None` otherwise.
    fn decode_sub_byte_char_strict(&self, code: u64) -> Option<char> {
        if code > 255 {
            return None;
        }
        let inv = 255u8.saturating_sub(code as u8);
        Some(inv as char)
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

    /// Returns the replacement wire code unit (`0xC0`, which decodes to `'?'` via `255 - 0xC0 == 0x3F`).
    #[inline]
    fn sub_byte_replacement_code(&self) -> u64 {
        0xC0
    }
}
