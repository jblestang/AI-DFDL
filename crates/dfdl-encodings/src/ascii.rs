//! ASCII and US-ASCII character encoding implementation.
//!
//! Provides `AsciiEncoding`, the 7-bit US-ASCII handler implementing the
//! `Encoding` trait for DFDL text parsing and unparsing.
//!
//! # Architecture Role
//! Dispatched by `EncodingKind::Ascii` for schema declarations such as
//! `dfdl:encoding="US-ASCII"` or `dfdl:encoding="ASCII"`.
//!
//! # Key Invariants
//! - Each character occupies a single 8-bit storage unit (`unit_bits = 8`) with
//!   mandatory 8-bit byte alignment (`mandatory_alignment_bits = 8`).
//! - Valid code points lie in `0x00..=0x7F` (`0..=127`). Bytes with the high
//!   bit set (`0x80..=0xFF`) are malformed and decode to `U+FFFD` under
//!   replacement semantics, while non-ASCII Unicode scalars encode to `b'?'`
//!   (`0x3F`, matching Apache Daffodil / JVM charset replacement rather than ICU `0x1A` SUB).
//! - Every input byte maps 1:1 to a single decoded `char`, so byte-offset
//!   tables always contain `bytes.len() + 1` monotonically increasing entries.
//!
//! Normative references (GFD-R-P.240): [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133), [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135), [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144), [DFDL 1.0 §33 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use super::traits::Encoding;
use crate::error::{try_push, try_push_char, try_reserve_string, try_reserve_vec, EncodingResult};

/// ASCII / US-ASCII character encoding handler.
///
/// Stateless zero-sized implementation of `Encoding` for 7-bit US-ASCII
/// stored in 8-bit byte units.
///
/// # Normative References
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct AsciiEncoding;

impl Encoding for AsciiEncoding {
    /// Returns the canonical IANA charset name `"US-ASCII"`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    #[inline]
    fn name(&self) -> &str {
        "US-ASCII"
    }

    /// Decodes a raw byte slice as 7-bit US-ASCII into a UTF-8 `String`.
    ///
    /// Bytes in `0x00..=0x7F` map directly to their corresponding Unicode
    /// scalar values. High-bit bytes (`0x80..=0xFF`) are replaced with `U+FFFD`
    /// (`encodingErrorPolicy="replace"` semantics).
    ///
    /// # Arguments
    /// - `bytes`: Raw input octets to decode; each byte represents one character slot.
    ///
    /// # Returns
    /// Always returns `Ok(String)` containing one Unicode `char` per input byte.
    ///
    /// # Errors
    /// Returns [`EncodingError::AllocationFailed`](crate::EncodingError::AllocationFailed) if
    /// buffer reservation fails; callers enforcing `dfdl:encodingErrorPolicy="error"` must
    /// check `has_malformed_input`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        let mut out = String::new();
        try_reserve_string(&mut out, bytes.len())?;
        for &b in bytes {
            // Only 7-bit values (0..=127) are valid US-ASCII; high-bit bytes become U+FFFD.
            let ch = if b <= 127 { b as char } else { '\u{FFFD}' };
            try_push_char(&mut out, ch)?;
        }
        Ok(out)
    }

    /// Decodes `bytes` as US-ASCII and produces character-to-byte offset mappings.
    ///
    /// On allocation exhaustion, stops cleanly keeping `offsets` aligned with decoded chars.
    ///
    /// # Arguments
    /// - `bytes`: Raw input octets to decode.
    ///
    /// # Returns
    /// A tuple `(text, offsets)` where `offsets[i]` is the 0-based starting byte
    /// index of character `i` (equal to `i` because every input byte yields
    /// exactly one `char`), followed by a terminal entry `bytes.len()`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
    fn decode_text_bytes_with_offsets(&self, bytes: &[u8]) -> (String, Vec<usize>) {
        let mut text = String::new();
        let mut offsets = Vec::new();
        let _ = try_reserve_string(&mut text, bytes.len());
        let _ = try_reserve_vec(&mut offsets, bytes.len().saturating_add(1));
        for (i, &b) in bytes.iter().enumerate() {
            let ch = if b <= 127 { b as char } else { '\u{FFFD}' };
            if try_push(&mut offsets, i).is_err() || try_push_char(&mut text, ch).is_err() {
                if offsets.len() > text.chars().count() {
                    offsets.pop();
                }
                return (text, offsets);
            }
        }
        let _ = try_push(&mut offsets, bytes.len());
        (text, offsets)
    }

    /// Encodes a Unicode string into US-ASCII bytes.
    ///
    /// ASCII characters (`U+0000..=U+007F`) are emitted verbatim; non-ASCII
    /// characters are substituted with `b'?'` (`0x3F`, matching Apache Daffodil / JVM
    /// charset replacement rather than ICU `0x1A` SUB). Callers enforcing strict unparse
    /// error policy should invoke `find_unmappable_char` first.
    ///
    /// # Arguments
    /// - `text`: UTF-8 string to encode.
    ///
    /// # Returns
    /// A `Vec<u8>` with one byte per Unicode scalar value in `text` (truncated cleanly on OOM).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        let _ = try_reserve_vec(&mut out, text.len());
        for ch in text.chars() {
            // Replace any scalar above U+007F with the ASCII fallback byte '?'.
            let b = if ch.is_ascii() { ch as u8 } else { b'?' };
            if try_push(&mut out, b).is_err() {
                break;
            }
        }
        out
    }

    /// Checks whether `bytes` contains any non-ASCII byte (`0x80..=0xFF`).
    ///
    /// # Arguments
    /// - `bytes`: Raw byte slice to validate for `encodingErrorPolicy="error"`.
    ///
    /// # Returns
    /// `true` if any byte has bit 7 set (`>= 0x80`), `false` otherwise.
    #[inline]
    fn has_malformed_input(&self, bytes: &[u8]) -> bool {
        bytes.iter().any(|&b| b >= 0x80)
    }

    /// Finds the first character in `text` that cannot be represented in US-ASCII.
    ///
    /// # Arguments
    /// - `text`: Unicode string to validate prior to unparsing.
    ///
    /// # Returns
    /// `Some(char)` for the first non-ASCII scalar (`> U+007F`), or `None` if
    /// all characters are valid 7-bit ASCII.
    #[inline]
    fn find_unmappable_char(&self, text: &str) -> Option<char> {
        text.chars().find(|c| !c.is_ascii())
    }

    /// Returns the character storage unit width in bits (`8`).
    ///
    /// Although US-ASCII defines 7-bit code points, DFDL stores each code unit
    /// in an 8-bit byte.
    #[inline]
    fn unit_bits(&self) -> usize {
        8
    }

    /// Returns the mandatory alignment requirement in bits (`8`, i.e., byte-aligned).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        8
    }
}
