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

    crate::sub_byte::impl_sub_byte_common_encoding_methods!();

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
