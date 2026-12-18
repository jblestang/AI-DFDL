//! UTF-32 character encoding implementation (Big-Endian and Little-Endian).
//!
//! # Architecture Role
//! Implements the `Encoding` trait for fixed-width 32-bit Unicode Transformation Format
//! (`UTF-32BE` and `UTF-32LE`) in a `no_std + alloc` environment within `dfdl-core`.
//!
//! # Key Invariants
//! - Each character code unit occupies exactly 4 bytes (32 bits), requiring `8`-bit mandatory
//!   byte alignment per DFDL character-encoding rules.
//! - Every Rust `char` (Unicode scalar value in `0x0000..=0xD7FF` or `0xE000..=0x10FFFF`) maps
//!   losslessly to and from a 4-byte UTF-32 code unit.
//! - Under replacement decoding (`encodingErrorPolicy="replace"`), invalid 4-byte code points
//!   (UTF-16 surrogates `0xD800..=0xDFFF` or values `> 0x10FFFF`) and any trailing incomplete
//!   1-to-3-byte tail are replaced by U+FFFD (`'\u{FFFD}'`).
//!
//! # Normative References
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Character encodings and `dfdl:encoding`)
//! - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (Encoding names and fixed/variable width properties)
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Encoding error policy: `replace` vs `error`)
//! - [DFDL 1.0 §11.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570136) (Malformed input and replacement character handling)
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Mandatory alignment and unit width for encodings)
//! - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Alignment units and byte-aligned text elements)

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::EncodingResult;
use crate::error::try_push;
use super::traits::Encoding;

/// UTF-32 character encoding handler with configurable endianness.
///
/// Represents either `UTF-32BE` (`is_big_endian = true`) or `UTF-32LE` (`is_big_endian = false`).
/// UTF-32 is a fixed-width 32-bit encoding where each Unicode scalar value is stored in 4 bytes.
///
/// # Normative References
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Utf32Encoding {
    /// Whether multi-byte code units are encoded in big-endian byte order.
    ///
    /// When `true`, the most significant byte comes first (`UTF-32BE`); when `false`, the
    /// least significant byte comes first (`UTF-32LE`).
    pub is_big_endian: bool,
}

impl Utf32Encoding {
    /// Canonical `UTF-32BE` (Big-Endian) encoding instance (`is_big_endian = true`).
    pub const BE: Self = Self { is_big_endian: true };
    /// Canonical `UTF-32LE` (Little-Endian) encoding instance (`is_big_endian = false`).
    pub const LE: Self = Self { is_big_endian: false };
}

impl Default for Utf32Encoding {
    /// Returns the default UTF-32 encoding (`Utf32Encoding::BE`), matching big-endian network order.
    fn default() -> Self {
        Self::BE
    }
}

/// Decodes raw UTF-32 bytes into a `String`, substituting `U+FFFD` for malformed units.
///
/// Reads complete 4-byte code units in the requested byte order and maps each value via
/// `char::from_u32`. Surrogate code points (`0xD800..=0xDFFF`), out-of-range values
/// (`> 0x10FFFF`), and a trailing incomplete 1-to-3-byte tail each emit a single `U+FFFD`.
///
/// # Arguments
/// * `bytes` - Raw input byte slice in UTF-32 representation (0-based byte indexing).
/// * `is_big_endian` - `true` for `UTF-32BE`, `false` for `UTF-32LE`.
///
/// # Returns
/// `Ok(String)` containing the decoded Unicode text with replacement characters applied.
///
/// # Errors
/// Never returns `Err` directly; decoding follows `encodingErrorPolicy="replace"`, while
/// strict callers inspect `utf32_has_malformed` beforehand.
///
/// # Normative References
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
/// - [DFDL 1.0 §11.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570136)
fn decode_utf32(bytes: &[u8], is_big_endian: bool) -> EncodingResult<String> {
    let mut out = String::new();
    let mut i = 0usize;
    // Process every complete 4-byte code unit without overflowing `i + 3`.
    while i.saturating_add(3) < bytes.len() {
        let b0 = *bytes.get(i).unwrap_or(&0) as u32;
        let b1 = *bytes.get(i.saturating_add(1)).unwrap_or(&0) as u32;
        let b2 = *bytes.get(i.saturating_add(2)).unwrap_or(&0) as u32;
        let b3 = *bytes.get(i.saturating_add(3)).unwrap_or(&0) as u32;
        // Assemble the 32-bit code point according to the configured byte order.
        let code_point = if is_big_endian {
            (b0 << 24) | (b1 << 16) | (b2 << 8) | b3
        } else {
            (b3 << 24) | (b2 << 16) | (b1 << 8) | b0
        };
        // Substitute U+FFFD for surrogates (0xD800..=0xDFFF) or code points > 0x10FFFF.
        let ch = char::from_u32(code_point).unwrap_or('\u{FFFD}');
        out.push(ch);
        i = i.saturating_add(4);
    }
    // Any trailing 1..=3 leftover bytes form an incomplete code unit; emit one U+FFFD.
    if i < bytes.len() {
        out.push('\u{FFFD}');
    }
    Ok(out)
}

/// Decodes raw UTF-32 bytes into `(String, Vec<usize>)` tracking per-character byte offsets.
///
/// Mirrors `decode_utf32` while recording the 0-based starting byte index in `bytes` for each
/// emitted `char` (including any `U+FFFD` replacement), followed by a final sentinel entry
/// equal to `bytes.len()`.
///
/// # Arguments
/// * `bytes` - Raw input byte slice in UTF-32 representation (0-based byte indexing).
/// * `is_big_endian` - `true` for `UTF-32BE`, `false` for `UTF-32LE`.
///
/// # Returns
/// A tuple `(text, offsets)` where `offsets.len() == text.chars().count() + 1` (assuming
/// allocation succeeds via `try_push`), `offsets[k]` is the byte offset of the `k`-th
/// character, and the final entry equals `bytes.len()`.
///
/// # Normative References
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
/// - [DFDL 1.0 §11.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570136)
fn decode_utf32_with_offsets(bytes: &[u8], is_big_endian: bool) -> (String, Vec<usize>) {
    let mut out = String::new();
    let mut offsets = Vec::new();
    let mut i = 0usize;
    // Iterate over full 4-byte code units using saturating arithmetic for bounds safety.
    while i.saturating_add(3) < bytes.len() {
        let b0 = *bytes.get(i).unwrap_or(&0) as u32;
        let b1 = *bytes.get(i.saturating_add(1)).unwrap_or(&0) as u32;
        let b2 = *bytes.get(i.saturating_add(2)).unwrap_or(&0) as u32;
        let b3 = *bytes.get(i.saturating_add(3)).unwrap_or(&0) as u32;
        // Reconstruct the 32-bit scalar candidate respecting BE or LE byte ordering.
        let code_point = if is_big_endian {
            (b0 << 24) | (b1 << 16) | (b2 << 8) | b3
        } else {
            (b3 << 24) | (b2 << 16) | (b1 << 8) | b0
        };
        // Map invalid scalar values (surrogates or values > 0x10FFFF) to U+FFFD.
        let ch = char::from_u32(code_point).unwrap_or('\u{FFFD}');
        // Record the 0-based starting byte offset before advancing by 4 bytes.
        let _ = try_push(&mut offsets, i);
        out.push(ch);
        i = i.saturating_add(4);
    }
    // Emit a single U+FFFD and its starting byte offset for any truncated trailing unit.
    if i < bytes.len() {
        let _ = try_push(&mut offsets, i);
        out.push('\u{FFFD}');
    }
    // Append the total byte length as the end-of-stream sentinel offset.
    let _ = try_push(&mut offsets, bytes.len());
    (out, offsets)
}

/// Checks whether `bytes` contains any malformed UTF-32 data under strict validation.
///
/// Used by `encodingErrorPolicy="error"` handling to detect invalid byte streams before or
/// alongside decoding. Input is malformed if `bytes.len()` is not a multiple of 4, or if any
/// 4-byte code unit decodes to a surrogate (`0xD800..=0xDFFF`) or value `> 0x10FFFF`.
///
/// # Arguments
/// * `bytes` - Raw input byte slice to validate.
/// * `is_big_endian` - `true` for `UTF-32BE`, `false` for `UTF-32LE`.
///
/// # Returns
/// `true` if `bytes` has a trailing partial unit or any non-scalar 32-bit code point;
/// `false` when every 4-byte unit represents a valid Unicode scalar value.
///
/// # Normative References
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
/// - [DFDL 1.0 §11.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570136)
pub(crate) fn utf32_has_malformed(bytes: &[u8], is_big_endian: bool) -> bool {
    // A valid UTF-32 byte stream must consist of whole 4-byte (32-bit) code units.
    if !bytes.len().is_multiple_of(4) {
        return true;
    }
    let (chunks, rem) = bytes.as_chunks::<4>();
    // Defensive guard ensuring no remainder bytes exist outside 4-byte chunks.
    if !rem.is_empty() {
        return true;
    }
    // Reject any 4-byte chunk whose code point fails `char::from_u32` scalar validation.
    chunks.iter().any(|chunk| {
        let cp = if is_big_endian {
            u32::from_be_bytes(*chunk)
        } else {
            u32::from_le_bytes(*chunk)
        };
        char::from_u32(cp).is_none()
    })
}

impl Encoding for Utf32Encoding {
    /// Returns the IANA-aligned DFDL encoding name (`"UTF-32BE"` or `"UTF-32LE"`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
    #[inline]
    fn name(&self) -> &str {
        if self.is_big_endian {
            "UTF-32BE"
        } else {
            "UTF-32LE"
        }
    }

    /// Decodes UTF-32 bytes into a `String` using `U+FFFD` replacement on malformed units.
    ///
    /// # Arguments
    /// * `bytes` - Raw UTF-32 byte slice to decode.
    ///
    /// # Returns
    /// `Ok(String)` with decoded characters.
    #[inline]
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        decode_utf32(bytes, self.is_big_endian)
    }

    /// Decodes UTF-32 bytes and returns per-character 0-based byte offsets plus `bytes.len()`.
    ///
    /// # Arguments
    /// * `bytes` - Raw UTF-32 byte slice to decode.
    ///
    /// # Returns
    /// `(String, Vec<usize>)` mapping each decoded character index to its starting byte offset.
    #[inline]
    fn decode_text_bytes_with_offsets(&self, bytes: &[u8]) -> (String, Vec<usize>) {
        decode_utf32_with_offsets(bytes, self.is_big_endian)
    }

    /// Serializes a Unicode `&str` into 4-byte UTF-32 code units in the configured endianness.
    ///
    /// Every Rust `char` is already a valid Unicode scalar value, so encoding is lossless and
    /// requires no replacement characters.
    ///
    /// # Arguments
    /// * `text` - Input UTF-8 Rust string slice to encode.
    ///
    /// # Returns
    /// `Vec<u8>` of length `text.chars().count() * 4`.
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for c in text.chars() {
            let u = c as u32;
            // Emit 4 bytes per scalar value in big-endian or little-endian order.
            if self.is_big_endian {
                out.push((u >> 24) as u8);
                out.push((u >> 16) as u8);
                out.push((u >> 8) as u8);
                out.push((u & 0xFF) as u8);
            } else {
                out.push((u & 0xFF) as u8);
                out.push((u >> 8) as u8);
                out.push((u >> 16) as u8);
                out.push((u >> 24) as u8);
            }
        }
        out
    }

    /// Returns `true` if `bytes` has a non-multiple-of-4 length or invalid scalar values.
    #[inline]
    fn has_malformed_input(&self, bytes: &[u8]) -> bool {
        utf32_has_malformed(bytes, self.is_big_endian)
    }

    /// Always returns `None` because UTF-32 encodes every Unicode scalar value (`char`).
    #[inline]
    fn find_unmappable_char(&self, _text: &str) -> Option<char> {
        None
    }

    /// Returns `32`, the fixed code-unit width of UTF-32 in bits.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
    #[inline]
    fn unit_bits(&self) -> usize {
        32
    }

    /// Returns `8`, the mandatory byte alignment in bits required by DFDL for UTF-32 text.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146)
    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        8
    }
}

/// Unit tests for UTF-32 decoding, offset tracking, and malformed-input edge cases.
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies that trailing incomplete bytes emit a single `U+FFFD` and track offsets `[0, 4, 6]`.
    #[test]
    fn test_utf32_trailing_incomplete_bytes_emit_replacement() {
        // Arrange: one valid UTF-32BE '2' (4 bytes) followed by 2 truncated trailing bytes.
        let input = [0x00, 0x00, 0x00, 0x32, 0xAA, 0x55];
        // Act: decode without offsets under replacement policy.
        let decoded = Utf32Encoding::BE.decode_text_bytes(&input).ok();
        // Assert: decoded string contains '2' plus one replacement character.
        assert_eq!(decoded.as_deref(), Some("2\u{FFFD}"));

        // Act: decode with per-character byte offsets.
        let (with_off, offsets) = Utf32Encoding::BE.decode_text_bytes_with_offsets(&input);
        // Assert: offsets start at 0 ('2'), 4 (trailing incomplete unit), and end at 6 (input len).
        assert_eq!(with_off, "2\u{FFFD}");
        assert_eq!(offsets, alloc::vec![0, 4, 6]);
    }
}
