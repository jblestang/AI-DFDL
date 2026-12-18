//! 7-bit packed US-ASCII character encoding implementation (`X-DFDL-US-ASCII-7-BIT-PACKED`).
//!
//! Conforms to DFDL Specification §11 for packed 7-bit ASCII representations (codes `0..=127`).
//! Characters strictly conform to standard 7-bit ASCII character codes.
//!
//! # Architecture Role
//! Implements [`crate::traits::Encoding`] for `Packed7BitEncoding`, providing
//! 7-bit width and 1-bit alignment metadata for bitstream codecs alongside unpacked
//! per-byte encode/decode helpers.
//!
//! # Key Invariants
//! - Valid code points are strictly 7-bit US-ASCII (`0x00..=0x7F`); codes `> 127` decode to `'?'`.
//! - Encoding accepts `char::is_ascii()` directly and substitutes `0x3F` (`'?'`) for non-ASCII.
//! - Each character occupies 7 bits in a packed stream and aligns to 1-bit boundaries.
//!
//! Normative reference: [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133), [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139), [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140), [DFDL 1.0 Appendix D.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570256).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::traits::Encoding;
use crate::error::EncodingResult;
use crate::error::try_push;

/// 7-bit packed US-ASCII character encoding handler (`X-DFDL-US-ASCII-7-BIT-PACKED`).
///
/// Zero-sized unit struct implementing [`crate::traits::Encoding`] for
/// DFDL's 7-bit packed US-ASCII representation (`char_bits = 7`, 1-bit aligned).
///
/// # Normative References
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
/// - [DFDL 1.0 Appendix D.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570256)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Packed7BitEncoding;

impl Encoding for Packed7BitEncoding {
    /// Returns the canonical DFDL encoding identifier `"X-DFDL-US-ASCII-7-BIT-PACKED"`.
    ///
    /// # Returns
    /// Static string slice naming this encoding for `dfdl:encoding`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    #[inline]
    fn name(&self) -> &str {
        "X-DFDL-US-ASCII-7-BIT-PACKED"
    }

    /// Decodes unpacked 7-bit code-unit bytes into US-ASCII characters.
    ///
    /// Each byte in `bytes` is passed to `decode_sub_byte_char`: values in `0..=127`
    /// map directly to their ASCII characters, while values `>= 128` become `'?'`.
    ///
    /// # Arguments
    /// - `bytes`: Slice of unpacked 7-bit code units (one code unit per byte).
    ///
    /// # Returns
    /// Decoded `String` with one ASCII character per input byte.
    ///
    /// # Errors
    /// Never returns `Err`; out-of-range high-bit bytes (`>= 128`) produce `'?'`.
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        // Every input byte produces one 1-byte ASCII scalar value (`0x00..=0x7F` or `'?'`).
        let mut out = String::with_capacity(bytes.len());
        for &b in bytes {
            out.push(self.decode_sub_byte_char(b as u64));
        }
        Ok(out)
    }

    /// Decodes unpacked 7-bit code-unit bytes into text alongside 0-based offsets.
    ///
    /// Builds `offsets` of length `bytes.len() + 1` where `offsets[i] == i` for each
    /// 0-based character position `i`, ending with `bytes.len()`.
    ///
    /// # Arguments
    /// - `bytes`: Slice of unpacked 7-bit code units (one code unit per byte).
    ///
    /// # Returns
    /// Tuple `(text, offsets)` pairing decoded ASCII text with input byte indices.
    fn decode_text_bytes_with_offsets(&self, bytes: &[u8]) -> (String, Vec<usize>) {
        // Decoding never fails here; `unwrap_or_default()` satisfies the trait signature.
        let text = self.decode_text_bytes(bytes).unwrap_or_default();
        // Reserve `len + 1` slots for every character start offset plus the end sentinel.
        let mut offsets = Vec::with_capacity(bytes.len().saturating_add(1));
        for i in 0..=bytes.len() {
            // Fallible push guards against OOM panics on oversized buffers.
            let _ = try_push(&mut offsets, i);
        }
        (text, offsets)
    }

    /// Encodes a Unicode string into unpacked 7-bit US-ASCII code-unit bytes.
    ///
    /// Non-ASCII characters are replaced with `sub_byte_replacement_code()` (`0x3F`,
    /// `'?'`), yielding one output byte per Unicode scalar value.
    ///
    /// # Arguments
    /// - `text`: Input string slice to encode character by character.
    ///
    /// # Returns
    /// `Vec<u8>` where each byte holds a 7-bit ASCII code point in `0x00..=0x7F`.
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(text.len());
        for ch in text.chars() {
            // `encode_sub_byte_char` always returns `Some` because `char_bits()` is `Some(7)`.
            let (code, _) = self
                .encode_sub_byte_char(ch)
                .unwrap_or((self.sub_byte_replacement_code(), 8));
            out.push(code as u8);
        }
        out
    }

    /// Returns the first non-ASCII character in `text` that cannot be encoded in 7 bits.
    ///
    /// # Arguments
    /// - `text`: Input string slice to inspect.
    ///
    /// # Returns
    /// `Some(ch)` for the first character with scalar value `> 0x7F`, or `None` if all
    /// characters are valid 7-bit ASCII.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570136)
    #[inline]
    fn find_unmappable_char(&self, text: &str) -> Option<char> {
        text.chars().find(|&c| self.strict_sub_byte_code(c).is_none())
    }

    /// Returns the fixed bit width of each 7-bit packed ASCII character (`Some(7)`).
    ///
    /// # Returns
    /// `Some(7)` bits per code unit.
    ///
    /// # Normative References
    /// - [DFDL 1.0 Appendix D.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570256)
    #[inline]
    fn char_bits(&self) -> Option<usize> {
        Some(7)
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

    /// Returns the mandatory bit alignment (`1` bit) for packed 7-bit ASCII streams.
    ///
    /// # Returns
    /// `1` bit, permitting characters to begin at any bit offset.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        1
    }

    /// Decodes a 7-bit integer code point `0..=127` into its US-ASCII character.
    ///
    /// # Arguments
    /// - `code`: Unsigned integer code point.
    ///
    /// # Returns
    /// The corresponding ASCII character when `code <= 127`, or `'?'` for out-of-range
    /// values (`code > 127`).
    #[inline]
    fn decode_sub_byte_char(&self, code: u64) -> char {
        // Guard against 8-bit+ values (`> 0x7F`) rather than silently truncating or mapping to Latin-1.
        if code <= 127 {
            code as u8 as char
        } else {
            '?'
        }
    }

    /// Strictly maps a 7-bit US-ASCII character (`0x00..=0x7F`) to its integer code point.
    ///
    /// # Arguments
    /// - `ch`: Character to map.
    ///
    /// # Returns
    /// `Some(0..=127)` when `ch.is_ascii()` holds, or `None` for non-ASCII characters.
    #[inline]
    fn strict_sub_byte_code(&self, ch: char) -> Option<u64> {
        ch.is_ascii().then_some(ch as u64)
    }

    /// Returns the replacement code (`0x3F`, ASCII `'?'`) used when encoding non-ASCII characters.
    ///
    /// # Returns
    /// `0x3F_u64` (`63`) under the DFDL replacement error policy.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570136)
    #[inline]
    fn sub_byte_replacement_code(&self) -> u64 {
        0x3F
    }
}
