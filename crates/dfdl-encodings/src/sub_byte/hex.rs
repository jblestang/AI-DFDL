//! 4-bit hexadecimal character encoding implementation (`X-DFDL-HEX`).
//!
//! # Architecture & Role
//! Implements the `Encoding` trait for packed 4-bit hexadecimal text representations
//! within `crate::sub_byte`.
//!
//! # Key Invariants
//! - Each character occupies `4` bits (`char_bits() == Some(4)`) with `1`-bit unit
//!   and alignment granularity so packed streams need not align on byte boundaries.
//! - Code values `0..=15` decode to uppercase hexadecimal digits `'0'..='9'` and
//!   `'A'..='F'`; codes `>= 16` fall back to `'?'` during lossy decoding.
//! - Encoding accepts `'0'..='9'`, `'a'..='f'`, and `'A'..='F'` case-insensitively,
//!   substituting code `0` (`'0'`) under replacement error policy.
//! - Byte-slice helpers (`decode_text_bytes`, `encode_text_string`) operate on one
//!   unpacked code point per `u8`; packed bit-stream framing is handled externally.
//!
//! # Normative References
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
//! - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
//! - [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::traits::Encoding;
use crate::error::EncodingResult;
use crate::error::try_push;

/// 4-bit hexadecimal character encoding handler (`X-DFDL-HEX`).
///
/// Stateless marker struct implementing `Encoding` for packed 4-bit nibble-per-character
/// hexadecimal representations.
///
/// # Normative References
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct HexEncoding;

/// Implements DFDL `Encoding` semantics for 4-bit packed hexadecimal text.
impl Encoding for HexEncoding {
    /// Returns the canonical DFDL encoding identifier (`"X-DFDL-HEX"`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
    #[inline]
    fn name(&self) -> &str {
        "X-DFDL-HEX"
    }

    /// Decodes unpacked 4-bit nibble bytes into uppercase hexadecimal ASCII characters.
    ///
    /// Each byte in `bytes` is zero-extended to `u64` and converted via
    /// `decode_sub_byte_char`, yielding `'?'` for values `>= 16`.
    ///
    /// # Arguments
    /// - `bytes`: Slice of unpacked code bytes (one nibble value per byte).
    ///
    /// # Returns
    /// `Ok(String)` with one character (`'0'..='9'`, `'A'..='F'`, or `'?'`) per byte.
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        // Preallocate one ASCII byte per input code point.
        let mut out = String::with_capacity(bytes.len());
        for &b in bytes {
            out.push(self.decode_sub_byte_char(b as u64));
        }
        Ok(out)
    }

    /// Decodes unpacked code bytes into text along with 1:1 byte offset mappings.
    ///
    /// # Arguments
    /// - `bytes`: Slice of unpacked code bytes (one nibble value per byte).
    ///
    /// # Returns
    /// A `(text, offsets)` tuple where `offsets` has length `bytes.len() + 1` and
    /// maps character index `i` to byte offset `i`, ending with `bytes.len()`.
    fn decode_text_bytes_with_offsets(&self, bytes: &[u8]) -> (String, Vec<usize>) {
        // Unpacked hex decoding never fails; fall back defensively to an empty string.
        let text = self.decode_text_bytes(bytes).unwrap_or_default();
        let mut offsets = Vec::with_capacity(bytes.len().saturating_add(1));
        // Record 1:1 offsets using `try_push` to respect allocation error handling.
        for i in 0..=bytes.len() {
            let _ = try_push(&mut offsets, i);
        }
        (text, offsets)
    }

    /// Encodes hexadecimal characters into unpacked 1-byte-per-nibble values.
    ///
    /// Any character outside `'0'..='9'`, `'a'..='f'`, `'A'..='F'` is replaced by
    /// `sub_byte_replacement_code()` (`0`).
    ///
    /// # Arguments
    /// - `text`: Input UTF-8 string slice to encode character by character.
    ///
    /// # Returns
    /// A `Vec<u8>` containing one 4-bit value (`0..=15`) per scalar in `text`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(text.len());
        for ch in text.chars() {
            // Substitute `0` when `encode_sub_byte_char` yields `None`.
            let (code, _) = self
                .encode_sub_byte_char(ch)
                .unwrap_or((self.sub_byte_replacement_code(), 8));
            out.push(code as u8);
        }
        out
    }

    /// Returns the first character in `text` that is not a valid base-16 digit.
    ///
    /// # Arguments
    /// - `text`: Input UTF-8 string slice to validate under strict hex encoding.
    ///
    /// # Returns
    /// `Some(char)` for the first unmappable scalar, or `None` if all characters
    /// are valid hexadecimal digits.
    #[inline]
    fn find_unmappable_char(&self, text: &str) -> Option<char> {
        text.chars().find(|&c| self.strict_sub_byte_code(c).is_none())
    }

    /// Returns the bit width per hexadecimal character (`Some(4)` bits).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    #[inline]
    fn char_bits(&self) -> Option<usize> {
        Some(4)
    }

    /// Returns the bit-level unit granularity (`1` bit for sub-byte packed streams).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    #[inline]
    fn unit_bits(&self) -> usize {
        1
    }

    /// Returns the mandatory alignment (`1` bit; packed nibbles require no byte alignment).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        1
    }

    /// Decodes a 4-bit integer code (`0..=15`) into an uppercase hex character (`'0'..='F'`).
    ///
    /// Note that `code as u32` truncates high bits above 32 bits; any value whose
    /// low 32 bits exceed `15` causes `char::from_digit(..., 16)` to return `None`
    /// and falls back to `'?'`.
    ///
    /// # Arguments
    /// - `code`: Unsigned integer nibble value (`0..=15` for valid 4-bit codes).
    ///
    /// # Returns
    /// Uppercase `'0'..='9'` or `'A'..='F'` for `0..=15`, or `'?'` otherwise.
    #[inline]
    fn decode_sub_byte_char(&self, code: u64) -> char {
        core::char::from_digit(code as u32, 16)
            .map(|c| c.to_ascii_uppercase())
            .unwrap_or('?')
    }

    /// Strictly maps `'0'..='9'`, `'a'..='f'`, and `'A'..='F'` to `0..=15`.
    ///
    /// # Arguments
    /// - `ch`: Unicode scalar value to convert as a base-16 digit.
    ///
    /// # Returns
    /// `Some(0..=15)` for valid hexadecimal digits, or `None` for any other scalar.
    #[inline]
    fn strict_sub_byte_code(&self, ch: char) -> Option<u64> {
        ch.to_digit(16).map(u64::from)
    }

    /// Returns the replacement code point (`0`, representing `'0'`) for invalid characters.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    #[inline]
    fn sub_byte_replacement_code(&self) -> u64 {
        0
    }
}
