//! 6-bit ICAO character encoding implementation (`X-DFDL-ICAO-6-BIT`).
//!
//! # Architecture & Role
//! Implements the `Encoding` trait for 6-bit ICAO Annex 10 aeronautical text
//! representations within `crate::sub_byte`.
//!
//! # Key Invariants
//! - Each character occupies `6` bits (`0x00..=0x3F`) with `1`-bit unit and
//!   mandatory alignment granularity (`unit_bits() == 1`).
//! - Codes `1..=26` map to uppercase letters `'A'..='Z'`.
//! - Codes `48..=57` (`0x30..=0x39`) map to ASCII digits `'0'..='9'`.
//! - Both code `0` and code `32` (`0x20`) decode to ASCII space `' '`, while
//!   encoding `' '` canonically emits code `32`.
//! - Unmapped 6-bit codes (e.g., `27..=31`, `33..=47`, `58..=63`) and values
//!   `> 0x3F` fail strict decoding (`None`) and emit U+FFFD (`'\u{FFFD}'`) in
//!   lossy decoding; unmappable characters encode to replacement code `32` (`' '`).
//! - Encoding folds lowercase ASCII `'a'..='z'` to uppercase (intentional extension;
//!   note DFDL §11 `ignoreCase` applies only on parse).
//!
//! # Normative References (GFD-R-P.240)
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
//! - [DFDL 1.0 §33 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)

use crate::traits::Encoding;

/// 6-bit ICAO Annex 10 character encoding handler (`X-DFDL-ICAO-6-BIT`).
///
/// Stateless marker struct implementing `Encoding` for 6-bit aeronautical
/// identifiers, callsigns, and message fields.
///
/// # Normative References
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct IcaoEncoding;

/// Implements DFDL `Encoding` semantics for 6-bit ICAO Annex 10 text.
impl Encoding for IcaoEncoding {
    /// Returns the canonical DFDL encoding identifier (`"X-DFDL-ICAO-6-BIT"`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
    #[inline]
    fn name(&self) -> &str {
        "X-DFDL-ICAO-6-BIT"
    }

    crate::sub_byte::impl_sub_byte_common_encoding_methods!();

    /// Returns the bit width per ICAO character (`Some(6)` bits).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    #[inline]
    fn char_bits(&self) -> Option<usize> {
        Some(6)
    }

    /// Returns the bit-level unit granularity (`1` bit for packed sub-byte streams).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    #[inline]
    fn unit_bits(&self) -> usize {
        1
    }

    /// Returns the mandatory alignment (`1` bit; packed 6-bit codes require no byte alignment).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        1
    }

    /// Strictly decodes a 6-bit ICAO code point into an ASCII character.
    ///
    /// # Arguments
    /// - `code`: Unsigned integer code value; values `> 0x3F` (6 bits) are rejected.
    ///
    /// # Returns
    /// - `Some('A'..='Z')` for codes `1..=26`
    /// - `Some('0'..='9')` for codes `48..=57` (`0x30..=0x39`)
    /// - `Some(' ')` for codes `0` and `32` (`0x20`)
    /// - `None` for any out-of-range (`> 0x3F`) or unassigned 6-bit bit pattern
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    #[inline]
    fn decode_sub_byte_char_strict(&self, code: u64) -> Option<char> {
        // Guard against values exceeding the 6-bit domain (`0x00..=0x3F`) before casting to `u8`.
        if code > 0x3F {
            return None;
        }
        let c = code as u8;
        match c {
            // `1..=26` map 1-based to `'A'..='Z'`.
            1..=26 => Some((b'A'.saturating_add(c).saturating_sub(1)) as char),
            // `48..=57` match ASCII `'0'..='9'` directly.
            48..=57 => Some(c as char),
            // Both NUL (`0`) and ASCII space (`32`) decode to `' '` in ICAO Annex 10.
            0 | 32 => Some(' '),
            // All remaining 6-bit code points are unassigned.
            _ => None,
        }
    }

    /// Lossily decodes a 6-bit ICAO code point into a Unicode character.
    ///
    /// # Arguments
    /// - `code`: Unsigned integer code value.
    ///
    /// # Returns
    /// The decoded ICAO character, or `'\u{FFFD}'` when `decode_sub_byte_char_strict`
    /// returns `None`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    #[inline]
    fn decode_sub_byte_char(&self, code: u64) -> char {
        self.decode_sub_byte_char_strict(code).unwrap_or('\u{FFFD}')
    }

    /// Strictly encodes an ASCII letter, digit, or space into its 6-bit ICAO code.
    ///
    /// Lowercase ASCII letters `'a'..='z'` are folded to `'A'..='Z'` before mapping.
    /// Spaces encode canonically to `32` (`0x20`) rather than `0`.
    ///
    /// # Arguments
    /// - `ch`: Unicode scalar value to encode.
    ///
    /// # Returns
    /// `Some(1..=26)` for letters, `Some(48..=57)` for digits, `Some(32)` for `' '`,
    /// or `None` for any other scalar.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    #[inline]
    fn strict_sub_byte_code(&self, ch: char) -> Option<u64> {
        // Fold lowercase ASCII letters to uppercase; non-ASCII scalars remain unchanged and hit `_`.
        let upper = ch.to_ascii_uppercase();
        match upper {
            'A'..='Z' => Some((upper as u64).saturating_sub('A' as u64).saturating_add(1)),
            '0'..='9' => Some(upper as u64),
            ' ' => Some(32),
            _ => None,
        }
    }

    /// Returns the replacement code point (`32`, ASCII space `' '`) for unmappable characters.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    #[inline]
    fn sub_byte_replacement_code(&self) -> u64 {
        32
    }
}
