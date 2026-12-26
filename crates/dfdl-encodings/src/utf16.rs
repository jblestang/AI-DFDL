//! UTF-16 character encoding implementation (Big-Endian and Little-Endian).
//!
//! Provides `Utf16Encoding` implementing the `Encoding` trait for `"UTF-16BE"` and
//! `"UTF-16LE"`, together with the shared `utf16_has_malformed` validator. Supports full
//! Unicode scalar encoding/decoding including surrogate pairs (`U+10000..=U+10FFFF`),
//! substitutes U+FFFD (`'\u{FFFD}'`) for unpaired surrogates or trailing odd bytes during
//! replacement-mode decoding, and reports 16-bit code units with 8-bit mandatory alignment.
//!
//! Normative references (GFD-R-P.240):
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) — Common Content and Framing Properties (`dfdl:encoding`, `dfdl:utf16Width`)
//! - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) — Unicode Byte Order Mark (BOM) (no stripping)
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) — Character Encoding and Decoding Errors (`utf16Width="fixed"` non-errors)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Aligned Data & Mandatory Text Alignment

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use super::traits::Encoding;
use crate::error::{
    try_extend_from_slice, try_push, try_push_char, try_reserve_vec, EncodingError, EncodingResult,
};
use crate::EncodingKind;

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
    pub const BE: Self = Self {
        is_big_endian: true,
    };
    /// Preconfigured UTF-16 Little-Endian (`"UTF-16LE"`) encoding instance.
    pub const LE: Self = Self {
        is_big_endian: false,
    };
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
/// Returns [`EncodingError::AllocationFailed`](crate::EncodingError::AllocationFailed) if
/// `try_push` or `try_push_char` fails while buffering code units or output text.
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
    // Note: Rust `String`/`char` cannot represent lone UTF-16 surrogates (`0xD800..=0xDFFF`).
    for res in char::decode_utf16(u16_units) {
        let ch = res.unwrap_or('\u{FFFD}');
        try_push_char(&mut out, ch)?;
    }
    // Emit a trailing replacement character if input ended with an incomplete odd byte.
    if i < bytes.len() {
        try_push_char(&mut out, '\u{FFFD}')?;
    }
    Ok(out)
}

/// Decodes raw UTF-16 bytes into a `String` while recording starting byte offsets per character.
///
/// Each entry `offsets[k]` is the 0-based byte index in `bytes` where decoded character `k`
/// begins (advancing by 4 bytes for surrogate pairs and 2 bytes for BMP or lone-surrogate
/// replacement characters), followed by a final sentinel equal to `bytes.len()`.
/// On OOM, stops cleanly without emitting a spurious trailing `U+FFFD`.
fn decode_utf16_with_offsets(bytes: &[u8], is_big_endian: bool) -> (String, Vec<usize>) {
    let mut u16_units = Vec::new();
    let mut unit_offsets = Vec::new();
    let mut i = 0usize;
    let mut oom = false;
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
            oom = true;
            break;
        }
        i = i.saturating_add(2);
    }
    let mut out = String::new();
    let mut offsets = Vec::new();
    let mut u16_idx = 0usize;
    // Walk decoded Unicode scalars and advance `u16_idx` by 1 or 2 code units accordingly.
    for res in char::decode_utf16(u16_units.iter().copied()) {
        // Unpaired surrogates produce U+FFFD (`len_utf16() == 1`), matching 1 consumed unit.
        let ch = res.unwrap_or('\u{FFFD}');
        if let Some(&off) = unit_offsets.get(u16_idx) {
            if try_push(&mut offsets, off).is_err() || try_push_char(&mut out, ch).is_err() {
                if offsets.len() > out.chars().count() {
                    offsets.pop();
                }
                oom = true;
                break;
            }
        } else if try_push_char(&mut out, ch).is_err() {
            oom = true;
            break;
        }
        // Surrogate-pair characters span 2 `u16` code units (`len_utf16() == 2`); others span 1.
        u16_idx = u16_idx.saturating_add(if ch.len_utf16() == 2 { 2 } else { 1 });
    }
    // Only treat remaining bytes as an incomplete odd trailing byte when we did not stop on OOM.
    if !oom
        && i < bytes.len()
        && (try_push(&mut offsets, i).is_err() || try_push_char(&mut out, '\u{FFFD}').is_err())
    {
        if offsets.len() > out.chars().count() {
            offsets.pop();
        }
        oom = true;
    }
    if !oom {
        // Append the total byte length as the end sentinel for slice-length calculations.
        let _ = try_push(&mut offsets, bytes.len());
    }
    (out, offsets)
}

/// Checks whether a UTF-16 byte slice contains malformed sequences respecting `dfdl:utf16Width`.
///
/// Per GFD-R-P.240 §11.2 ("Unicode UTF-16 Decoding/Encoding Non-Errors", p. 84):
/// - An odd byte length (trailing incomplete 16-bit code unit) is always malformed.
/// - When `variable_width` is `false` (`dfdl:utf16Width="fixed"`), unpaired surrogates,
///   out-of-order surrogate pairs, and surrogate pairs are **not** decoding errors.
/// - When `variable_width` is `true` (`dfdl:utf16Width="variable"`), unpaired high/low
///   surrogate code units are malformed.
#[must_use]
pub fn utf16_has_malformed_with_width(
    bytes: &[u8],
    is_big_endian: bool,
    variable_width: bool,
) -> bool {
    // Odd byte counts leave an incomplete trailing 16-bit code unit.
    if !bytes.len().is_multiple_of(2) {
        return true;
    }
    // Under `utf16Width="fixed"`, surrogates are explicitly non-errors (GFD-R-P.240 §11.2).
    if !variable_width {
        return false;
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

/// Checks whether a UTF-16 byte slice contains malformed sequences under `utf16Width="variable"`.
///
/// Shorthand for `utf16_has_malformed_with_width(bytes, is_big_endian, true)`.
#[inline]
pub(crate) fn utf16_has_malformed(bytes: &[u8], is_big_endian: bool) -> bool {
    utf16_has_malformed_with_width(bytes, is_big_endian, true)
}

/// Bijective PUA offset mapping lone UTF-16 surrogates (`0xD800..=0xDFFF`) to
/// Unicode Private Use Area scalars (`U+E800..=U+EFFF`) under `dfdl:utf16Width="fixed"`.
///
/// Disjoint from XML 1.0 control-char PUA remapping in `dfdl-infoset/src/pua.rs`
/// (`U+E000..=U+E01F`, `U+E07F..=U+E09F`, `U+F0FE..=U+F0FF`) (`AUD-F10`).
///
/// # Collision Tradeoff
///
/// Because Rust `char` / UTF-8 cannot directly represent unpaired surrogate code units
/// (`0xD800..=0xDFFF`), this mapping uses a documented PUA range (`U+E800..=U+EFFF`). If an
/// input stream under `utf16Width="fixed"` legitimately contains literal code points in
/// `U+E800..=U+EFFF`, unparsing via [`pua_to_lone_surrogate`] collides with those literal
/// characters and cannot distinguish them from mapped lone surrogates (`AUD-M08`).
pub const LONE_SURROGATE_PUA_OFFSET: u32 = 0x1000;

/// Maps a lone UTF-16 surrogate code unit (`0xD800..=0xDFFF`) to its PUA scalar (`U+E800..=U+EFFF`).
#[inline]
#[must_use]
pub const fn lone_surrogate_to_pua(unit: u16) -> Option<char> {
    if unit >= 0xD800 && unit <= 0xDFFF {
        char::from_u32((unit as u32).saturating_add(LONE_SURROGATE_PUA_OFFSET))
    } else {
        None
    }
}

/// Maps a PUA-encoded lone surrogate scalar (`U+E800..=U+EFFF`) back to its raw UTF-16 unit.
#[inline]
#[must_use]
pub const fn pua_to_lone_surrogate(ch: char) -> Option<u16> {
    let cp = ch as u32;
    if cp >= 0xE800 && cp <= 0xEFFF {
        Some(cp.saturating_sub(LONE_SURROGATE_PUA_OFFSET) as u16)
    } else {
        None
    }
}

/// Decodes raw UTF-16 bytes into a `String`, preserving lone surrogates via PUA (`U+E800..=U+EFFF`)
/// when `is_utf16_variable_width == false` (`dfdl:utf16Width="fixed"`) (`AUD-F10`).
pub fn decode_utf16_with_width(
    bytes: &[u8],
    is_big_endian: bool,
    is_utf16_variable_width: bool,
) -> EncodingResult<String> {
    if is_utf16_variable_width {
        return decode_utf16(bytes, is_big_endian);
    }
    let mut u16_units = Vec::new();
    let mut i = 0usize;
    while i.saturating_add(1) < bytes.len() {
        let b1 = *bytes.get(i).unwrap_or(&0) as u16;
        let b2 = *bytes.get(i.saturating_add(1)).unwrap_or(&0) as u16;
        let unit = if is_big_endian {
            (b1 << 8) | b2
        } else {
            (b2 << 8) | b1
        };
        try_push(&mut u16_units, unit)?;
        i = i.saturating_add(2);
    }
    let mut out = String::new();
    // Valid surrogate pairs decode to `U+10000..=U+10FFFF`; lone surrogates map bijectively
    // to `U+E800..=U+EFFF` so `encode_utf16_with_width` round-trips exact wire bytes.
    for res in char::decode_utf16(u16_units) {
        let ch = match res {
            Ok(c) => c,
            Err(unpaired) => {
                lone_surrogate_to_pua(unpaired.unpaired_surrogate()).unwrap_or('\u{FFFD}')
            }
        };
        try_push_char(&mut out, ch)?;
    }
    if i < bytes.len() {
        try_push_char(&mut out, '\u{FFFD}')?;
    }
    Ok(out)
}

/// Decodes raw UTF-16 bytes with per-character byte offsets, preserving lone surrogates via PUA
/// when `is_utf16_variable_width == false` (`dfdl:utf16Width="fixed"`) (`AUD-F10`).
pub fn decode_utf16_with_offsets_and_width(
    bytes: &[u8],
    is_big_endian: bool,
    is_utf16_variable_width: bool,
) -> (String, Vec<usize>) {
    if is_utf16_variable_width {
        return decode_utf16_with_offsets(bytes, is_big_endian);
    }
    let mut u16_units = Vec::new();
    let mut unit_offsets = Vec::new();
    let mut i = 0usize;
    let mut oom = false;
    while i.saturating_add(1) < bytes.len() {
        let b1 = *bytes.get(i).unwrap_or(&0) as u16;
        let b2 = *bytes.get(i.saturating_add(1)).unwrap_or(&0) as u16;
        let unit = if is_big_endian {
            (b1 << 8) | b2
        } else {
            (b2 << 8) | b1
        };
        if try_push(&mut u16_units, unit).is_err() || try_push(&mut unit_offsets, i).is_err() {
            oom = true;
            break;
        }
        i = i.saturating_add(2);
    }
    let mut out = String::new();
    let mut offsets = Vec::new();
    let mut u16_idx = 0usize;
    for res in char::decode_utf16(u16_units.iter().copied()) {
        let ch = match res {
            Ok(c) => c,
            Err(unpaired) => {
                lone_surrogate_to_pua(unpaired.unpaired_surrogate()).unwrap_or('\u{FFFD}')
            }
        };
        if let Some(&off) = unit_offsets.get(u16_idx) {
            if try_push(&mut offsets, off).is_err() || try_push_char(&mut out, ch).is_err() {
                if offsets.len() > out.chars().count() {
                    offsets.pop();
                }
                oom = true;
                break;
            }
        } else if try_push_char(&mut out, ch).is_err() {
            oom = true;
            break;
        }
        u16_idx = u16_idx.saturating_add(if ch.len_utf16() == 2 { 2 } else { 1 });
    }
    if !oom
        && i < bytes.len()
        && (try_push(&mut offsets, i).is_err() || try_push_char(&mut out, '\u{FFFD}').is_err())
    {
        if offsets.len() > out.chars().count() {
            offsets.pop();
        }
        oom = true;
    }
    if !oom {
        let _ = try_push(&mut offsets, bytes.len());
    }
    (out, offsets)
}

/// Encodes a UTF-8 string into UTF-16 bytes, restoring PUA-encoded lone surrogates
/// (`U+E800..=U+EFFF` -> `0xD800..=0xDFFF`) when `is_utf16_variable_width == false` (`AUD-F10`).
pub fn encode_utf16_with_width(
    text: &str,
    is_big_endian: bool,
    is_utf16_variable_width: bool,
) -> Vec<u8> {
    let mut out = Vec::new();
    let emit_u16 = |out: &mut Vec<u8>, u: u16| -> bool {
        let (first, second) = if is_big_endian {
            ((u >> 8) as u8, (u & 0xFF) as u8)
        } else {
            ((u & 0xFF) as u8, (u >> 8) as u8)
        };
        try_push(out, first).is_ok() && try_push(out, second).is_ok()
    };
    if is_utf16_variable_width {
        for u in text.encode_utf16() {
            if !emit_u16(&mut out, u) {
                break;
            }
        }
        return out;
    }
    for ch in text.chars() {
        if let Some(raw_surr) = pua_to_lone_surrogate(ch) {
            if !emit_u16(&mut out, raw_surr) {
                break;
            }
        } else {
            let mut buf = [0u16; 2];
            for u in ch.encode_utf16(&mut buf) {
                if !emit_u16(&mut out, *u) {
                    return out;
                }
            }
        }
    }
    out
}

/// Decodes raw UTF-16 wire bytes into raw 16-bit code units without rejecting or combining surrogates.
///
/// Preserves unpaired high/low surrogates (`0xD800..=0xDFFF`) and out-of-order surrogate pairs
/// losslessly as individual `u16` elements per GFD-R-P.240 §11.2 (`dfdl:utf16Width="fixed"`).
/// If `bytes` has an odd trailing byte, appends replacement code unit `0xFFFD`.
///
/// # Arguments
/// * `bytes` - Raw UTF-16 byte slice in wire order.
/// * `is_big_endian` - `true` for big-endian byte pairs, `false` for little-endian.
///
/// # Errors
/// Returns [`EncodingError::AllocationFailed`] if output buffer reservation fails.
///
/// # Normative References
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (`dfdl:utf16Width="fixed"`)
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Surrogate non-errors)
pub fn decode_utf16_code_units(bytes: &[u8], is_big_endian: bool) -> EncodingResult<Vec<u16>> {
    let mut units = Vec::new();
    // Each 2 bytes yields 1 code unit, plus 1 replacement unit for an odd trailing byte.
    try_reserve_vec(&mut units, bytes.len().div_ceil(2))?;
    let mut i = 0usize;
    // Assemble every complete 2-byte pair verbatim without combining surrogate pairs.
    while i.saturating_add(1) < bytes.len() {
        let b1 = *bytes.get(i).unwrap_or(&0);
        let b2 = *bytes.get(i.saturating_add(1)).unwrap_or(&0);
        let unit = if is_big_endian {
            u16::from_be_bytes([b1, b2])
        } else {
            u16::from_le_bytes([b1, b2])
        };
        try_push(&mut units, unit)?;
        i = i.saturating_add(2);
    }
    // Emit U+FFFD for a truncated trailing odd byte.
    if i < bytes.len() {
        try_push(&mut units, 0xFFFD)?;
    }
    Ok(units)
}

/// Strictly decodes raw UTF-16 wire bytes into 16-bit code units under `dfdl:utf16Width="fixed"`.
///
/// Rejects odd byte lengths with [`EncodingError::MalformedInput`]. All even-length byte
/// sequences—including lone surrogates and out-of-order surrogate pairs—are valid non-errors
/// per GFD-R-P.240 §11.2 (p. 84) and are preserved losslessly.
///
/// # Arguments
/// * `bytes` - Raw UTF-16 byte slice in wire order.
/// * `is_big_endian` - `true` for UTF-16BE, `false` for UTF-16LE.
///
/// # Errors
/// Returns [`EncodingError::MalformedInput`] for odd byte lengths, or
/// [`EncodingError::AllocationFailed`] if buffer reservation fails.
pub fn decode_utf16_code_units_strict(
    bytes: &[u8],
    is_big_endian: bool,
) -> EncodingResult<Vec<u16>> {
    // An incomplete trailing 16-bit code unit is always malformed under UTF-16.
    if !bytes.len().is_multiple_of(2) {
        return Err(EncodingError::MalformedInput {
            encoding: if is_big_endian {
                EncodingKind::Utf16Be
            } else {
                EncodingKind::Utf16Le
            },
        });
    }
    decode_utf16_code_units(bytes, is_big_endian)
}

/// Encodes raw 16-bit UTF-16 code units directly into `out` with zero intermediate allocation.
///
/// Round-trips unpaired surrogates (`0xD800..=0xDFFF`) and out-of-order surrogate pairs
/// losslessly in the requested endianness for `dfdl:utf16Width="fixed"` streams.
///
/// # Arguments
/// * `units` - Slice of 16-bit UTF-16 code units.
/// * `is_big_endian` - `true` for UTF-16BE output, `false` for UTF-16LE output.
/// * `out` - Destination byte buffer appended to via fallible allocation.
///
/// # Errors
/// Returns [`EncodingError::AllocationFailed`] if `out` cannot reserve `units.len() * 2` bytes.
pub fn encode_utf16_code_units(
    units: &[u16],
    is_big_endian: bool,
    out: &mut Vec<u8>,
) -> EncodingResult<()> {
    try_reserve_vec(out, units.len().saturating_mul(2))?;
    for &u in units {
        // Serialize each 16-bit unit directly in the configured byte order.
        let bytes = if is_big_endian {
            u.to_be_bytes()
        } else {
            u.to_le_bytes()
        };
        try_extend_from_slice(out, &bytes)?;
    }
    Ok(())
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
    /// Returns [`EncodingError::AllocationFailed`] if
    /// intermediate code-unit or output allocation fails.
    #[inline]
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        decode_utf16(bytes, self.is_big_endian)
    }

    /// Decodes UTF-16 wire bytes along with 0-based starting byte offsets per character.
    #[inline]
    fn decode_text_bytes_with_offsets(&self, bytes: &[u8]) -> (String, Vec<usize>) {
        decode_utf16_with_offsets(bytes, self.is_big_endian)
    }

    /// Encodes a UTF-8 string into UTF-16 bytes in the configured endianness.
    ///
    /// Uses `str::encode_utf16` so supplementary Unicode scalars (`> U+FFFF`) automatically
    /// emit high/low surrogate pairs. Truncates cleanly on OOM without panicking.
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for u in text.encode_utf16() {
            // Split each 16-bit code unit according to `is_big_endian`.
            let (first, second) = if self.is_big_endian {
                ((u >> 8) as u8, (u & 0xFF) as u8)
            } else {
                ((u & 0xFF) as u8, (u >> 8) as u8)
            };
            if try_push(&mut out, first).is_err() || try_push(&mut out, second).is_err() {
                break;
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

/// Fixed-width 16-bit BMP-only UCS-2 character encoding (Big-Endian or Little-Endian).
///
/// Unlike [`Utf16Encoding`], UCS-2 does not combine or emit surrogate pairs:
/// units in `0xD800..=0xDFFF` are malformed on decode, and scalars `> U+FFFF`
/// are unmappable on encode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Ucs2Encoding {
    /// Whether 16-bit code units are serialized in big-endian (`true`) or little-endian (`false`) order.
    pub is_big_endian: bool,
}

impl Ucs2Encoding {
    /// Preconfigured UCS-2 Big-Endian (`"UCS-2BE"`) encoding instance.
    pub const BE: Self = Self {
        is_big_endian: true,
    };
    /// Preconfigured UCS-2 Little-Endian (`"UCS-2LE"`) encoding instance.
    pub const LE: Self = Self {
        is_big_endian: false,
    };
}

/// Checks whether raw UCS-2 bytes contain a trailing odd byte or any surrogate unit (`0xD800..=0xDFFF`).
#[must_use]
pub fn ucs2_has_malformed(bytes: &[u8], is_big_endian: bool) -> bool {
    if !bytes.len().is_multiple_of(2) {
        return true;
    }
    let mut i = 0usize;
    while i.saturating_add(1) < bytes.len() {
        let b1 = *bytes.get(i).unwrap_or(&0) as u16;
        let b2 = *bytes.get(i.saturating_add(1)).unwrap_or(&0) as u16;
        let unit = if is_big_endian {
            (b1 << 8) | b2
        } else {
            (b2 << 8) | b1
        };
        if (0xD800..=0xDFFF).contains(&unit) {
            return true;
        }
        i = i.saturating_add(2);
    }
    false
}

/// Decodes raw UCS-2 bytes into a `String` without combining surrogate pairs.
pub fn decode_ucs2(bytes: &[u8], is_big_endian: bool) -> EncodingResult<String> {
    let mut out = String::new();
    let mut i = 0usize;
    while i.saturating_add(1) < bytes.len() {
        let b1 = *bytes.get(i).unwrap_or(&0) as u16;
        let b2 = *bytes.get(i.saturating_add(1)).unwrap_or(&0) as u16;
        let unit = if is_big_endian {
            (b1 << 8) | b2
        } else {
            (b2 << 8) | b1
        };
        try_push_char(
            &mut out,
            char::from_u32(u32::from(unit)).unwrap_or('\u{FFFD}'),
        )?;
        i = i.saturating_add(2);
    }
    if i < bytes.len() {
        try_push_char(&mut out, '\u{FFFD}')?;
    }
    Ok(out)
}

/// Decodes raw UCS-2 bytes into a `String` with 0-based starting byte offsets per character.
///
/// On OOM, stops cleanly without emitting a spurious trailing `U+FFFD`.
#[must_use]
pub fn decode_ucs2_with_offsets(bytes: &[u8], is_big_endian: bool) -> (String, Vec<usize>) {
    let mut out = String::new();
    let mut offsets = Vec::new();
    let mut i = 0usize;
    let mut oom = false;
    while i.saturating_add(1) < bytes.len() {
        let b1 = *bytes.get(i).unwrap_or(&0) as u16;
        let b2 = *bytes.get(i.saturating_add(1)).unwrap_or(&0) as u16;
        let unit = if is_big_endian {
            (b1 << 8) | b2
        } else {
            (b2 << 8) | b1
        };
        let ch = char::from_u32(u32::from(unit)).unwrap_or('\u{FFFD}');
        if try_push(&mut offsets, i).is_err() || try_push_char(&mut out, ch).is_err() {
            if offsets.len() > out.chars().count() {
                offsets.pop();
            }
            oom = true;
            break;
        }
        i = i.saturating_add(2);
    }
    if !oom
        && i < bytes.len()
        && (try_push(&mut offsets, i).is_err() || try_push_char(&mut out, '\u{FFFD}').is_err())
    {
        if offsets.len() > out.chars().count() {
            offsets.pop();
        }
        oom = true;
    }
    if !oom {
        let _ = try_push(&mut offsets, bytes.len());
    }
    (out, offsets)
}

impl Encoding for Ucs2Encoding {
    /// Returns `"UCS-2BE"` or `"UCS-2LE"` according to `is_big_endian`.
    #[inline]
    fn name(&self) -> &str {
        if self.is_big_endian {
            "UCS-2BE"
        } else {
            "UCS-2LE"
        }
    }

    /// Decodes UCS-2 wire bytes (BMP-only; surrogates become `U+FFFD`).
    #[inline]
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        decode_ucs2(bytes, self.is_big_endian)
    }

    /// Decodes UCS-2 wire bytes alongside 0-based byte offsets per character.
    #[inline]
    fn decode_text_bytes_with_offsets(&self, bytes: &[u8]) -> (String, Vec<usize>) {
        decode_ucs2_with_offsets(bytes, self.is_big_endian)
    }

    /// Encodes a string to UCS-2 bytes, substituting `U+FFFD` for supplementary characters (`> U+FFFF`).
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for ch in text.chars() {
            let unit = u16::try_from(ch as u32).unwrap_or(0xFFFD);
            let (first, second) = if self.is_big_endian {
                ((unit >> 8) as u8, (unit & 0xFF) as u8)
            } else {
                ((unit & 0xFF) as u8, (unit >> 8) as u8)
            };
            if try_push(&mut out, first).is_err() || try_push(&mut out, second).is_err() {
                break;
            }
        }
        out
    }

    /// Returns `true` if `bytes` has an odd trailing byte or any surrogate code unit.
    #[inline]
    fn has_malformed_input(&self, bytes: &[u8]) -> bool {
        ucs2_has_malformed(bytes, self.is_big_endian)
    }

    /// Returns the first character outside the BMP (`> U+FFFF`), if any.
    #[inline]
    fn find_unmappable_char(&self, text: &str) -> Option<char> {
        text.chars().find(|&c| (c as u32) > 0xFFFF)
    }

    /// UCS-2 code units are fixed 16-bit.
    #[inline]
    fn unit_bits(&self) -> usize {
        16
    }

    /// UCS-2 mandatory alignment is 8 bits per DFDL 1.0 §12.1.
    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        8
    }
}
