//! 8-bit packed reverse character encoding implementation (`X-DFDL-ISO-8859-1-8-BIT-PACKED-LSB-FIRST-REVERSE`).
//!
//! Implements DFDL's value-inverted (bitwise-complemented) 8-bit packed ISO-8859-1
//! representation (`Packed8BitReverseEncoding`), where each 8-bit code unit `code` in
//! `0..=255` corresponds to Unicode scalar `255 - code` (`U+0000..=U+00FF`). Because the
//! mapping is involutive (`255 - (255 - x) == x`), both encoding and decoding apply the
//! same `255 - x` arithmetic inversion while preserving 1-bit stream alignment.
//!
//! Normative references (GFD-R-P.240):
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
//! - [DFDL 1.0 §33 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)

use crate::traits::Encoding;

/// 8-bit packed inverted character encoding handler (`X-DFDL-ISO-8859-1-8-BIT-PACKED-LSB-FIRST-REVERSE`).
///
/// Maps between 8-bit wire code units `b` (`0..=255`) and ISO-8859-1 Unicode scalar values
/// via `255 - b`, supporting arbitrary 1-bit alignment (`unit_bits = 1`,
/// `mandatory_alignment_bits = 1`).
///
/// # Normative References
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
/// - [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Packed8BitReverseEncoding;

impl Encoding for Packed8BitReverseEncoding {
    /// Returns the canonical DFDL identifier
    /// `"X-DFDL-ISO-8859-1-8-BIT-PACKED-LSB-FIRST-REVERSE"`.
    #[inline]
    fn name(&self) -> &str {
        "X-DFDL-ISO-8859-1-8-BIT-PACKED-LSB-FIRST-REVERSE"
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

    /// Decodes an inverted 8-bit code unit (`255 - code`), returning `'\u{FFFD}'` if `code > 255`.
    ///
    /// # Arguments
    /// * `code` - 8-bit inverted code unit extracted from the bit stream.
    #[inline]
    fn decode_sub_byte_char(&self, code: u64) -> char {
        // Invert the low 8 bits to recover the ISO-8859-1 Unicode code point.
        self.decode_sub_byte_char_strict(code).unwrap_or('\u{FFFD}')
    }

    /// Strictly decodes an inverted 8-bit ISO-8859-1 code point (`0..=255`), returning `None` otherwise.
    fn decode_sub_byte_char_strict(&self, code: u64) -> Option<char> {
        if code > 255 {
            return None;
        }
        let inv = 255u8.saturating_sub(code as u8);
        Some(inv as char)
    }

    /// Strictly maps a `char` in `U+0000..=U+00FF` to its inverted 8-bit code `255 - ch`.
    ///
    /// # Arguments
    /// * `ch` - Unicode scalar value to encode.
    ///
    /// # Returns
    /// `Some((255 - ch as u8) as u64)` when `(ch as u32) <= 255`, or `None` otherwise.
    #[inline]
    fn strict_sub_byte_code(&self, ch: char) -> Option<u64> {
        // Reject scalars outside the 8-bit ISO-8859-1 repertoire.
        if (ch as u32) <= 255 {
            Some((255u8.saturating_sub(ch as u8)) as u64)
        } else {
            None
        }
    }

    /// Returns the replacement wire code unit (`0xC0`, which decodes to `'?'` via `255 - 0xC0 == 0x3F`).
    #[inline]
    fn sub_byte_replacement_code(&self) -> u64 {
        0xC0
    }
}
