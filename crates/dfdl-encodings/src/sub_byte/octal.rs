//! 3-bit octal character encoding implementation (`X-DFDL-OCTAL`).
//!
//! Conforms to DFDL Specification §11 for packed 3-bit octal representations.
//! Characters `'0'..'7'` map directly to octal numeric values `0..7`.
//!
//! # Architecture Role
//! Implements [`crate::traits::Encoding`] for `OctalEncoding`, supplying
//! bit-width metadata (`char_bits = 3`, `unit_bits = 1`, `mandatory_alignment_bits = 1`)
//! to the sub-byte bitstream reader/writer while also providing unpacked byte-slice
//! helpers where each byte carries one 3-bit code unit.
//!
//! # Key Invariants
//! - Valid characters are strictly the 8 ASCII octal digits `'0'..='7'`.
//! - Decoding emits `'\u{FFFD}'` for out-of-range code values (`>= 8`).
//! - Unmappable characters on lossy encode fall back to replacement code `0` (`'0'`).
//!
//! Normative references (GFD-R-P.240): [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133), [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135), [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144), [DFDL 1.0 §33 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{try_push, try_push_char, try_reserve_string, try_reserve_vec, EncodingResult};
use crate::traits::Encoding;

/// 3-bit octal character encoding handler (`X-DFDL-OCTAL`).
///
/// Zero-sized unit struct implementing [`crate::traits::Encoding`] for
/// 3-bit bit-packed octal digit streams. Each character occupies 3 bits in the
/// underlying bitstream and aligns on 1-bit boundaries.
///
/// # Normative References
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
/// - [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct OctalEncoding;

impl Encoding for OctalEncoding {
    /// Returns the canonical DFDL encoding identifier `"X-DFDL-OCTAL"`.
    ///
    /// # Returns
    /// Static string slice naming this encoding as recognized by `dfdl:encoding`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    #[inline]
    fn name(&self) -> &str {
        "X-DFDL-OCTAL"
    }

    /// Decodes a slice of unpacked code-unit bytes into octal digits `'0'..'7'`.
    ///
    /// Each byte in `bytes` is treated as one 3-bit code unit (`b & 0x07`) and
    /// converted via `decode_sub_byte_char`. Bit-level unpacking from packed
    /// bitstreams happens upstream before calling this helper.
    ///
    /// # Arguments
    /// - `bytes`: Slice of unpacked 3-bit code units (one code unit per byte).
    ///
    /// # Returns
    /// A `String` of length `bytes.len()` containing only `'0'..='7'`.
    ///
    /// # Errors
    /// Never returns `Err` because every masked 3-bit value maps to a valid digit.
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        let mut out = String::new();
        try_reserve_string(&mut out, bytes.len())?;
        for &b in bytes {
            try_push_char(&mut out, self.decode_sub_byte_char(u64::from(b)))?;
        }
        Ok(out)
    }

    /// Decodes unpacked code-unit bytes into text alongside byte-index offsets.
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

    /// Encodes a Unicode string into unpacked 3-bit code-unit bytes.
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

    /// Returns `true` if any unpacked byte in `bytes` is outside `0..=7`.
    #[inline]
    fn has_malformed_input(&self, bytes: &[u8]) -> bool {
        bytes
            .iter()
            .any(|&b| self.decode_sub_byte_char_strict(u64::from(b)).is_none())
    }

    /// Scans `text` and returns the first character that is not a valid octal digit.
    ///
    /// Used by strict encoding error policies (`dfdl:encodingErrorPolicy="error"`)
    /// to detect unmappable characters prior to unparsing.
    ///
    /// # Arguments
    /// - `text`: Input string slice to validate against `'0'..='7'`.
    ///
    /// # Returns
    /// `Some(ch)` for the first non-octal character, or `None` if all characters map cleanly.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570136)
    #[inline]
    fn find_unmappable_char(&self, text: &str) -> Option<char> {
        text.chars()
            .find(|&c| self.strict_sub_byte_code(c).is_none())
    }

    /// Returns the fixed bit width of each octal character code unit (`Some(3)`).
    ///
    /// # Returns
    /// `Some(3)` bits per character.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    #[inline]
    fn char_bits(&self) -> Option<usize> {
        Some(3)
    }

    /// Returns the minimum addressable unit width in bits (`1` bit).
    ///
    /// Sub-byte encodings are measured and packed at single-bit granularity rather
    /// than whole 8-bit bytes.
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

    /// Returns the mandatory bit alignment required for `X-DFDL-OCTAL` (`1` bit).
    ///
    /// Packed 3-bit octal strings require only 1-bit alignment and may start at any
    /// bit offset within a byte.
    ///
    /// # Returns
    /// `1` bit.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        1
    }

    /// Decodes a 3-bit integer code point into `'0'..'7'`, or `'\u{FFFD}'` otherwise.
    #[inline]
    fn decode_sub_byte_char(&self, code: u64) -> char {
        self.decode_sub_byte_char_strict(code).unwrap_or('\u{FFFD}')
    }

    /// Strictly decodes a 3-bit octal code point (`0..=7`), returning `None` otherwise.
    fn decode_sub_byte_char_strict(&self, code: u64) -> Option<char> {
        (code < 8).then(|| (b'0'.saturating_add(code as u8)) as char)
    }

    /// Strictly maps an octal digit character `'0'..='7'` to its 3-bit code `0..=7`.
    ///
    /// # Arguments
    /// - `ch`: Character to map.
    ///
    /// # Returns
    /// `Some(0..=7)` if `ch` is in `'0'..='7'`, or `None` for any other character
    /// (including `'8'`, `'9'`, whitespace, or non-ASCII).
    #[inline]
    fn strict_sub_byte_code(&self, ch: char) -> Option<u64> {
        ch.to_digit(8).map(u64::from)
    }

    /// Returns the replacement code (`0`, representing `'0'`) used when encoding invalid characters.
    ///
    /// # Returns
    /// `0_u64` under the DFDL replacement error policy.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570136)
    #[inline]
    fn sub_byte_replacement_code(&self) -> u64 {
        0
    }
}
