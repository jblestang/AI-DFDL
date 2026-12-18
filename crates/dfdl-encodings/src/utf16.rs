//! UTF-16 character encoding implementation (Big-Endian and Little-Endian).
//!
//! Provides `Utf16Encoding` implementing the `Encoding` trait for `"UTF-16BE"` and
//! `"UTF-16LE"`, together with the shared `utf16_has_malformed` validator. Supports full
//! Unicode scalar encoding/decoding including surrogate pairs (`U+10000..=U+10FFFF`),
//! substitutes U+FFFD (`'\u{FFFD}'`) for unpaired surrogates or trailing odd bytes during
//! replacement-mode decoding, and reports 16-bit code units with 8-bit mandatory alignment.
//!
//! Normative references:
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
//! - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::EncodingResult;
use crate::error::try_push;
use super::traits::Encoding;

/// UTF-16 character encoding handler with configurable byte order (endianness).
///
/// Represents fixed-endian UTF-16 (`UTF-16BE` or `UTF-16LE`) where each code unit is
/// 16 bits (`unit_bits = 16`) and text alignment is byte-aligned (`mandatory_alignment_bits = 8`).
///
/// # Normative References
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Utf16Encoding {
    /// Whether 16-bit code units are serialized in big-endian (`true`) or little-endian (`false`) order.
    pub is_big_endian: bool,
}

impl Utf16Encoding {
    /// Preconfigured UTF-16 Big-Endian (`"UTF-16BE"`) encoding instance.
    pub const BE: Self = Self { is_big_endian: true };
    /// Preconfigured UTF-16 Little-Endian (`"UTF-16LE"`) encoding instance.
    pub const LE: Self = Self { is_big_endian: false };
}

impl Default for Utf16Encoding {
    /// Defaults to big-endian (`Utf16Encoding::BE`, `"UTF-16BE"`) per Unicode/DFDL conventions.
    fn default() -> Self {
        Self::BE
    }
}

/// Decodes raw UTF-16 bytes into a UTF-8 `String` using the specified endianness.
///
/// Complete 2-byte pairs are assembled into `u16` code units and decoded via
/// `char::decode_utf16`, replacing any unpaired surrogate or trailing odd byte with
/// Unicode replacement character U+FFFD (`'\u{FFFD}'`).
///
/// # Arguments
/// * `bytes` - Raw UTF-16 byte slice.
/// * `is_big_endian` - `true` for big-endian byte pairs, `false` for little-endian.
///
/// # Returns
/// Decoded UTF-8 `String`.
///
/// # Errors
/// Returns `DFDLErrorKind::ImplementationLimit` if `try_push` fails while buffering code units.
fn decode_utf16(bytes: &[u8], is_big_endian: bool) -> EncodingResult<String> {
    let mut u16_units = Vec::new();
    let mut i = 0usize;
    // Assemble every complete 2-byte pair into a 16-bit UTF-16 code unit.
    while i.saturating_add(1) < bytes.len() {
        let b1 = *bytes.get(i).unwrap_or(&0) as u16;
        let b2 = *bytes.get(i.saturating_add(1)).unwrap_or(&0) as u16;
        let unit = if is_big_endian {
            (b1 << 8) | b2
        } else {
            (b2 << 8) | b1
        };
        // Propagate allocation limits rather than panicking on oversized inputs.
        try_push(&mut u16_units, unit)?;
        i = i.saturating_add(2);
    }
    let mut out = String::new();
    // Decode code units, pairing valid surrogates and replacing unpaired surrogates with U+FFFD.
    for res in char::decode_utf16(u16_units) {
        let ch = res.unwrap_or('\u{FFFD}');
        out.push(ch);
    }
    // Emit a trailing replacement character if input ended with an incomplete odd byte.
    if i < bytes.len() {
        out.push('\u{FFFD}');
    }
    Ok(out)
}

/// Decodes raw UTF-16 bytes into a `String` while recording starting byte offsets per character.
///
/// Each entry `offsets[k]` is the 0-based byte index in `bytes` where decoded character `k`
/// begins (advancing by 4 bytes for surrogate pairs and 2 bytes for BMP or lone-surrogate
/// replacement characters), followed by a final sentinel equal to `bytes.len()`.
///
/// # Arguments
/// * `bytes` - Raw UTF-16 byte slice.
/// * `is_big_endian` - `true` for big-endian byte pairs, `false` for little-endian.
///
/// # Returns
/// `(text, offsets)` tuple pairing the decoded string with character-start byte offsets.
fn decode_utf16_with_offsets(bytes: &[u8], is_big_endian: bool) -> (String, Vec<usize>) {
    let mut u16_units = Vec::new();
    let mut unit_offsets = Vec::new();
    let mut i = 0usize;
    // Collect each 2-byte UTF-16 code unit alongside its starting byte offset in `bytes`.
    while i.saturating_add(1) < bytes.len() {
        let b1 = *bytes.get(i).unwrap_or(&0) as u16;
        let b2 = *bytes.get(i.saturating_add(1)).unwrap_or(&0) as u16;
        let unit = if is_big_endian {
            (b1 << 8) | b2
        } else {
            (b2 << 8) | b1
        };
        // Stop cleanly if either buffer hits an allocation limit.
        if try_push(&mut u16_units, unit).is_err() || try_push(&mut unit_offsets, i).is_err() {
            break;
        }
        i = i.saturating_add(2);
    }
    let mut out = String::new();
    let mut offsets = Vec::new();
    let mut u16_idx = 0usize;
    // Walk decoded Unicode scalars and advance `u16_idx` by 1 or 2 code units accordingly.
    for res in char::decode_utf16(u16_units.iter().copied()) {
        if let Some(&off) = unit_offsets.get(u16_idx) {
            let _ = try_push(&mut offsets, off);
        }
        // Unpaired surrogates produce U+FFFD (`len_utf16() == 1`), matching 1 consumed unit.
        let ch = res.unwrap_or('\u{FFFD}');
        out.push(ch);
        // Surrogate-pair characters span 2 `u16` code units (`len_utf16() == 2`); others span 1.
        u16_idx = u16_idx.saturating_add(if ch.len_utf16() == 2 { 2 } else { 1 });
    }
    // If an odd trailing byte remains, map the trailing U+FFFD to that byte's offset.
    if i < bytes.len() {
        let _ = try_push(&mut offsets, i);
        out.push('\u{FFFD}');
    }
    // Append the total byte length as the end sentinel for slice-length calculations.
    let _ = try_push(&mut offsets, bytes.len());
    (out, offsets)
}

/// Checks whether a UTF-16 byte slice contains malformed or truncated sequences.
///
/// Returns `true` if `bytes` has an odd length (a trailing half-unit byte) or contains any
/// unpaired high (`0xD800..=0xDBFF`) or low (`0xDC00..=0xDFFF`) UTF-16 surrogate code unit.
///
/// # Arguments
/// * `bytes` - Raw UTF-16 byte slice to validate.
/// * `is_big_endian` - `true` for big-endian byte pairs, `false` for little-endian.
///
/// # Returns
/// `true` if malformed input is detected, `false` if `bytes` decodes cleanly to Unicode scalars.
///
/// # Normative References
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
pub(crate) fn utf16_has_malformed(bytes: &[u8], is_big_endian: bool) -> bool {
    // Odd byte counts leave an incomplete trailing 16-bit code unit.
    if !bytes.len().is_multiple_of(2) {
        return true;
    }
    let (chunks, rem) = bytes.as_chunks::<2>();
    // Defensive check in case of any remainder after 2-byte chunking.
    if !rem.is_empty() {
        return true;
    }
    // Stream 16-bit units in the configured endianness without heap allocation.
    let iter = chunks.iter().map(|chunk| {
        if is_big_endian {
            u16::from_be_bytes(*chunk)
        } else {
            u16::from_le_bytes(*chunk)
        }
    });
    // Any `Err` from `char::decode_utf16` indicates an unpaired surrogate code unit.
    char::decode_utf16(iter).any(|res| res.is_err())
}

impl Encoding for Utf16Encoding {
    /// Returns `"UTF-16BE"` when `is_big_endian` is `true`, or `"UTF-16LE"` when `false`.
    #[inline]
    fn name(&self) -> &str {
        if self.is_big_endian {
            "UTF-16BE"
        } else {
            "UTF-16LE"
        }
    }

    /// Decodes UTF-16 wire bytes into a UTF-8 `String` (replacing malformed units with U+FFFD).
    ///
    /// # Arguments
    /// * `bytes` - Raw UTF-16 byte slice.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if intermediate code-unit allocation fails.
    #[inline]
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        decode_utf16(bytes, self.is_big_endian)
    }

    /// Decodes UTF-16 wire bytes along with 0-based starting byte offsets per character.
    ///
    /// # Arguments
    /// * `bytes` - Raw UTF-16 byte slice.
    ///
    /// # Returns
    /// `(text, offsets)` with one offset per decoded scalar plus trailing `bytes.len()`.
    #[inline]
    fn decode_text_bytes_with_offsets(&self, bytes: &[u8]) -> (String, Vec<usize>) {
        decode_utf16_with_offsets(bytes, self.is_big_endian)
    }

    /// Encodes a UTF-8 string into UTF-16 bytes in the configured endianness.
    ///
    /// Uses `str::encode_utf16` so supplementary Unicode scalars (`> U+FFFF`) automatically
    /// emit high/low surrogate pairs.
    ///
    /// # Arguments
    /// * `text` - UTF-8 string slice to serialize.
    ///
    /// # Returns
    /// Byte vector of `2`-byte UTF-16 code units.
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for u in text.encode_utf16() {
            // Split each 16-bit code unit according to `is_big_endian`.
            if self.is_big_endian {
                out.push((u >> 8) as u8);
                out.push((u & 0xFF) as u8);
            } else {
                out.push((u & 0xFF) as u8);
                out.push((u >> 8) as u8);
            }
        }
        out
    }

    /// Returns `true` if `bytes` contains an odd trailing byte or unpaired UTF-16 surrogates.
    ///
    /// # Arguments
    /// * `bytes` - Raw UTF-16 byte slice to check under `dfdl:encodingErrorPolicy="error"`.
    #[inline]
    fn has_malformed_input(&self, bytes: &[u8]) -> bool {
        utf16_has_malformed(bytes, self.is_big_endian)
    }

    /// Always returns `None` because UTF-16 encodes every valid Unicode scalar (`char`).
    #[inline]
    fn find_unmappable_char(&self, _text: &str) -> Option<char> {
        None
    }

    /// Returns `16` bits per UTF-16 code unit.
    #[inline]
    fn unit_bits(&self) -> usize {
        16
    }

    /// Returns `8` bits as the mandatory DFDL text alignment for UTF-16 byte streams.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        8
    }
}
