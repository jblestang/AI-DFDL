//! 5-bit packed character encoding implementation (`X-DFDL-5-BIT-PACKED`).
//!
//! Conforms to DFDL Specification §11 for packed 5-bit character representations.
//! Character alphabet consists of 32 characters:
//! - Codes `0..7` represent digits `'0'..'7'`
//! - Codes `8..31` represent letters `'A'..'Z'` excluding `'I'` and `'O'`
//! - Letters `'O'` and `'I'` are alias-mapped to `'0'` and `'1'` respectively on encode
//!
//! # Architecture Role
//! Implements [`crate::traits::Encoding`] for `Packed5BitEncoding`, exposing
//! `char_bits = 5` and 1-bit alignment metadata for sub-byte bitstream codecs as well as
//! unpacked per-byte helpers for already extracted 5-bit code units.
//!
//! # Key Invariants
//! - The 32-entry `PACKED_5BIT_CHARS` alphabet omits `'8'`, `'9'`, `'I'`, and `'O'`.
//! - Encoding normalizes ASCII letters via `to_ascii_uppercase()` and aliases `'O'` -> `0`,
//!   `'I'` -> `1` for Apache Daffodil TDML compatibility (`ContentFramingProps.tdml::packed5Bit_unparse3`).
//! - Out-of-range codes (`>= 32`) decode to `'\u{FFFD}'`; unmappable characters encode to `29` (`'X'`).
//!
//! Normative references (GFD-R-P.240): [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133), [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135), [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144), [DFDL 1.0 §33 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252).

use crate::traits::Encoding;

/// 32-character lookup table for `X-DFDL-5-BIT-PACKED` encoding.
///
/// Indexed by 5-bit code value `0..=31`:
/// - `0..=7`: octal digits `'0'..='7'`
/// - `8..=31`: uppercase ASCII letters `'A'..='Z'` omitting `'I'` and `'O'`
///   to avoid visual confusion with `'1'` and `'0'`.
///
/// # Normative References
/// - [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)
pub const PACKED_5BIT_CHARS: &[u8; 32] = b"01234567ABCDEFGHJKLMNPQRSTUVWXYZ";

/// 5-bit packed character encoding handler (`X-DFDL-5-BIT-PACKED`).
///
/// Zero-sized unit struct implementing [`crate::traits::Encoding`] for
/// DFDL's 5-bit packed alphanumeric representation (`char_bits = 5`, 1-bit aligned).
///
/// # Normative References
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
/// - [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Packed5BitEncoding;

impl Encoding for Packed5BitEncoding {
    /// Returns the canonical DFDL encoding identifier `"X-DFDL-5-BIT-PACKED"`.
    ///
    /// # Returns
    /// Static string slice naming this encoding for `dfdl:encoding`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    #[inline]
    fn name(&self) -> &str {
        "X-DFDL-5-BIT-PACKED"
    }

    crate::sub_byte::impl_sub_byte_common_encoding_methods!();

    /// Returns the fixed bit width of each 5-bit packed character (`Some(5)`).
    ///
    /// # Returns
    /// `Some(5)` bits per code unit.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    #[inline]
    fn char_bits(&self) -> Option<usize> {
        Some(5)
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

    /// Returns the mandatory bit alignment (`1` bit) for packed 5-bit streams.
    ///
    /// # Returns
    /// `1` bit, allowing characters to begin at any bit boundary.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        1
    }

    /// Decodes a 5-bit code point `0..=31` using `PACKED_5BIT_CHARS`, or `'\u{FFFD}'` if `>= 32`.
    #[inline]
    fn decode_sub_byte_char(&self, code: u64) -> char {
        self.decode_sub_byte_char_strict(code).unwrap_or('\u{FFFD}')
    }

    /// Strictly decodes a 5-bit code point (`0..=31`), returning `None` otherwise.
    ///
    /// Rejects `code >= 32` prior to indexing so 32-bit targets cannot truncate upper bits.
    #[inline]
    fn decode_sub_byte_char_strict(&self, code: u64) -> Option<char> {
        if code >= 32 {
            return None;
        }
        let idx = usize::try_from(code).ok()?;
        PACKED_5BIT_CHARS.get(idx).map(|b| *b as char)
    }

    /// Strictly maps a character to its 5-bit code in `0..=31`, folding ASCII case.
    ///
    /// Converts `ch` via `to_ascii_uppercase()` and aliases `'O'`/`'o'` to `0` (`'0'`)
    /// and `'I'`/`'i'` to `1` (`'1'`). All other symbols are looked up in `PACKED_5BIT_CHARS`.
    ///
    /// # Arguments
    /// - `ch`: Character to encode.
    ///
    /// # Returns
    /// `Some(0..=31)` if `ch` is `'0'..='7'` or `'A'..='Z'`/`'a'..='z'`, otherwise `None`.
    #[inline]
    fn strict_sub_byte_code(&self, ch: char) -> Option<u64> {
        // Fold ASCII lowercase to uppercase before checking `'O'`/`'I'` aliases and the table.
        match ch.to_ascii_uppercase() {
            'O' => Some(0),
            'I' => Some(1),
            up => PACKED_5BIT_CHARS
                .iter()
                .position(|b| *b as char == up)
                .map(|i| i as u64),
        }
    }

    /// Returns the replacement code (`29`, `'X'`) used when encoding unmappable characters.
    ///
    /// # Returns
    /// `29_u64` (index of `'X'` in `PACKED_5BIT_CHARS`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570136)
    #[inline]
    fn sub_byte_replacement_code(&self) -> u64 {
        29
    }
}
