//! 2-bit base-4 character encoding implementation (`X-DFDL-BASE4`).
//!
//! Conforms to DFDL Specification §11 for packed 2-bit quaternary representations.
//! Characters `'0'..'3'` map directly to numeric values `0..3`.
//!
//! # Architecture Role
//!
//! `Base4Encoding` implements `Encoding` for sub-byte quaternary text streams where each
//! character occupies 2 bits (`char_bits() == Some(2)`) and requires only 1-bit alignment
//! (`unit_bits() == 1`, `mandatory_alignment_bits() == 1`). Bit-level packing and unpacking
//! across byte boundaries is handled by the bitstream layer, whereas `decode_text_bytes` and
//! `encode_text_string` operate on unpacked per-character code-unit bytes.
//!
//! # Key Invariants
//!
//! - Only ASCII digits `'0'` through `'3'` have strict code-point mappings (`0..=3`).
//! - `decode_sub_byte_char` masks input codes with `0x03`, wrapping values `>= 4` modulo 4.
//! - Unmappable characters fall back to replacement code `0` (`'0'`) under `replace` policy.
//!
//! Normative reference: [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133), [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134), [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140), [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146), [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::traits::Encoding;
use crate::error::EncodingResult;
use crate::error::try_push;

/// 2-bit base-4 character encoding handler (`X-DFDL-BASE4`).
///
/// Stateless zero-sized marker type implementing the DFDL sub-byte 2-bit quaternary encoding
/// where each code unit represents a single base-4 digit (`'0'`..=`'3'`).
///
/// # Normative References
///
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
/// - [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Base4Encoding;

impl Encoding for Base4Encoding {
    /// Canonical DFDL encoding identifier (`"X-DFDL-BASE4"`).
    ///
    /// # Returns
    ///
    /// Static string slice `"X-DFDL-BASE4"` matching `dfdl:encoding`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    #[inline]
    fn name(&self) -> &str {
        "X-DFDL-BASE4"
    }

    /// Decodes unpacked code-unit bytes into base-4 characters `'0'..'3'`.
    ///
    /// Each byte in `bytes` is interpreted as one pre-extracted 2-bit code unit (masked with
    /// `0x03` by `decode_sub_byte_char`). Packed bitstream extraction happens upstream.
    ///
    /// # Arguments
    ///
    /// - `bytes`: Slice of unpacked per-character code-unit bytes.
    ///
    /// # Returns
    ///
    /// `DFDLResult<String>` containing one ASCII digit `'0'`..=`'3'` per input byte.
    ///
    /// # Errors
    ///
    /// Always returns `Ok` because every 2-bit masked value maps to a valid base-4 digit.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        // Each 2-bit code unit produces one 1-byte ASCII digit ('0'..'3').
        let mut out = String::with_capacity(bytes.len());
        for &b in bytes {
            out.push(self.decode_sub_byte_char(b as u64));
        }
        Ok(out)
    }

    /// Decodes unpacked code-unit bytes into text alongside 0-based byte offset mappings.
    ///
    /// # Arguments
    ///
    /// - `bytes`: Slice of unpacked per-character code-unit bytes.
    ///
    /// # Returns
    ///
    /// Tuple `(text, offsets)` where `offsets` has length `bytes.len() + 1`, `offsets[i]` is the
    /// 0-based byte index in `bytes` for character `i`, and `offsets[bytes.len()] == bytes.len()`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    fn decode_text_bytes_with_offsets(&self, bytes: &[u8]) -> (String, Vec<usize>) {
        // `decode_text_bytes` is infallible here, so `unwrap_or_default` is purely defensive.
        let text = self.decode_text_bytes(bytes).unwrap_or_default();
        // Record 1:1 byte-to-character offsets including the trailing end offset.
        let mut offsets = Vec::with_capacity(bytes.len().saturating_add(1));
        for i in 0..=bytes.len() {
            // Ignore allocation failure since the trait signature is infallible.
            let _ = try_push(&mut offsets, i);
        }
        (text, offsets)
    }

    /// Encodes base-4 characters into unpacked per-character code-point bytes.
    ///
    /// Characters outside `'0'..='3'` are replaced with `sub_byte_replacement_code()` (`0`),
    /// leaving bit-packing across byte boundaries to the bitstream writer.
    ///
    /// # Arguments
    ///
    /// - `text`: Input string slice of Unicode scalar values to encode.
    ///
    /// # Returns
    ///
    /// `Vec<u8>` with one byte per input `char`, holding the 2-bit code (`0..=3`) in its low bits.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        // Upper bound when all characters are single-byte ASCII; grows only if multi-byte chars appear.
        let mut out = Vec::with_capacity(text.len());
        for ch in text.chars() {
            // Fallback `(replacement, 8)` is unreachable because `char_bits()` returns `Some(2)`.
            let (code, _) = self
                .encode_sub_byte_char(ch)
                .unwrap_or((self.sub_byte_replacement_code(), 8));
            out.push(code as u8);
        }
        out
    }

    /// Returns the first character in `text` that cannot be strictly encoded in base-4.
    ///
    /// # Arguments
    ///
    /// - `text`: Input string slice to validate against the `'0'..='3'` alphabet.
    ///
    /// # Returns
    ///
    /// `Option<char>` containing the first unmappable character, or `None` if all characters map.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
    #[inline]
    fn find_unmappable_char(&self, text: &str) -> Option<char> {
        text.chars().find(|&c| self.strict_sub_byte_code(c).is_none())
    }

    /// Number of bits per character code unit (`Some(2)` bits for base-4).
    ///
    /// # Returns
    ///
    /// `Some(2)`, indicating a fixed-width 2-bit sub-byte encoding.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    #[inline]
    fn char_bits(&self) -> Option<usize> {
        Some(2)
    }

    /// Alignment unit width in bits (`1` bit for sub-byte packed streams).
    ///
    /// # Returns
    ///
    /// `1` bit, enabling sub-byte bit-stream positioning without byte padding.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146)
    #[inline]
    fn unit_bits(&self) -> usize {
        1
    }

    /// Mandatory text alignment in bits (`1` bit for packed representations).
    ///
    /// # Returns
    ///
    /// `1` bit, because `X-DFDL-BASE4` elements can begin on any bit boundary.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146)
    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        1
    }

    /// Decodes a 2-bit integer code (`0..=3`) into ASCII character `'0'..'3'`.
    ///
    /// # Arguments
    ///
    /// - `code`: Unsigned integer code point; only the lowest 2 bits (`code & 0x03`) are used.
    ///
    /// # Returns
    ///
    /// Decoded ASCII digit `'0'`, `'1'`, `'2'`, or `'3'`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    #[inline]
    fn decode_sub_byte_char(&self, code: u64) -> char {
        // Mask to 2 bits (`0..=3`) before offsetting from ASCII '0' (`0x30`).
        (b'0'.saturating_add(code as u8 & 0x03)) as char
    }

    /// Strictly maps `'0'..='3'` to numeric codes `0..=3`.
    ///
    /// # Arguments
    ///
    /// - `ch`: Unicode character to convert into a 2-bit base-4 code point.
    ///
    /// # Returns
    ///
    /// `Some(0..=3)` for valid base-4 digits, or `None` for any other character.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    #[inline]
    fn strict_sub_byte_code(&self, ch: char) -> Option<u64> {
        ch.to_digit(4).map(u64::from)
    }

    /// Default replacement code point (`0`, representing `'0'`) for unmappable characters.
    ///
    /// # Returns
    ///
    /// `0`, applied when `dfdl:encodingErrorPolicy` is `"replace"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
    #[inline]
    fn sub_byte_replacement_code(&self) -> u64 {
        0
    }
}
