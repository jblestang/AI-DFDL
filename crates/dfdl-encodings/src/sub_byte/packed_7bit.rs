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
//! - Valid code points are strictly 7-bit US-ASCII (`0x00..=0x7F`); codes `> 127` decode to `'\u{FFFD}'`.
//! - Encoding accepts `char::is_ascii()` directly and substitutes `0x3F` (`'?'`) for non-ASCII.
//! - Each character occupies 7 bits in a packed stream and aligns to 1-bit boundaries.
//!
//! Normative references (GFD-R-P.240): [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133), [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135), [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144), [DFDL 1.0 §33.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570256).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{try_push, try_push_char, try_reserve_string, try_reserve_vec, EncodingResult};
use crate::traits::Encoding;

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
    /// Returns [`EncodingError::AllocationFailed`](crate::EncodingError::AllocationFailed) on OOM.
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        let mut out = String::new();
        try_reserve_string(&mut out, bytes.len())?;
        for &b in bytes {
            try_push_char(&mut out, self.decode_sub_byte_char(u64::from(b)))?;
        }
        Ok(out)
    }

    /// Decodes unpacked 7-bit code-unit bytes into text alongside 0-based offsets.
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

    /// Encodes a Unicode string into unpacked 7-bit US-ASCII code-unit bytes.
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

    /// Returns `true` if any unpacked byte in `bytes` exceeds `127`.
    #[inline]
    fn has_malformed_input(&self, bytes: &[u8]) -> bool {
        bytes
            .iter()
            .any(|&b| self.decode_sub_byte_char_strict(u64::from(b)).is_none())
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
        text.chars()
            .find(|&c| self.strict_sub_byte_code(c).is_none())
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

    /// Decodes a 7-bit integer code point `0..=127` into ASCII, or `'\u{FFFD}'` if `> 127`.
    #[inline]
    fn decode_sub_byte_char(&self, code: u64) -> char {
        self.decode_sub_byte_char_strict(code).unwrap_or('\u{FFFD}')
    }

    /// Strictly decodes a 7-bit packed ASCII code point (`0..=127`), returning `None` otherwise.
    fn decode_sub_byte_char_strict(&self, code: u64) -> Option<char> {
        (code <= 127).then_some(code as u8 as char)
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
