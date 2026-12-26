//! 4-bit hexadecimal character encoding implementation (`X-DFDL-HEX`).
//!
//! # Architecture & Role
//! Implements the `Encoding` trait for packed 4-bit hexadecimal text representations
//! within `crate::sub_byte`.
//!
//! # Key Invariants
//! - Each character occupies `4` bits (`char_bits() == Some(4)`) with `1`-bit unit
//!   and alignment granularity so packed streams need not align on byte boundaries.
//! - Code values `0..=15` decode to uppercase hexadecimal digits `'0'..='9'` and
//!   `'A'..='F'`; codes `>= 16` emit `'\u{FFFD}'` during lossy decoding.
//! - Encoding accepts `'0'..='9'`, `'a'..='f'`, and `'A'..='F'` case-insensitively
//!   (intentional convenience extension; note DFDL §11 `ignoreCase` applies only on parse),
//!   substituting code `0` (`'0'`) under replacement error policy.
//! - Byte-slice helpers (`decode_text_bytes`, `encode_text_string`) operate on one
//!   unpacked code point per `u8`; packed bit-stream framing is handled externally.
//!
//! # Normative References (GFD-R-P.240)
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
//! - [DFDL 1.0 §33 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)

use crate::traits::Encoding;

/// 4-bit hexadecimal character encoding handler (`X-DFDL-HEX`).
///
/// Stateless marker struct implementing `Encoding` for packed 4-bit nibble-per-character
/// hexadecimal representations.
///
/// # Normative References
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct HexEncoding;

/// Implements DFDL `Encoding` semantics for 4-bit packed hexadecimal text.
impl Encoding for HexEncoding {
    /// Returns the canonical DFDL encoding identifier (`"X-DFDL-HEX"`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
    #[inline]
    fn name(&self) -> &str {
        "X-DFDL-HEX"
    }

    crate::sub_byte::impl_sub_byte_common_encoding_methods!();

    /// Returns the bit width per hexadecimal character (`Some(4)` bits).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    #[inline]
    fn char_bits(&self) -> Option<usize> {
        Some(4)
    }

    /// Returns the bit-level unit granularity (`1` bit for sub-byte packed streams).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    #[inline]
    fn unit_bits(&self) -> usize {
        1
    }

    /// Returns the mandatory alignment (`1` bit; packed nibbles require no byte alignment).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        1
    }

    /// Decodes a 4-bit integer code (`0..=15`) into uppercase `'0'..='F'`, or `'\u{FFFD}'` otherwise.
    #[inline]
    fn decode_sub_byte_char(&self, code: u64) -> char {
        self.decode_sub_byte_char_strict(code).unwrap_or('\u{FFFD}')
    }

    /// Strictly decodes a 4-bit hex code point (`0..=15`), returning `None` otherwise.
    fn decode_sub_byte_char_strict(&self, code: u64) -> Option<char> {
        if code >= 16 {
            return None;
        }
        core::char::from_digit(code as u32, 16).map(|c| c.to_ascii_uppercase())
    }

    /// Strictly maps `'0'..='9'`, `'a'..='f'`, and `'A'..='F'` to `0..=15`.
    ///
    /// # Arguments
    /// - `ch`: Unicode scalar value to convert as a base-16 digit.
    ///
    /// # Returns
    /// `Some(0..=15)` for valid hexadecimal digits, or `None` for any other scalar.
    #[inline]
    fn strict_sub_byte_code(&self, ch: char) -> Option<u64> {
        ch.to_digit(16).map(u64::from)
    }

    /// Returns the replacement code point (`0`, representing `'0'`) for invalid characters.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    #[inline]
    fn sub_byte_replacement_code(&self) -> u64 {
        0
    }
}
