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
//! - `decode_sub_byte_char` emits `'\u{FFFD}'` for values `>= 4`.
//! - Unmappable characters fall back to replacement code `0` (`'0'`) under `replace` policy.
//!
//! Normative references (GFD-R-P.240): [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133), [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135), [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144), [DFDL 1.0 §33 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252).

use crate::traits::Encoding;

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

    crate::sub_byte::impl_sub_byte_common_encoding_methods!();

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

    /// Decodes a 2-bit integer code (`0..=3`) into `'0'..'3'`, or `'\u{FFFD}'` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    #[inline]
    fn decode_sub_byte_char(&self, code: u64) -> char {
        self.decode_sub_byte_char_strict(code).unwrap_or('\u{FFFD}')
    }

    /// Strictly decodes a 2-bit base-4 code point (`0..=3`), returning `None` otherwise.
    fn decode_sub_byte_char_strict(&self, code: u64) -> Option<char> {
        (code < 4).then(|| (b'0'.saturating_add(code as u8)) as char)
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
