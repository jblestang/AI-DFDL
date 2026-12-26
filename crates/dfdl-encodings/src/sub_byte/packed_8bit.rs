//! 8-bit packed character encoding implementation (`X-DFDL-8-BIT-PACKED`).
//!
//! Implements the DFDL sub-byte 8-bit packed ISO-8859-1 encoding (`Packed8BitEncoding`).
//! Unlike standard byte-aligned `ISO-8859-1`, each 8-bit character code in `0..=255` may
//! begin on any 1-bit boundary (`unit_bits = 1`, `mandatory_alignment_bits = 1`), while
//! preserving a direct identity mapping to Unicode scalar code points `U+0000..=U+00FF`.
//!
//! Normative references (GFD-R-P.240):
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
//! - [DFDL 1.0 §33 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)

use crate::traits::Encoding;

/// 8-bit packed character encoding handler (`X-DFDL-8-BIT-PACKED`).
///
/// Maps each 8-bit code unit in `0..=255` directly to its corresponding ISO-8859-1 Unicode
/// scalar value (`U+0000..=U+00FF`) while permitting arbitrary 1-bit stream alignment.
///
/// # Normative References
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
/// - [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Packed8BitEncoding;

impl Encoding for Packed8BitEncoding {
    /// Returns the canonical DFDL encoding identifier `"X-DFDL-8-BIT-PACKED"`.
    #[inline]
    fn name(&self) -> &str {
        "X-DFDL-8-BIT-PACKED"
    }

    crate::sub_byte::impl_sub_byte_common_encoding_methods!();

    /// Returns `Some(8)`, the bit width of each packed character code unit.
    #[inline]
    fn char_bits(&self) -> Option<usize> {
        Some(8)
    }

    /// Returns `1` bit as the stream unit width for sub-byte packed traversal.
    #[inline]
    fn unit_bits(&self) -> usize {
        1
    }

    /// Returns `1` bit as the mandatory text alignment (no byte-boundary padding required).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        1
    }

    /// Decodes an 8-bit integer code point (`0..=255`) into a Unicode `char`.
    ///
    /// Falls back to `'\u{FFFD}'` for out-of-range codes per DFDL 1.0 §11.2.1.
    ///
    /// # Arguments
    /// * `code` - 8-bit character code extracted from the bit stream.
    #[inline]
    fn decode_sub_byte_char(&self, code: u64) -> char {
        self.decode_sub_byte_char_strict(code).unwrap_or('\u{FFFD}')
    }

    /// Strictly decodes an 8-bit packed ISO-8859-1 code point (`0..=255`), returning `None` otherwise.
    #[inline]
    fn decode_sub_byte_char_strict(&self, code: u64) -> Option<char> {
        (code <= 255).then_some(code as u8 as char)
    }

    /// Strictly maps a `char` in `U+0000..=U+00FF` to its 8-bit code unit.
    ///
    /// # Arguments
    /// * `ch` - Unicode scalar value to map.
    ///
    /// # Returns
    /// `Some(ch as u64)` when `(ch as u32) <= 255`, or `None` for non-Latin-1 characters.
    #[inline]
    fn strict_sub_byte_code(&self, ch: char) -> Option<u64> {
        ((ch as u32) <= 255).then_some(ch as u64)
    }

    /// Returns the default replacement code unit (`0x3F`, `'?'`) matching `Iso8859_1Encoding`.
    #[inline]
    fn sub_byte_replacement_code(&self) -> u64 {
        0x3F
    }
}
