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

    crate::sub_byte::impl_sub_byte_common_encoding_methods!();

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
