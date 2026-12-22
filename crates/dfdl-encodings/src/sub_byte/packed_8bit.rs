//! 8-bit packed character encoding implementation (`X-DFDL-8-BIT-PACKED`).
//!
//! Implements the DFDL sub-byte 8-bit packed ISO-8859-1 encoding (`Packed8BitEncoding`).
//! Unlike standard byte-aligned `ISO-8859-1`, each 8-bit character code in `0..=255` may
//! begin on any 1-bit boundary (`unit_bits = 1`, `mandatory_alignment_bits = 1`), while
//! preserving a direct identity mapping to Unicode scalar code points `U+0000..=U+00FF`.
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
    /// Returns [`EncodingError::AllocationFailed`](crate::EncodingError::AllocationFailed) on OOM.
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        let mut out = String::new();
        try_reserve_string(&mut out, bytes.len())?;
        for &b in bytes {
            try_push_char(&mut out, self.decode_sub_byte_char(u64::from(b)))?;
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
                || try_push_char(&mut text, self.decode_sub_byte_char(u64::from(b))).is_err()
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

    /// Encodes a Unicode string into 8-bit packed bytes.
    ///
    /// Characters above `U+00FF` fall back to `sub_byte_replacement_code()` (`0x3F`, `'?'`),
    /// matching `Iso8859_1Encoding`.
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        let _ = try_reserve_vec(&mut out, text.len());
        for ch in text.chars() {
            let (code, _) = self
                .encode_sub_byte_char(ch)
                .unwrap_or((self.sub_byte_replacement_code(), 8));
            if try_push(&mut out, code as u8).is_err() {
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
    /// * `text` - UTF-8 string slice to check for strict representability.
    ///
    /// # Returns
    /// `Some(ch)` for the first scalar `> U+00FF`, or `None` if all characters fit in 8 bits.
    #[inline]
    fn find_unmappable_char(&self, text: &str) -> Option<char> {
        text.chars()
            .find(|&c| self.strict_sub_byte_code(c).is_none())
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
    /// Falls back to `'\u{FFFD}'` for out-of-range codes per DFDL 1.0 §11.2.1.
    ///
    /// # Arguments
    /// * `code` - 8-bit character code extracted from the bit stream.
    #[inline]
    fn decode_sub_byte_char(&self, code: u64) -> char {
        self.decode_sub_byte_char_strict(code).unwrap_or('\u{FFFD}')
    }

    /// Strictly decodes an 8-bit packed ISO-8859-1 code point (`0..=255`), returning `None` otherwise.
    #[inline]
    fn decode_sub_byte_char_strict(&self, code: u64) -> Option<char> {
        (code <= 255).then_some(code as u8 as char)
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

    /// Returns the default replacement code unit (`0x3F`, `'?'`) matching `Iso8859_1Encoding`.
    #[inline]
    fn sub_byte_replacement_code(&self) -> u64 {
        0x3F
    }
}
