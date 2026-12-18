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
//! - Decoding masks every code point with `0x07` so out-of-range inputs wrap into `'0'..='7'`.
//! - Unmappable characters on lossy encode fall back to replacement code `0` (`'0'`).
//!
//! Normative reference: [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133), [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139), [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140), [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::traits::Encoding;
use crate::error::EncodingResult;
use crate::error::try_push;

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
        // Every input byte produces exactly one 1-byte ASCII octal digit.
        let mut out = String::with_capacity(bytes.len());
        for &b in bytes {
            out.push(self.decode_sub_byte_char(b as u64));
        }
        Ok(out)
    }

    /// Decodes unpacked code-unit bytes into text alongside byte-index offsets.
    ///
    /// Produces `offsets` of length `bytes.len() + 1` where `offsets[i] == i`
    /// for 0-based character index `i`, ending with the sentinel `bytes.len()`.
    ///
    /// # Arguments
    /// - `bytes`: Slice of unpacked 3-bit code units (one code unit per byte).
    ///
    /// # Returns
    /// Tuple `(text, offsets)` mapping each decoded digit to its input byte index.
    fn decode_text_bytes_with_offsets(&self, bytes: &[u8]) -> (String, Vec<usize>) {
        // `decode_text_bytes` is infallible here; fallback yields an empty string.
        let text = self.decode_text_bytes(bytes).unwrap_or_default();
        // Reserve `len + 1` slots so the trailing end-of-slice offset fits without reallocation.
        let mut offsets = Vec::with_capacity(bytes.len().saturating_add(1));
        for i in 0..=bytes.len() {
            // Bounded push respects allocator limits; ignore failure on OOM.
            let _ = try_push(&mut offsets, i);
        }
        (text, offsets)
    }

    /// Encodes a Unicode string into unpacked 3-bit code-unit bytes.
    ///
    /// Characters outside `'0'..='7'` are replaced with `sub_byte_replacement_code()`
    /// (`0`, representing `'0'`), producing one output byte per Unicode scalar value.
    ///
    /// # Arguments
    /// - `text`: Input string slice to encode character by character.
    ///
    /// # Returns
    /// `Vec<u8>` where each byte holds a 3-bit octal code in `0..=7`.
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(text.len());
        for ch in text.chars() {
            // `encode_sub_byte_char` always returns `Some` since `char_bits()` is `Some(3)`.
            let (code, _) = self
                .encode_sub_byte_char(ch)
                .unwrap_or((self.sub_byte_replacement_code(), 8));
            out.push(code as u8);
        }
        out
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
        text.chars().find(|&c| self.strict_sub_byte_code(c).is_none())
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

    /// Decodes a 3-bit integer code point into its ASCII octal digit `'0'..'7'`.
    ///
    /// Masks `code` with `0x07` so only the low 3 bits participate, then adds `b'0'`
    /// (`0x30`) using saturating arithmetic.
    ///
    /// # Arguments
    /// - `code`: Integer code point; only the low 3 bits (`code & 0x07`) are read.
    ///
    /// # Returns
    /// ASCII character in `'0'..='7'`.
    #[inline]
    fn decode_sub_byte_char(&self, code: u64) -> char {
        // Mask to 3 bits (`0..=7`) before adding ASCII `'0'` (`0x30`) so result stays in `'0'..='7'`.
        (b'0'.saturating_add(code as u8 & 0x07)) as char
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
