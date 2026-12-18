//! UTF-8 character encoding implementation.
//!
//! # Architecture Role
//! Implements the `Encoding` trait for variable-width UTF-8 text in a `no_std + alloc` context
//! within `dfdl-core`, supporting both fast validated decoding and byte-offset-aware lossy
//! recovery.
//!
//! # Key Invariants
//! - UTF-8 is variable-width (1 to 4 bytes per Unicode scalar value) with an `8`-bit unit width
//!   and `8`-bit mandatory byte alignment.
//! - Every Rust `&str` is already valid UTF-8, so encoding is zero-error and lossless for all
//!   Unicode scalar values (`find_unmappable_char` always returns `None`).
//! - Under `encodingErrorPolicy="replace"`, each malformed byte sequence emits one `U+FFFD`
//!   (`'\u{FFFD}'`), including collapsing an overlong 2-byte `0xC0..=0xC1` lead byte plus its
//!   following continuation byte (`0x80..=0xBF`) into a single replacement character.
//!
//! # Normative References
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Character encodings and `dfdl:encoding`)
//! - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (Encoding properties and variable-width UTF-8)
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Encoding error policy: `replace` vs `error`)
//! - [DFDL 1.0 §11.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570136) (Malformed sequence substitution with `U+FFFD`)
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Mandatory alignment and unit width)
//! - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Byte-aligned text elements)

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::EncodingResult;
use super::traits::Encoding;

/// UTF-8 character encoding handler.
///
/// Stateless unit struct implementing `Encoding` for `"UTF-8"`. Decoding supports lossless
/// fast-path validation as well as `U+FFFD` replacement with per-character byte offset tracking.
///
/// # Normative References
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Utf8Encoding;

/// Decodes UTF-8 replacing each malformed sequence with `U+FFFD` (`encodingErrorPolicy="replace"`).
///
/// Scans `bytes` incrementally using `core::str::from_utf8`, emitting valid slices verbatim and
/// substituting one `U+FFFD` per invalid subsequence. Overlong 2-byte sequences starting with
/// `0xC0` or `0xC1` followed by a continuation byte (`0x80..=0xBF`) are collapsed into a single
/// `U+FFFD` rather than two separate replacements to match DFDL/ICU/Java replacement behavior.
///
/// # Arguments
/// * `bytes` - Raw byte slice to decode using 0-based byte indexing.
///
/// # Returns
/// A tuple `(text, offsets)` where `offsets.len() == text.chars().count() + 1`. Each entry
/// `offsets[k]` is the 0-based starting byte index in `bytes` of character `k` (whether valid
/// or `U+FFFD`), and the final sentinel entry equals `bytes.len()`.
///
/// # Normative References
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
/// - [DFDL 1.0 §11.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570136)
#[must_use]
pub fn utf8_lossy_with_offsets(bytes: &[u8]) -> (String, Vec<usize>) {
    let mut text = String::new();
    let mut offsets = Vec::new();
    let mut pos = 0usize;
    // Scan remaining input slices until `pos` reaches `bytes.len()`.
    while let Some(rest) = bytes.get(pos..).filter(|r| !r.is_empty()) {
        // Split `rest` into a valid UTF-8 prefix and the byte length of any trailing error.
        let (valid, bad) = match core::str::from_utf8(rest) {
            Ok(s) => (s, 0),
            Err(e) => {
                let valid_len = e.valid_up_to();
                let valid = core::str::from_utf8(rest.get(..valid_len).unwrap_or_default())
                    .unwrap_or_default();
                // Truncated sequence at EOF has `error_len() == None`; consume all remaining bytes.
                let mut bad = e.error_len().unwrap_or(rest.len().saturating_sub(valid_len));
                // Collapse overlong 2-byte sequences (0xC0..=0xC1 + continuation byte) into one U+FFFD.
                if bad == 1 {
                    let rem = rest.get(valid_len..).unwrap_or_default();
                    if rem.len() >= 2
                        && matches!(rem.first().copied(), Some(0xC0 | 0xC1))
                        && rem.get(1).copied().is_some_and(|b| (b & 0xC0) == 0x80)
                    {
                        bad = 2;
                    }
                }
                (valid, bad)
            }
        };
        // Emit each valid character along with its 0-based byte offset in `bytes`.
        for (i, c) in valid.char_indices() {
            offsets.push(pos.saturating_add(i));
            text.push(c);
        }
        pos = pos.saturating_add(valid.len());
        // If a malformed sequence immediately follows, emit one U+FFFD and advance past `bad`.
        if bad > 0 {
            offsets.push(pos);
            text.push('\u{FFFD}');
            pos = pos.saturating_add(bad);
        }
    }
    // Append total byte length as the end-of-stream sentinel offset.
    offsets.push(bytes.len());
    (text, offsets)
}

impl Encoding for Utf8Encoding {
    /// Returns the canonical encoding name `"UTF-8"`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
    #[inline]
    fn name(&self) -> &str {
        "UTF-8"
    }

    /// Decodes UTF-8 bytes into a `String`, falling back to `U+FFFD` replacement on invalid input.
    ///
    /// # Arguments
    /// * `bytes` - Raw byte slice to decode.
    ///
    /// # Returns
    /// `Ok(String)` containing the valid UTF-8 text or lossy replacement output.
    ///
    /// # Errors
    /// Never returns `Err` directly; strict error reporting uses `has_malformed_input`.
    #[inline]
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        // Fast path: copy directly when the entire slice is already valid UTF-8.
        if let Ok(valid) = core::str::from_utf8(bytes) {
            Ok(String::from(valid))
        } else {
            // Fallback path: replace each malformed sequence with U+FFFD.
            Ok(utf8_lossy_with_offsets(bytes).0)
        }
    }

    /// Decodes UTF-8 bytes via `utf8_lossy_with_offsets`, returning text and 0-based byte offsets.
    ///
    /// # Arguments
    /// * `bytes` - Raw byte slice to decode.
    ///
    /// # Returns
    /// `(String, Vec<usize>)` with one starting byte offset per character plus `bytes.len()`.
    #[inline]
    fn decode_text_bytes_with_offsets(&self, bytes: &[u8]) -> (String, Vec<usize>) {
        utf8_lossy_with_offsets(bytes)
    }

    /// Encodes a Rust `&str` directly as UTF-8 bytes (zero-conversion copy).
    ///
    /// # Arguments
    /// * `text` - Valid UTF-8 Rust string slice.
    ///
    /// # Returns
    /// `Vec<u8>` containing the UTF-8 byte representation of `text`.
    #[inline]
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        text.as_bytes().to_vec()
    }

    /// Always returns `None` because UTF-8 can represent every Unicode scalar value (`char`).
    #[inline]
    fn find_unmappable_char(&self, _text: &str) -> Option<char> {
        None
    }

    /// Returns `true` if `bytes` is not valid UTF-8 according to `core::str::from_utf8`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    #[inline]
    fn has_malformed_input(&self, bytes: &[u8]) -> bool {
        core::str::from_utf8(bytes).is_err()
    }

    /// Returns `true` because UTF-8 encodes characters using 1 to 4 bytes per scalar value.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
    #[inline]
    fn is_variable_width(&self) -> bool {
        true
    }

    /// Returns `8`, the 1-byte code-unit width of UTF-8 in bits.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
    #[inline]
    fn unit_bits(&self) -> usize {
        8
    }

    /// Returns `8`, the mandatory byte alignment in bits required by DFDL for UTF-8 text.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146)
    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        8
    }
}

/// Unit tests for UTF-8 lossy decoding and byte-offset tracking.
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies that an overlong 2-byte `0xC0 0xA0` sequence collapses into one `U+FFFD` at offset `0`.
    #[test]
    fn test_utf8_overlong_two_byte_single_replacement() {
        // Arrange & Act: decode overlong 2-byte sequence [0xC0, 0xA0] followed by ASCII 'b'.
        let (text, offsets) = utf8_lossy_with_offsets(&[0xC0, 0xA0, b'b']);
        // Assert: single U+FFFD at byte 0, 'b' at byte 2, and sentinel length 3.
        assert_eq!(text, "\u{FFFD}b");
        assert_eq!(offsets, alloc::vec![0, 2, 3]);
    }
}
