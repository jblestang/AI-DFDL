//! Core character encoding trait for DFDL text processing.
//!
//! Defines the `Encoding` abstraction shared by all byte-aligned and sub-byte character
//! encodings in `dfdl-encodings`. Implementations convert between raw wire representations and
//! UTF-8 `String` values, report alignment and code-unit bit widths, and expose strict
//! validation hooks (`find_unmappable_char`, `has_malformed_input`,
//! `decode_sub_byte_char_strict`, `strict_sub_byte_code`) used when
//! `dfdl:encodingErrorPolicy` is set to `"error"` rather than `"replace"`.
//!
//! Designed for `no_std` + `alloc` environments; codecs use fallible reservation helpers
//! internally to avoid panicking on OOM (returning `EncodingError::AllocationFailed` on
//! fallible APIs and stopping cleanly on infallible trait methods).
//!
//! Normative references (GFD-R-P.240):
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) — Common Content and Framing Properties
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) — Character Encoding and Decoding Errors
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Aligned Data & Mandatory Text Alignment
//! - [DFDL 1.0 §33 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252) — DFDL Standard Encodings

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::EncodingResult;

/// Core character encoding trait representing DFDL text encoding rules.
///
/// Implemented by specific encoding handlers (UTF-8, ASCII, ISO-8859-*, UTF-16, UTF-32,
/// EBCDIC, sub-byte packed/7-bit/6-bit/5-bit/4-bit, and custom encodings).
/// Implementations must be thread-safe (`Send + Sync + 'static`) so compiled schemas and
/// encoding registries can be shared across parser and unparser instances.
///
/// # Normative References
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
pub trait Encoding: Send + Sync + 'static {
    /// Returns the canonical or standard DFDL identifier of this character encoding.
    ///
    /// Examples include `"UTF-8"`, `"UTF-16BE"`, `"ISO-8859-1"`, and
    /// `"X-DFDL-8-BIT-PACKED"`.
    fn name(&self) -> &str;

    /// Decodes a complete slice of raw wire bytes into a Unicode `String`.
    ///
    /// Under the default `replace` error policy, malformed sequences are typically
    /// substituted with Unicode U+FFFD or `'?'`; strict implementations may return an
    /// error directly.
    ///
    /// # Arguments
    /// * `bytes` - Raw encoded bytes in wire byte order.
    ///
    /// # Returns
    /// The decoded UTF-8 `String`.
    ///
    /// # Errors
    /// Returns [`EncodingError`](crate::EncodingError) if strict decoding fails or buffer allocation hits an
    /// implementation limit.
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String>;

    /// Fallible variant of [`Self::decode_text_bytes_with_offsets`] returning
    /// `EncodingError::AllocationFailed` on OOM instead of truncating silently (`SF-10`).
    fn try_decode_text_bytes_with_offsets(
        &self,
        bytes: &[u8],
    ) -> EncodingResult<(String, Vec<usize>)>;

    /// Decodes raw wire bytes into a Unicode `String` along with character byte-offset mappings.
    ///
    /// The returned `offsets` vector satisfies `offsets[i]` equal to the 0-based byte index
    /// in `bytes` where decoded character `i` begins, followed by a final sentinel entry
    /// equal to `bytes.len()`. Used by delimiter scanning and partial-match length tracking.
    ///
    /// # Arguments
    /// * `bytes` - Raw encoded bytes in wire byte order.
    ///
    /// # Returns
    /// A `(text, offsets)` tuple where `text` is the decoded string and `offsets` maps each
    /// character position to its starting byte index in `bytes`.
    fn decode_text_bytes_with_offsets(&self, bytes: &[u8]) -> (String, Vec<usize>) {
        self.try_decode_text_bytes_with_offsets(bytes)
            .unwrap_or_default()
    }

    /// Fallible variant of [`Self::encode_text_string`] returning
    /// `EncodingError::AllocationFailed` on OOM instead of truncating silently (`SF-10`).
    fn try_encode_text_string(&self, text: &str) -> EncodingResult<Vec<u8>>;

    /// Encodes a Unicode string slice into raw bytes under this encoding.
    ///
    /// Characters that cannot be represented in the target repertoire are replaced with the
    /// encoding's replacement byte/code sequence. Callers enforcing `encodingErrorPolicy="error"`
    /// should invoke `find_unmappable_char` beforehand.
    ///
    /// # Arguments
    /// * `text` - UTF-8 string slice to encode.
    ///
    /// # Returns
    /// Newly allocated byte vector containing the encoded representation.
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        self.try_encode_text_string(text).unwrap_or_default()
    }

    /// Scans `text` for the first character that cannot be represented in this encoding.
    ///
    /// # Arguments
    /// * `text` - UTF-8 string slice to validate.
    ///
    /// # Returns
    /// `Some(ch)` for the first unmappable Unicode scalar value, or `None` if all
    /// characters in `text` can be losslessly encoded.
    fn find_unmappable_char(&self, text: &str) -> Option<char>;

    /// Checks whether `bytes` contains malformed or truncated code unit sequences.
    ///
    /// Used during strict `dfdl:encodingErrorPolicy="error"` parsing before or alongside
    /// replacement-based decoding. Defaults to `false` for single-byte bijective encodings.
    ///
    /// # Arguments
    /// * `bytes` - Raw encoded bytes to inspect.
    ///
    /// # Returns
    /// `true` if any invalid byte sequence, unpaired surrogate, or truncated multi-byte
    /// unit is present; `false` otherwise.
    fn has_malformed_input(&self, bytes: &[u8]) -> bool {
        // Default: single-byte bijective encodings have no malformed byte sequences.
        let _ = bytes;
        false
    }

    /// Returns the bit width per character code unit for sub-byte encodings.
    ///
    /// # Returns
    /// `Some(bits)` (typically `1..=8`) for sub-byte packed encodings, or `None` for
    /// standard byte-aligned or multi-byte encodings.
    fn char_bits(&self) -> Option<usize> {
        None
    }

    /// Returns the stream stepping unit width in bits (`8` by default).
    ///
    /// Represents the minimum step size (in bits) used by stream positioning and
    /// byte-order unit handling (`16` for UTF-16/UCS-2, `32` for UTF-32, `8` for
    /// single-byte/UTF-8 encodings, and `1` for bit-packed sub-byte encodings).
    /// For the GFD-R-P.240 §33.4 / §33.5 character code-unit width (e.g., `6` or `7` bits
    /// for packed ASCII), use `char_bits()` or `EncodingKind::char_width_bits()`.
    fn unit_bits(&self) -> usize {
        8
    }

    /// Returns the mandatory DFDL text alignment in bits (`8` by default).
    ///
    /// Determines the minimum alignment boundary required before parsing or unparsing text
    /// in this encoding (`1` bit for packed sub-byte encodings, `8` bits for byte-oriented
    /// encodings including UTF-16).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    fn mandatory_alignment_bits(&self) -> usize {
        8
    }

    /// Returns `true` if character byte lengths vary within this encoding (such as UTF-8).
    ///
    /// Fixed-width byte encodings and UTF-16 (counted in 16-bit code units) return `false`
    /// by default.
    fn is_variable_width(&self) -> bool {
        false
    }

    /// Decodes a single integer code unit into a `char` for sub-byte encodings.
    ///
    /// Invalid Unicode scalar values (including values `> u32::MAX`, surrogates, or
    /// code points `> 0x10FFFF`) fall back to `'\u{FFFD}'` per DFDL 1.0 §11.2.
    ///
    /// # Arguments
    /// * `code` - Raw integer code unit extracted from the bit stream.
    fn decode_sub_byte_char(&self, code: u64) -> char {
        self.decode_sub_byte_char_strict(code).unwrap_or('\u{FFFD}')
    }

    /// Strictly decodes an integer code unit in a sub-byte encoding.
    ///
    /// Uses `u32::try_from(code)` so values above `u32::MAX` are rejected without
    /// truncation on 32-bit or 64-bit targets.
    ///
    /// # Arguments
    /// * `code` - Raw integer code unit extracted from the bit stream.
    ///
    /// # Returns
    /// `Some(ch)` if `code` maps to a valid character in the encoding, or `None` if unmapped.
    fn decode_sub_byte_char_strict(&self, code: u64) -> Option<char> {
        u32::try_from(code).ok().and_then(core::char::from_u32)
    }

    /// Strictly maps a Unicode `char` to its integer code unit in a sub-byte encoding.
    ///
    /// # Arguments
    /// * `ch` - Unicode scalar value to encode.
    ///
    /// # Returns
    /// `Some(code)` if `self` is a sub-byte encoding and `ch` is representable, or `None`
    /// otherwise.
    fn strict_sub_byte_code(&self, ch: char) -> Option<u64> {
        // Byte-aligned encodings do not define sub-byte integer codes.
        self.char_bits()?;
        Some(ch as u64)
    }

    /// Returns the fallback code unit emitted for unmappable characters under `replace` policy.
    ///
    /// Defaults to `0`.
    fn sub_byte_replacement_code(&self) -> u64 {
        0
    }

    /// Encodes a `char` into its `(code, bit_width)` pair for sub-byte encodings.
    ///
    /// Uses `strict_sub_byte_code` and falls back to `sub_byte_replacement_code` when `ch`
    /// is outside the encoding repertoire.
    ///
    /// # Arguments
    /// * `ch` - Unicode scalar value to encode.
    ///
    /// # Returns
    /// `Some((code, char_bits))` for sub-byte encodings, or `None` for byte-aligned encodings.
    fn encode_sub_byte_char(&self, ch: char) -> Option<(u64, usize)> {
        // Only sub-byte encodings advertise a `char_bits` width.
        let cb = self.char_bits()?;
        let code = self
            .strict_sub_byte_code(ch)
            .unwrap_or_else(|| self.sub_byte_replacement_code());
        Some((code, cb))
    }
}
