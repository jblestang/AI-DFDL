//! 1-bit binary character encoding implementation (`X-DFDL-BITS`).
//!
//! Conforms to DFDL Specification §11 for packed 1-bit binary representation.
//! In this encoding, character code unit is 1 bit wide:
//! - Code `0` maps to character `'0'`
//! - Code `1` maps to character `'1'`
//!
//! # Architecture Role
//!
//! `BitsEncoding` implements `Encoding` for sub-byte binary bit-string text where each
//! character occupies 1 bit (`char_bits() == Some(1)`) and requires only 1-bit alignment
//! (`unit_bits() == 1`, `mandatory_alignment_bits() == 1`). Bit-level packing and unpacking
//! across byte boundaries is handled by the bitstream layer, whereas `decode_text_bytes` and
//! `encode_text_string` process unpacked per-bit bytes (`0` or `1`).
//!
//! # Key Invariants
//!
//! - Strict mapping accepts only `'0'` (`0`) and `'1'` (`1`).
//! - `decode_sub_byte_char` maps `1` to `'1'` and any other integer value to `'0'`.
//! - Unmappable characters default to replacement code `0` (`'0'`) under `replace` policy.
//!
//! Normative reference: [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133), [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134), [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140), [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146), [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::traits::Encoding;
use crate::error::EncodingResult;
use crate::error::try_push;

/// 1-bit binary character encoding handler (`X-DFDL-BITS`).
///
/// Stateless zero-sized marker type implementing the DFDL sub-byte 1-bit binary encoding where
/// each code unit represents a single bit character (`'0'` or `'1'`).
///
/// # Normative References
///
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
/// - [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct BitsEncoding;

impl Encoding for BitsEncoding {
    /// Canonical DFDL encoding identifier (`"X-DFDL-BITS"`).
    ///
    /// # Returns
    ///
    /// Static string slice `"X-DFDL-BITS"` matching `dfdl:encoding`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    #[inline]
    fn name(&self) -> &str {
        "X-DFDL-BITS"
    }

    /// Decodes unpacked code-unit bytes into a string of `'0'` and `'1'` characters.
    ///
    /// Each byte in `bytes` represents one pre-extracted 1-bit code unit (`1` yields `'1'`,
    /// `0` or any other byte yields `'0'`).
    ///
    /// # Arguments
    ///
    /// - `bytes`: Slice of unpacked per-character code-unit bytes.
    ///
    /// # Returns
    ///
    /// `DFDLResult<String>` containing one binary digit character (`'0'` or `'1'`) per byte.
    ///
    /// # Errors
    ///
    /// Always returns `Ok` because every input byte maps deterministically to `'0'` or `'1'`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        // Each 1-bit code unit expands to a single-byte ASCII '0' or '1'.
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

    /// Encodes characters `'0'` and `'1'` into unpacked per-character code-point bytes.
    ///
    /// Characters outside `'0'..='1'` are replaced with `sub_byte_replacement_code()` (`0`),
    /// leaving bit-packing across byte boundaries to the bitstream writer.
    ///
    /// # Arguments
    ///
    /// - `text`: Input string slice of Unicode scalar values to encode.
    ///
    /// # Returns
    ///
    /// `Vec<u8>` with one byte per input `char`, holding `0` or `1` in its least significant bit.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        // Pre-size for 1 byte per ASCII character; grows if input contains multi-byte chars.
        let mut out = Vec::with_capacity(text.len());
        for ch in text.chars() {
            // Fallback `(replacement, 8)` is unreachable because `char_bits()` returns `Some(1)`.
            let (code, _) = self
                .encode_sub_byte_char(ch)
                .unwrap_or((self.sub_byte_replacement_code(), 8));
            out.push(code as u8);
        }
        out
    }

    /// Returns the first character in `text` that cannot be strictly encoded as a binary bit.
    ///
    /// # Arguments
    ///
    /// - `text`: Input string slice to validate against the `{'0', '1'}` alphabet.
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

    /// Number of bits per character code unit (`Some(1)` bit for binary character encoding).
    ///
    /// # Returns
    ///
    /// `Some(1)`, indicating a fixed-width 1-bit sub-byte encoding.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    #[inline]
    fn char_bits(&self) -> Option<usize> {
        Some(1)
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
    /// `1` bit, because `X-DFDL-BITS` elements can start on any bit boundary.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146)
    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        1
    }

    /// Decodes a 1-bit integer code point (`0` or `1`) into `'0'` or `'1'`.
    ///
    /// # Arguments
    ///
    /// - `code`: Unsigned integer code point; `1` yields `'1'`, and `0` (or any other value) yields `'0'`.
    ///
    /// # Returns
    ///
    /// `'1'` if `code == 1`, otherwise `'0'`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    #[inline]
    fn decode_sub_byte_char(&self, code: u64) -> char {
        // Only exact value 1 maps to '1'; 0 and any out-of-range code collapse to '0'.
        if code == 1 {
            '1'
        } else {
            '0'
        }
    }

    /// Strictly maps `'0'` and `'1'` to their binary codes `0` and `1`.
    ///
    /// # Arguments
    ///
    /// - `ch`: Unicode character to convert into a 1-bit binary code point.
    ///
    /// # Returns
    ///
    /// `Some(0)` for `'0'`, `Some(1)` for `'1'`, or `None` for any other character.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    #[inline]
    fn strict_sub_byte_code(&self, ch: char) -> Option<u64> {
        ch.to_digit(2).map(u64::from)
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
