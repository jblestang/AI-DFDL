//! Aviation DFI-264-DUI-001 character encoding implementation (`X-DFDL-6-BIT-DFI-264-DUI-001`).
//!
//! Conforms to tactical datalink and aviation standard DFI-264-DUI-001:
//! - Codes `0..=9` map to ASCII digits `'0'..'9'`
//! - Code `10` maps to space `' '`
//! - Codes `11..=36` map to uppercase letters `'A'..'Z'`
//!
//! # Architecture Role
//!
//! `Dfi264Dui001Encoding` implements `Encoding` for 6-bit (or configured `bit_width`)
//! tactical datalink alphanumeric fields. Bit-level extraction and packing across byte
//! boundaries are handled by the bitstream layer; byte-slice methods here process unpacked
//! per-character code-unit bytes.
//!
//! # Key Invariants
//!
//! - Codes `37..=63` (and any code `>= 37` or `>= 1 << bit_width`) are unmapped, returning
//!   `None` from `decode_sub_byte_char_strict` and `'\u{FFFD}'` from `decode_sub_byte_char`.
//! - Encoding accepts `'0'..='9'`, `' '`, and ASCII letters (folding `'a'..='z'` to `'A'..='Z'`
//!   as an intentional extension; DFDL §11 `ignoreCase` applies only on parse).
//! - Unmappable characters default to replacement code `0` (`'0'`) under `replace` policy.
//! - Valid `bit_width` is typically `6` (width `0` yields an empty code space).
//!
//! Normative references (GFD-R-P.240): [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133), [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135), [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144), [DFDL 1.0 §33 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{try_push, try_push_char, try_reserve_string, try_reserve_vec, EncodingResult};
use crate::traits::Encoding;

/// Aviation DFI-264-DUI-001 character encoding handler (`X-DFDL-6-BIT-DFI-264-DUI-001`).
///
/// Maps 6-bit (or configurable `bit_width`) code units between the DFI-264-DUI-001 alphanumeric
/// alphabet (`'0'..='9'`, `' '`, `'A'..='Z'`) and Unicode characters.
///
/// # Normative References
///
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
/// - [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Dfi264Dui001Encoding {
    /// Number of bits per character code unit (defaults to `6` for DFI-264-DUI-001).
    pub bit_width: usize,
}

impl Default for Dfi264Dui001Encoding {
    /// Constructs a `Dfi264Dui001Encoding` with the standard 6-bit code-unit width.
    ///
    /// # Returns
    ///
    /// `Dfi264Dui001Encoding { bit_width: 6 }`.
    fn default() -> Self {
        Self { bit_width: 6 }
    }
}

impl Dfi264Dui001Encoding {
    /// Returns the exclusive upper bound on representable code values for `self.bit_width`.
    #[inline]
    fn max_codes(&self) -> u64 {
        if self.bit_width == 0 {
            return 0;
        }
        u32::try_from(self.bit_width)
            .ok()
            .and_then(|w| 1u64.checked_shl(w))
            .unwrap_or(u64::MAX)
    }
}

impl Encoding for Dfi264Dui001Encoding {
    /// Canonical DFDL encoding identifier (`"X-DFDL-6-BIT-DFI-264-DUI-001"`).
    ///
    /// # Returns
    ///
    /// Static string slice `"X-DFDL-6-BIT-DFI-264-DUI-001"` matching `dfdl:encoding`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    #[inline]
    fn name(&self) -> &str {
        "X-DFDL-6-BIT-DFI-264-DUI-001"
    }

    /// Decodes unpacked code-unit bytes into DFI-264-DUI-001 characters.
    ///
    /// Each byte in `bytes` holds one unpacked code unit; unmapped code values (`>= 37`)
    /// decode to the Unicode replacement character `'\u{FFFD}'`.
    ///
    /// # Arguments
    ///
    /// - `bytes`: Slice of unpacked per-character code-unit bytes.
    ///
    /// # Returns
    ///
    /// `DFDLResult<String>` containing the decoded Unicode characters.
    ///
    /// # Errors
    ///
    /// Always returns `Ok`; unmapped codes are substituted with `'\u{FFFD}'`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        let mut out = String::new();
        try_reserve_string(&mut out, bytes.len())?;
        for &b in bytes {
            try_push_char(&mut out, self.decode_sub_byte_char(u64::from(b)))?;
        }
        Ok(out)
    }

    /// Decodes unpacked code-unit bytes into text alongside 0-based byte offset mappings.
    ///
    /// On OOM, stops cleanly keeping `offsets` aligned with decoded characters.
    fn decode_text_bytes_with_offsets(&self, bytes: &[u8]) -> (String, Vec<usize>) {
        let mut text = String::new();
        let mut offsets = Vec::new();
        let _ = try_reserve_string(&mut text, bytes.len());
        let _ = try_reserve_vec(&mut offsets, bytes.len().saturating_add(1));
        for (i, &b) in bytes.iter().enumerate() {
            if try_push(&mut offsets, i).is_err()
                || try_push_char(&mut text, self.decode_sub_byte_char(u64::from(b))).is_err()
            {
                if offsets.len() > text.chars().count() {
                    offsets.pop();
                }
                return (text, offsets);
            }
        }
        let _ = try_push(&mut offsets, bytes.len());
        (text, offsets)
    }

    /// Encodes characters into unpacked DFI-264-DUI-001 code-point bytes.
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        let _ = try_reserve_vec(&mut out, text.len());
        for ch in text.chars() {
            let (code, _) = self
                .encode_sub_byte_char(ch)
                .unwrap_or((self.sub_byte_replacement_code(), 8));
            if try_push(&mut out, code as u8).is_err() {
                break;
            }
        }
        out
    }

    /// Returns `true` if any unpacked byte in `bytes` is unmapped in DFI-264-DUI-001.
    #[inline]
    fn has_malformed_input(&self, bytes: &[u8]) -> bool {
        bytes
            .iter()
            .any(|&b| self.decode_sub_byte_char_strict(u64::from(b)).is_none())
    }

    /// Returns the first character in `text` that cannot be strictly encoded in DFI-264-DUI-001.
    ///
    /// # Arguments
    ///
    /// - `text`: Input string slice to validate against `'0'..='9'`, `' '`, and ASCII letters.
    ///
    /// # Returns
    ///
    /// `Option<char>` containing the first unmappable character, or `None` if all characters map.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
    #[inline]
    fn find_unmappable_char(&self, text: &str) -> Option<char> {
        text.chars()
            .find(|&c| self.strict_sub_byte_code(c).is_none())
    }

    /// Number of bits per character code unit (`Some(self.bit_width)`, typically 6 bits).
    ///
    /// # Returns
    ///
    /// `Some(self.bit_width)`, indicating a fixed-width sub-byte encoding.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    #[inline]
    fn char_bits(&self) -> Option<usize> {
        Some(self.bit_width)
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
    /// `1` bit, because DFI-264-DUI-001 fields may start on any bit boundary.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146)
    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        1
    }

    /// Strictly decodes an integer code into a character per DFI-264-DUI-001 (`None` if unmapped).
    ///
    /// # Arguments
    ///
    /// - `code`: Unsigned integer code point extracted from the bit stream.
    ///
    /// # Returns
    ///
    /// `Some('0'..='9')` for `0..=9`, `Some(' ')` for `10`, `Some('A'..='Z')` for `11..=36`,
    /// or `None` for `>= 37`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    #[inline]
    fn decode_sub_byte_char_strict(&self, code: u64) -> Option<char> {
        if code >= self.max_codes() {
            return None;
        }
        match code {
            // Codes 0..=9 map directly to ASCII digits '0'..'9'.
            0..=9 => Some((b'0'.saturating_add(code as u8)) as char),
            // Code 10 represents ASCII space in DFI-264-DUI-001.
            10 => Some(' '),
            // Codes 11..=36 shift linearly onto ASCII 'A'..'Z'.
            11..=36 => Some((b'A'.saturating_add((code as u8).saturating_sub(11))) as char),
            // Codes 37..=63 (and values above 6 bits) are unassigned.
            _ => None,
        }
    }

    /// Decodes an integer code into a character per DFI-264-DUI-001, replacing unmapped codes.
    ///
    /// # Arguments
    ///
    /// - `code`: Unsigned integer code point extracted from the bit stream.
    ///
    /// # Returns
    ///
    /// Decoded character (`'0'..='9'`, `' '`, or `'A'..='Z'`), or `'\u{FFFD}'` if unmapped.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    #[inline]
    fn decode_sub_byte_char(&self, code: u64) -> char {
        self.decode_sub_byte_char_strict(code).unwrap_or('\u{FFFD}')
    }

    /// Strictly maps digit, space, or ASCII letter to its DFI-264-DUI-001 code.
    ///
    /// # Arguments
    ///
    /// - `ch`: Unicode character to encode; ASCII lowercase letters are folded to uppercase.
    ///
    /// # Returns
    ///
    /// `Some(0..=9)` for `'0'..='9'`, `Some(10)` for `' '`, `Some(11..=36)` for ASCII
    /// `'A'..='Z'` / `'a'..='z'`, or `None` for all other characters.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    #[inline]
    fn strict_sub_byte_code(&self, ch: char) -> Option<u64> {
        let code = match ch {
            // Digits '0'..'9' occupy codes 0..=9.
            '0'..='9' => ch.to_digit(10).map(u64::from),
            // ASCII space occupies code 10.
            ' ' => Some(10),
            _ => {
                // Case-fold ASCII letters so 'a'..='z' map identically to 'A'..='Z' (11..=36).
                let up = ch.to_ascii_uppercase();
                up.is_ascii_uppercase()
                    .then(|| (up as u64).saturating_sub('A' as u64).saturating_add(11))
            }
        }?;
        (code < self.max_codes()).then_some(code)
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
