//! 6-bit packed US-ASCII character encoding implementation (`X-DFDL-US-ASCII-6-BIT-PACKED`).
//!
//! Conforms to DFDL Specification §11 for packed 6-bit ASCII representations.
//! Mapped range is ASCII `0x20..=0x5F` (space, punctuation, digits, uppercase letters).
//! Characters with code `< 32` are normalized with `+ 0x40`.
//!
//! # Architecture Role
//! Implements [`crate::traits::Encoding`] for `Packed6BitEncoding`, supplying
//! 6-bit character width and 1-bit alignment metadata for bit-packed parsers/unparsers
//! as well as unpacked per-byte helpers.
//!
//! # Key Invariants
//! - Encodes strictly ASCII `0x20..=0x5F` (`' '` through `'_'`) by taking the low 6 bits (`ch & 0x3F`).
//! - Decodes 6-bit codes `0x00..=0x1F` to `0x40..=0x5F` (`'@'..'_'`) and `0x20..=0x3F` to `' '..='?'`.
//! - Unmappable characters (such as lowercase `'a'..='z'` or non-ASCII) map to `0x1F` (`'_'`).
//!
//! Normative reference: [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133), [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139), [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140), [DFDL 1.0 Appendix D.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570264).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::traits::Encoding;
use crate::error::EncodingResult;
use crate::error::try_push;

/// 6-bit packed US-ASCII character encoding handler (`X-DFDL-US-ASCII-6-BIT-PACKED`).
///
/// Zero-sized unit struct implementing [`crate::traits::Encoding`] for
/// DFDL's 6-bit truncated ASCII encoding covering `0x20..=0x5F` (`char_bits = 6`,
/// 1-bit aligned).
///
/// # Normative References
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
/// - [DFDL 1.0 Appendix D.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570264)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Packed6BitEncoding;

impl Encoding for Packed6BitEncoding {
    /// Returns the canonical DFDL encoding identifier `"X-DFDL-US-ASCII-6-BIT-PACKED"`.
    ///
    /// # Returns
    /// Static string slice naming this encoding for `dfdl:encoding`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    #[inline]
    fn name(&self) -> &str {
        "X-DFDL-US-ASCII-6-BIT-PACKED"
    }

    /// Decodes unpacked 6-bit code-unit bytes into US-ASCII characters in `0x20..=0x5F`.
    ///
    /// Each byte in `bytes` carries one 6-bit code point (masked via `0x3F`) and is
    /// mapped to its corresponding ASCII character via `decode_sub_byte_char`.
    ///
    /// # Arguments
    /// - `bytes`: Slice of unpacked 6-bit code units (one code unit per byte).
    ///
    /// # Returns
    /// Decoded `String` of length `bytes.len()` containing characters in `0x20..=0x5F`.
    ///
    /// # Errors
    /// Never returns `Err` because every masked 6-bit value maps into `0x20..=0x5F`.
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        // Every 6-bit code decodes to a single 1-byte ASCII character in `0x20..=0x5F`.
        let mut out = String::with_capacity(bytes.len());
        for &b in bytes {
            out.push(self.decode_sub_byte_char(b as u64));
        }
        Ok(out)
    }

    /// Decodes unpacked 6-bit code-unit bytes into text with byte-index offsets.
    ///
    /// Builds `offsets` of length `bytes.len() + 1` where `offsets[i] == i` for each
    /// 0-based character index `i`, ending with `bytes.len()`.
    ///
    /// # Arguments
    /// - `bytes`: Slice of unpacked 6-bit code units (one code unit per byte).
    ///
    /// # Returns
    /// Tuple `(text, offsets)` pairing decoded ASCII text with input byte boundaries.
    fn decode_text_bytes_with_offsets(&self, bytes: &[u8]) -> (String, Vec<usize>) {
        // `decode_text_bytes` is infallible here; fallback yields an empty string.
        let text = self.decode_text_bytes(bytes).unwrap_or_default();
        // Reserve `len + 1` slots for start offsets of all characters plus end sentinel.
        let mut offsets = Vec::with_capacity(bytes.len().saturating_add(1));
        for i in 0..=bytes.len() {
            // Bounded push respects allocation limits without panicking on OOM.
            let _ = try_push(&mut offsets, i);
        }
        (text, offsets)
    }

    /// Encodes a Unicode string into unpacked 6-bit code-unit bytes.
    ///
    /// Characters outside ASCII `0x20..=0x5F` are replaced with
    /// `sub_byte_replacement_code()` (`0x1F`, decoding to `'_'`).
    ///
    /// # Arguments
    /// - `text`: Input string slice to encode character by character.
    ///
    /// # Returns
    /// `Vec<u8>` where each byte holds a 6-bit code point in `0x00..=0x3F`.
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(text.len());
        for ch in text.chars() {
            // `encode_sub_byte_char` always returns `Some` since `char_bits()` is `Some(6)`.
            let (code, _) = self
                .encode_sub_byte_char(ch)
                .unwrap_or((self.sub_byte_replacement_code(), 8));
            out.push(code as u8);
        }
        out
    }

    /// Returns the first character in `text` outside the encodable range `0x20..=0x5F`.
    ///
    /// Lowercase ASCII letters, control characters, DEL, and non-ASCII characters all
    /// fail `strict_sub_byte_code` and are reported here.
    ///
    /// # Arguments
    /// - `text`: Input string slice to validate.
    ///
    /// # Returns
    /// `Some(ch)` for the first unmappable character, or `None` if all characters map cleanly.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570136)
    #[inline]
    fn find_unmappable_char(&self, text: &str) -> Option<char> {
        text.chars().find(|&c| self.strict_sub_byte_code(c).is_none())
    }

    /// Returns the fixed bit width of each 6-bit packed ASCII character (`Some(6)`).
    ///
    /// # Returns
    /// `Some(6)` bits per character code unit.
    ///
    /// # Normative References
    /// - [DFDL 1.0 Appendix D.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570264)
    #[inline]
    fn char_bits(&self) -> Option<usize> {
        Some(6)
    }

    /// Returns the unit width in bits (`1` bit) for sub-byte length calculations.
    ///
    /// # Returns
    /// `1` bit.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    #[inline]
    fn unit_bits(&self) -> usize {
        1
    }

    /// Returns the mandatory bit alignment (`1` bit) for packed 6-bit ASCII streams.
    ///
    /// # Returns
    /// `1` bit, permitting characters to start at any bit offset.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        1
    }

    /// Decodes a 6-bit code point `0..=63` into an ASCII character in `0x20..=0x5F`.
    ///
    /// Masks `code` with `0x3F`; codes `< 32` (`0x00..=0x1F`) shift up by `+ 0x40`
    /// into `'@'..='_'` (`0x40..=0x5F`), while `0x20..=0x3F` map directly to `' '..='?'`.
    ///
    /// # Arguments
    /// - `code`: Integer code point; only the low 6 bits (`code & 0x3F`) are used.
    ///
    /// # Returns
    /// ASCII character in `0x20..=0x5F`.
    #[inline]
    fn decode_sub_byte_char(&self, code: u64) -> char {
        // Mask to 6 bits, then fold `0x00..=0x1F` into `0x40..=0x5F` (`'@'..='_'`).
        let c = code as u8 & 0x3F;
        (if c < 32 { c.saturating_add(0x40) } else { c }) as char
    }

    /// Strictly maps an ASCII character in `0x20..=0x5F` to its 6-bit code `(ch & 0x3F)`.
    ///
    /// # Arguments
    /// - `ch`: Character to map.
    ///
    /// # Returns
    /// `Some(0..=63)` when `ch` is within `'\u{20}'..='\u{5F}'`, or `None` otherwise.
    #[inline]
    fn strict_sub_byte_code(&self, ch: char) -> Option<u64> {
        ('\u{20}'..='\u{5F}').contains(&ch).then_some((ch as u64) & 0x3F)
    }

    /// Returns the replacement code (`0x1F`, decoding to `'_'`) for invalid characters.
    ///
    /// # Returns
    /// `0x1F_u64` (`31`), used when unparsing unmappable characters under replacement policy.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570136)
    #[inline]
    fn sub_byte_replacement_code(&self) -> u64 {
        0x1F
    }
}
