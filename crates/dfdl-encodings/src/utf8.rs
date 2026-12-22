//! UTF-8 character encoding implementation.
//!
//! # Architecture Role
//! Implements the `Encoding` trait for variable-width UTF-8 text in a `no_std + alloc` context
//! within `dfdl-encodings`, supporting both fast validated decoding and byte-offset-aware lossy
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
//! # Normative References (GFD-R-P.240)
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) — Common Content and Framing Properties (`dfdl:encoding`)
//! - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) — Unicode Byte Order Mark (BOM) (no stripping)
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) — Character Encoding and Decoding Errors (`replace` vs `error`)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Aligned Data & Mandatory Text Alignment

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use super::traits::Encoding;
use crate::error::{
    try_extend_from_slice, try_push, try_push_char, try_reserve_string, EncodingResult,
};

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

/// Returns `true` if `byte` is a UTF-8 continuation byte (`0x80..=0xBF`, bit pattern `10xxxxxx`).
#[inline]
#[must_use]
pub const fn utf8_is_continuation(byte: u8) -> bool {
    (byte & 0xC0) == 0x80
}

/// Returns the expected UTF-8 sequence length (`1..=4` bytes) for leading byte `lead`.
///
/// Includes `0xC0..=0xC1` as `2` to match Apache Daffodil's 2-byte overlong collapse
/// (`PatternTests.tdml::lengthPatternEncodingErrorReplace`). Stray continuation bytes
/// (`0x80..=0xBF`) and invalid leading bytes (`0xF5..=0xFF`) return `1`.
#[inline]
#[must_use]
pub const fn utf8_sequence_len(lead: u8) -> usize {
    match lead {
        0x00..=0x7F => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF4 => 4,
        _ => 1,
    }
}

/// Returns `true` if `byte` is a valid UTF-8 continuation byte at 0-based continuation index
/// `cont_index` following `lead`, enforcing RFC 3629 maximal-subpart narrowing on `cont_index == 0`.
///
/// Rejects overlong `0xE0` sequences (`< 0xA0`), UTF-16 surrogate halves after `0xED` (`> 0x9F`),
/// overlong `0xF0` sequences (`< 0x90`), and code points above `U+10FFFF` after `0xF4` (`> 0x8F`).
/// For `0xC0 | 0xC1`, accepts `0x80..=0xBF` so callers collapse them as 2-byte malformed subparts.
#[inline]
#[must_use]
pub const fn utf8_is_valid_continuation(lead: u8, cont_index: usize, byte: u8) -> bool {
    if cont_index == 0 {
        match lead {
            0xE0 => matches!(byte, 0xA0..=0xBF),
            0xED => matches!(byte, 0x80..=0x9F),
            0xF0 => matches!(byte, 0x90..=0xBF),
            0xF4 => matches!(byte, 0x80..=0x8F),
            _ => utf8_is_continuation(byte),
        }
    } else {
        utf8_is_continuation(byte)
    }
}

/// Decodes UTF-8 replacing each malformed sequence with `U+FFFD` fallibly (`encodingErrorPolicy="replace"`).
fn decode_utf8_lossy(bytes: &[u8]) -> EncodingResult<String> {
    let mut text = String::new();
    let mut pos = 0usize;
    while let Some(rest) = bytes.get(pos..).filter(|r| !r.is_empty()) {
        let (valid, bad) = match core::str::from_utf8(rest) {
            Ok(s) => (s, 0),
            Err(e) => {
                let valid_len = e.valid_up_to();
                let valid = core::str::from_utf8(rest.get(..valid_len).unwrap_or_default())
                    .unwrap_or_default();
                let mut bad = e
                    .error_len()
                    .unwrap_or(rest.len().saturating_sub(valid_len));
                if bad == 1 {
                    let rem = rest.get(valid_len..).unwrap_or_default();
                    if rem.len() >= 2
                        && matches!(rem.first().copied(), Some(0xC0 | 0xC1))
                        && rem.get(1).copied().is_some_and(utf8_is_continuation)
                    {
                        bad = 2;
                    }
                }
                (valid, bad)
            }
        };
        if !valid.is_empty() {
            try_reserve_string(&mut text, valid.len())?;
            text.push_str(valid);
            pos = pos.saturating_add(valid.len());
        }
        if bad > 0 {
            try_push_char(&mut text, '\u{FFFD}')?;
            pos = pos.saturating_add(bad);
        }
    }
    Ok(text)
}

/// Decodes UTF-8 replacing each malformed sequence with `U+FFFD` (`encodingErrorPolicy="replace"`).
///
/// On OOM, stops cleanly keeping `offsets` aligned with decoded characters.
///
/// # Normative References
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
#[must_use]
pub fn utf8_lossy_with_offsets(bytes: &[u8]) -> (String, Vec<usize>) {
    let mut text = String::new();
    let mut offsets = Vec::new();
    let mut pos = 0usize;
    let mut oom = false;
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
                let mut bad = e
                    .error_len()
                    .unwrap_or(rest.len().saturating_sub(valid_len));
                // Collapse overlong 2-byte sequences (0xC0..=0xC1 + continuation byte) into one U+FFFD
                // for Apache Daffodil TDML compatibility (`PatternTests.tdml::lengthPatternEncodingErrorReplace`).
                if bad == 1 {
                    let rem = rest.get(valid_len..).unwrap_or_default();
                    if rem.len() >= 2
                        && matches!(rem.first().copied(), Some(0xC0 | 0xC1))
                        && rem.get(1).copied().is_some_and(utf8_is_continuation)
                    {
                        bad = 2;
                    }
                }
                (valid, bad)
            }
        };
        // Emit each valid character along with its 0-based byte offset in `bytes`.
        for (i, c) in valid.char_indices() {
            if try_push(&mut offsets, pos.saturating_add(i)).is_err()
                || try_push_char(&mut text, c).is_err()
            {
                if offsets.len() > text.chars().count() {
                    offsets.pop();
                }
                oom = true;
                break;
            }
        }
        if oom {
            break;
        }
        pos = pos.saturating_add(valid.len());
        // If a malformed sequence immediately follows, emit one U+FFFD and advance past `bad`.
        if bad > 0 {
            if try_push(&mut offsets, pos).is_err() || try_push_char(&mut text, '\u{FFFD}').is_err()
            {
                if offsets.len() > text.chars().count() {
                    offsets.pop();
                }
                oom = true;
                break;
            }
            pos = pos.saturating_add(bad);
        }
    }
    if !oom {
        // Append total byte length as the end-of-stream sentinel offset.
        let _ = try_push(&mut offsets, bytes.len());
    }
    (text, offsets)
}

impl Encoding for Utf8Encoding {
    /// Returns the canonical encoding name `"UTF-8"`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
    #[inline]
    fn name(&self) -> &str {
        "UTF-8"
    }

    /// Decodes UTF-8 bytes into a `String`, falling back to `U+FFFD` replacement on invalid input.
    ///
    /// # Errors
    /// Returns [`EncodingError::AllocationFailed`](crate::EncodingError::AllocationFailed) on OOM;
    /// strict error reporting uses `has_malformed_input`.
    #[inline]
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        // Fast path: reserve fallibly and copy directly when the entire slice is valid UTF-8.
        if let Ok(valid) = core::str::from_utf8(bytes) {
            let mut out = String::new();
            try_reserve_string(&mut out, valid.len())?;
            out.push_str(valid);
            Ok(out)
        } else {
            // Fallback path: replace each malformed sequence with U+FFFD fallibly.
            decode_utf8_lossy(bytes)
        }
    }

    /// Decodes UTF-8 bytes via `utf8_lossy_with_offsets`, returning text and 0-based byte offsets.
    #[inline]
    fn decode_text_bytes_with_offsets(&self, bytes: &[u8]) -> (String, Vec<usize>) {
        utf8_lossy_with_offsets(bytes)
    }

    /// Encodes a Rust `&str` directly as UTF-8 bytes using fallible reservation.
    #[inline]
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        let _ = try_extend_from_slice(&mut out, text.as_bytes());
        out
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
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
    #[inline]
    fn is_variable_width(&self) -> bool {
        true
    }

    /// Returns `8`, the 1-byte code-unit width of UTF-8 in bits.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
    #[inline]
    fn unit_bits(&self) -> usize {
        8
    }

    /// Returns `8`, the mandatory byte alignment in bits required by DFDL for UTF-8 text.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        8
    }
}

/// Unit tests for UTF-8 lossy decoding and byte-offset tracking.
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies that an overlong 2-byte `0xC0 0xA0` sequence collapses into one `U+FFFD` at offset `0`
    /// for Apache Daffodil TDML compatibility (`PatternTests.tdml::lengthPatternEncodingErrorReplace`).
    #[test]
    fn test_utf8_overlong_two_byte_single_replacement() {
        // Arrange & Act: decode overlong 2-byte sequence [0xC0, 0xA0] followed by ASCII 'b'.
        let (text, offsets) = utf8_lossy_with_offsets(&[0xC0, 0xA0, b'b']);
        // Assert: collapsed single U+FFFD at offset 0, then 'b' at 2, sentinel 3.
        assert_eq!(text, "\u{FFFD}b");
        assert_eq!(offsets, alloc::vec![0, 2, 3]);
    }

    /// Verifies centralized UTF-8 lead-byte length and RFC 3629 maximal-subpart continuation helpers.
    #[test]
    fn test_utf8_framing_helpers() {
        assert!(!utf8_is_continuation(0x7F));
        assert!(utf8_is_continuation(0x80));
        assert!(utf8_is_continuation(0xBF));
        assert!(!utf8_is_continuation(0xC0));

        assert_eq!(utf8_sequence_len(0x41), 1);
        assert_eq!(utf8_sequence_len(0x80), 1);
        assert_eq!(utf8_sequence_len(0xC0), 2);
        assert_eq!(utf8_sequence_len(0xDF), 2);
        assert_eq!(utf8_sequence_len(0xE0), 3);
        assert_eq!(utf8_sequence_len(0xF0), 4);
        assert_eq!(utf8_sequence_len(0xF4), 4);
        assert_eq!(utf8_sequence_len(0xF5), 1);
        assert_eq!(utf8_sequence_len(0xFF), 1);

        assert!(utf8_is_valid_continuation(0xE0, 0, 0xA0));
        assert!(!utf8_is_valid_continuation(0xE0, 0, 0x9F));
        assert!(utf8_is_valid_continuation(0xED, 0, 0x9F));
        assert!(!utf8_is_valid_continuation(0xED, 0, 0xA0));
        assert!(utf8_is_valid_continuation(0xF0, 0, 0x90));
        assert!(!utf8_is_valid_continuation(0xF0, 0, 0x8F));
        assert!(utf8_is_valid_continuation(0xF4, 0, 0x8F));
        assert!(!utf8_is_valid_continuation(0xF4, 0, 0x90));
        assert!(utf8_is_valid_continuation(0xE0, 1, 0x80));
        assert!(!utf8_is_valid_continuation(0xE0, 1, 0x41));
        assert!(utf8_is_valid_continuation(0xC0, 0, 0xA0));
    }
}
