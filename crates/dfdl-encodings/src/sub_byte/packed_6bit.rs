//! 6-bit packed US-ASCII character encoding implementation (`X-DFDL-US-ASCII-6-BIT-PACKED`).
//!
//! Conforms to DFDL Specification §11 for packed 6-bit ASCII representations.
//! Mapped range is ASCII `0x20..=0x5F` (space, punctuation, digits, uppercase letters).
//! Characters with code `< 32` are normalized with `+ 0x40`.
//!
//! # Architecture Role
//! Implements [`crate::traits::Encoding`] for `Packed6BitEncoding`, supplying
//! 6-bit character width and 1-bit alignment metadata for bit-packed parsers/unparsers
//! as well as unpacked per-byte helpers.
//!
//! # Key Invariants
//! - Encodes strictly ASCII `0x20..=0x5F` (`' '` through `'_'`) by taking the low 6 bits (`ch & 0x3F`).
//! - Decodes 6-bit codes `0x00..=0x1F` to `0x40..=0x5F` (`'@'..'_'`) and `0x20..=0x3F` to `' '..='?'`.
//! - Out-of-range codes (`>= 64`) decode to `'\u{FFFD}'` in lossy mode.
//! - Unmappable characters map to `0x1F` (`'_'`), matching Apache Daffodil TDML
//!   (`ContentFramingProps.tdml::packed6BitASCII_unparse1/2`) even though `'?'` is code `0x3F`
//!   in GFD-R-P.240 §33.5 Table 77.
//!
//! Normative references (GFD-R-P.240): [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133), [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135), [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144), [DFDL 1.0 §33.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570264).

use crate::traits::Encoding;

/// 6-bit packed US-ASCII character encoding handler (`X-DFDL-US-ASCII-6-BIT-PACKED`).
///
/// Zero-sized unit struct implementing [`crate::traits::Encoding`] for
/// DFDL's 6-bit truncated ASCII encoding covering `0x20..=0x5F` (`char_bits = 6`,
/// 1-bit aligned).
///
/// # Normative References
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
/// - [DFDL 1.0 Appendix D.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570264)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Packed6BitEncoding;

impl Encoding for Packed6BitEncoding {
    /// Returns the canonical DFDL encoding identifier `"X-DFDL-US-ASCII-6-BIT-PACKED"`.
    ///
    /// # Returns
    /// Static string slice naming this encoding for `dfdl:encoding`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    #[inline]
    fn name(&self) -> &str {
        "X-DFDL-US-ASCII-6-BIT-PACKED"
    }

    crate::sub_byte::impl_sub_byte_common_encoding_methods!();

    /// Returns the fixed bit width of each 6-bit packed ASCII character (`Some(6)`).
    ///
    /// # Returns
    /// `Some(6)` bits per character code unit.
    ///
    /// # Normative References
    /// - [DFDL 1.0 Appendix D.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570264)
    #[inline]
    fn char_bits(&self) -> Option<usize> {
        Some(6)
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

    /// Returns the mandatory bit alignment (`1` bit) for packed 6-bit ASCII streams.
    ///
    /// # Returns
    /// `1` bit, permitting characters to start at any bit offset.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        1
    }

    /// Decodes a 6-bit code point `0..=63` into `0x20..=0x5F`, or `'\u{FFFD}'` otherwise.
    #[inline]
    fn decode_sub_byte_char(&self, code: u64) -> char {
        self.decode_sub_byte_char_strict(code).unwrap_or('\u{FFFD}')
    }

    /// Strictly decodes a 6-bit packed ASCII code point (`0..=63`), returning `None` otherwise.
    fn decode_sub_byte_char_strict(&self, code: u64) -> Option<char> {
        if code >= 64 {
            return None;
        }
        let c = code as u8;
        Some((if c < 32 { c.saturating_add(0x40) } else { c }) as char)
    }

    /// Strictly maps an ASCII character in `0x20..=0x5F` to its 6-bit code `(ch & 0x3F)`.
    ///
    /// # Arguments
    /// - `ch`: Character to map.
    ///
    /// # Returns
    /// `Some(0..=63)` when `ch` is within `'\u{20}'..='\u{5F}'`, or `None` otherwise.
    #[inline]
    fn strict_sub_byte_code(&self, ch: char) -> Option<u64> {
        ('\u{20}'..='\u{5F}')
            .contains(&ch)
            .then_some((ch as u64) & 0x3F)
    }

    /// Returns the replacement code (`0x1F`, decoding to `'_'`) for invalid characters.
    ///
    /// # Returns
    /// `0x1F_u64` (`31`), used when unparsing unmappable characters under replacement policy.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570136)
    #[inline]
    fn sub_byte_replacement_code(&self) -> u64 {
        0x1F
    }
}
