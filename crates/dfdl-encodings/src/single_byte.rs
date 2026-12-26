//! Shared OOM-safe loops for single-byte (8-bit code-unit) character encodings.
//!
//! Eliminates identical `decode_text_bytes`, `decode_text_bytes_with_offsets`, and
//! `encode_text_string` loops across `ISO-8859-1`, `Windows-1252`, `ISO-8859-13`,
//! and `IBM037` EBCDIC while preserving per-codec mapping tables and replacement bytes.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{try_push, try_push_char, try_reserve_string, try_reserve_vec, EncodingResult};

/// Decodes a single-byte encoded slice using `decode_byte` with fallible reservation.
#[inline]
pub(crate) fn decode_single_byte_bytes(
    bytes: &[u8],
    decode_byte: fn(u8) -> char,
) -> EncodingResult<String> {
    let mut out = String::new();
    try_reserve_string(&mut out, bytes.len())?;
    for &b in bytes {
        try_push_char(&mut out, decode_byte(b))?;
    }
    Ok(out)
}

/// Decodes a single-byte slice alongside 1:1 starting byte offsets, keeping them aligned on OOM.
#[inline]
pub(crate) fn decode_single_byte_with_offsets(
    bytes: &[u8],
    decode_byte: fn(u8) -> char,
) -> (String, Vec<usize>) {
    let mut text = String::new();
    let mut offsets = Vec::new();
    let _ = try_reserve_string(&mut text, bytes.len());
    let _ = try_reserve_vec(&mut offsets, bytes.len().saturating_add(1));
    for (i, &b) in bytes.iter().enumerate() {
        if try_push(&mut offsets, i).is_err() || try_push_char(&mut text, decode_byte(b)).is_err() {
            if offsets.len() > text.chars().count() {
                offsets.pop();
            }
            return (text, offsets);
        }
    }
    let _ = try_push(&mut offsets, bytes.len());
    (text, offsets)
}

/// Encodes UTF-8 `text` into single-byte octets, substituting `replacement` for unmappable chars.
#[inline]
pub(crate) fn encode_single_byte_string(
    text: &str,
    encode_char: fn(char) -> Option<u8>,
    replacement: u8,
) -> Vec<u8> {
    let mut out = Vec::new();
    let _ = try_reserve_vec(&mut out, text.len());
    for ch in text.chars() {
        let byte_val = encode_char(ch).unwrap_or(replacement);
        if try_push(&mut out, byte_val).is_err() {
            break;
        }
    }
    out
}
