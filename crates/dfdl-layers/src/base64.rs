//! RFC 2045 MIME Base64 layer extension (`base64_MIME`).
//!
//! Provides Base64 encoding and decoding per RFC 2045 section 6.8 with automatic omission
//! of MIME linear whitespace and standard 76-character CRLF column wrapping.
//!
//! # Architecture Role
//!
//! `Base64MimeLayer` plugs into the `dfdl_core::kernel::layer::Layer` pipeline to decode
//! MIME-armored ASCII byte streams into raw binary bytes during parsing and re-encode binary
//! sequence buffers into wrapped Base64 text during unparsing.
//!
//! # Key Invariants
//!
//! - Decoding ignores ASCII MIME whitespace (`' '`, `'\t'`, `'\r'`, `'\n'`) anywhere in the
//!   stream, including between `'='` padding characters in a terminal `'=='` pair.
//! - Decoding halts immediately after a valid padded quantum (`xxx=` or `xx==`), or at EOF /
//!   the enclosing layer boundary (`boundaryMark`, `fixedLength`, or `bit_limit`). Non-Base64
//!   bytes are strictly rejected with `DFDLErrorKind::Parse` to avoid silently truncating
//!   malformed payloads (`AUD-M12`).
//! - Decoded output is bounded by `max_bytes` (default `MAX_BASE64_DECODED_BYTES` = 64 MiB) to
//!   prevent unbounded memory allocation on malformed or adversarial inputs.
//! - Encoding emits CRLF (`"\r\n"`) line breaks before any 4-character quantum that would
//!   exceed the 76-column limit required by RFC 2045 section 6.8.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing and Layering)
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
//! - [RFC 4648 (Base64)](https://www.rfc-editor.org/rfc/rfc4648)
//! - [RFC 2045 §6.8](https://www.rfc-editor.org/rfc/rfc2045#section-6.8) (MIME Base64 Content-Transfer-Encoding)

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::kernel::layer::{Layer, LayerParseContext, LayerParseInput, LayerUnparseContext};

/// Maximum decoded output size permitted from a single MIME Base64 layer (64 MiB).
///
/// Acts as a memory-safety bound (`64 * 1024 * 1024` bytes) for `decode_base64_mime` and
/// `Base64MimeLayer::parse_wrap` so oversized or pathological Base64 payloads fail with
/// `DFDLErrorKind::ImplementationLimit` rather than exhausting heap memory.
pub const MAX_BASE64_DECODED_BYTES: usize = 64 * 1024 * 1024;

/// Decodes a MIME Base64-encoded byte slice according to RFC 2045 section 6.8 with validation,
/// padding termination, output-size bounds, and consumed-byte tracking.
///
/// Skips ASCII MIME whitespace (`' '`, `'\t'`, `'\r'`, `'\n'`) between Base64 symbols and stops
/// cleanly at the end of the first valid padded quantum (`xxx=` or `xx==`), or at EOF / the
/// enclosing layer boundary (`boundaryMark`, `fixedLength`, or `bit_limit`). Non-Base64 bytes
/// are strictly rejected with `DFDLErrorKind::Parse` (`AUD-M12`).
///
/// # Arguments
///
/// - `input`: Raw Base64 byte slice to decode (0-based byte indexing).
/// - `max_bytes`: Maximum allowed length in bytes of the decoded binary output.
///
/// # Returns
///
/// `Ok((decoded_bytes, consumed_input_bytes))` where `consumed_input_bytes` is the 0-based
/// byte index immediately past the last consumed non-whitespace Base64 or `'='` character
/// (trailing unpadded whitespace after the final quantum is not counted as consumed).
///
/// # Errors
///
/// - `DFDLErrorKind::ImplementationLimit` if initial reservation fails or decoded length
///   would exceed `max_bytes`.
/// - `DFDLErrorKind::Parse` on invalid non-Base64 characters, premature `'='` padding at
///   quantum index 0 or 1, missing second `'='` in `'=='` padding, or a truncated final quantum.
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
/// - [RFC 4648 (Base64)](https://www.rfc-editor.org/rfc/rfc4648)
/// - [RFC 2045 §6.8](https://www.rfc-editor.org/rfc/rfc2045#section-6.8)
pub fn decode_base64_mime_checked(input: &[u8], max_bytes: usize) -> DFDLResult<(Vec<u8>, usize)> {
    // Do NOT pre-allocate proportional to `input.len()` before seeing non-whitespace symbols;
    // cap initial reservation to a small slack so whitespace-only inputs cannot amplify memory.
    let init_cap = (input.len().saturating_mul(3) / 4).min(4096).min(max_bytes);
    let mut decoded = Vec::new();
    decoded.try_reserve(init_cap).map_err(|_| {
        DFDLError::limit_static(
            dfdl_core::LimitKind::OutOfMemory,
            "Implementation Limit: Memory allocation failed decoding base64_MIME layer",
        )
    })?;

    // Staging buffer for a 4-character Base64 quantum (values 0..=63, or 0xFE sentinel for '=').
    let mut quantum = [0u8; 4];
    let mut q_len = 0usize;
    // Tracks the end offset of the last consumed Base64 symbol or terminal '=' pad.
    let mut consumed = 0usize;

    let mut i = 0usize;
    while i < input.len() {
        let b = input.get(i).copied().unwrap_or(0);
        // RFC 2045 §6.8 permits line breaks and linear whitespace anywhere inside the encoded stream.
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
            i = i.saturating_add(1);
            continue;
        }
        // '=' terminates the Base64 stream at the 3rd (xx==) or 4th (xxx=) position of a quantum.
        if b == b'=' {
            // Positions 0 and 1 cannot carry '=' because at least 2 symbols (12 bits) are needed for 1 byte.
            if q_len < 2 {
                return Err(DFDLError::parse_static(
                    dfdl_core::ParseKind::LayerError,
                    "Parse Error: Invalid Base64 padding '=' at start of quantum",
                ));
            }
            // Mark this quantum slot with the 0xFE padding sentinel.
            if let Some(slot) = quantum.get_mut(q_len) {
                *slot = 0xFE;
            }
            q_len = q_len.saturating_add(1);
            // If '=' appeared at index 2 (q_len is now 3), a second '=' is mandatory to complete 'xx=='.
            if q_len == 3 {
                // Consume optional MIME whitespace before second '='
                let mut j = i.saturating_add(1);
                while j < input.len() {
                    let nb = input.get(j).copied().unwrap_or(0);
                    if matches!(nb, b' ' | b'\t' | b'\r' | b'\n') {
                        j = j.saturating_add(1);
                        continue;
                    }
                    if nb == b'=' {
                        if let Some(slot) = quantum.get_mut(3) {
                            *slot = 0xFE;
                        }
                        q_len = 4;
                        // Consumed span ends right after the closing '=' pad character.
                        consumed = j.saturating_add(1);
                    }
                    break;
                }
                // Reject dangling single '=' at quantum position 2 without a matching 4th '='.
                if q_len != 4 {
                    return Err(DFDLError::parse_static(
                        dfdl_core::ParseKind::LayerError,
                        "Parse Error: Incomplete Base64 padding (expected '==')",
                    ));
                }
            } else {
                // Single trailing '=' at quantum position 3 completes 'xxx='.
                consumed = i.saturating_add(1);
            }

            // Emit 1 byte for 'xx==' (3rd slot is 0xFE) or 2 bytes for 'xxx='.
            let d0 = quantum.first().copied().unwrap_or(0) as u32;
            let d1 = quantum.get(1).copied().unwrap_or(0) as u32;
            let out_len = if quantum.get(2).copied() == Some(0xFE) {
                // RFC 4648 §3.5: non-zero trailing pad bits in `xx==` are invalid (`AUD-20`).
                if (d1 & 0x0F) != 0 {
                    return Err(DFDLError::parse_static(
                        dfdl_core::ParseKind::LayerError,
                        "Parse Error: Non-zero Base64 trailing padding bits (RFC 4648 §3.5)",
                    ));
                }
                1
            } else {
                let d2 = quantum.get(2).copied().unwrap_or(0) as u32;
                // RFC 4648 §3.5: non-zero trailing pad bits in `xxx=` are invalid (`AUD-20`).
                if (d2 & 0x03) != 0 {
                    return Err(DFDLError::parse_static(
                        dfdl_core::ParseKind::LayerError,
                        "Parse Error: Non-zero Base64 trailing padding bits (RFC 4648 §3.5)",
                    ));
                }
                2
            };
            // Enforce decoded byte limit and reserve fallibly before pushing final partial quantum bytes.
            if decoded.len().saturating_add(out_len) > max_bytes {
                return Err(DFDLError::limit_static(
                    dfdl_core::LimitKind::LayerBufferLen,
                    "Implementation Limit: Base64 decoded output exceeded maximum limit",
                ));
            }
            decoded.try_reserve(out_len).map_err(|_| {
                DFDLError::limit_static(
                    dfdl_core::LimitKind::OutOfMemory,
                    "Implementation Limit: Memory allocation failed decoding base64_MIME layer",
                )
            })?;
            // Pack top 6 bits of d0 and upper 2 bits of d1 into byte 0.
            decoded.push(((d0 << 2) | (d1 >> 4)) as u8);
            if out_len == 2 {
                // Pack lower 4 bits of d1 and upper 4 bits of d2 into byte 1.
                let d2 = quantum.get(2).copied().unwrap_or(0) as u32;
                decoded.push((((d1 & 0x0f) << 4) | (d2 >> 2)) as u8);
            }
            // Stop immediately upon valid padding termination without scanning trailing data.
            return Ok((decoded, consumed));
        }

        // Decode standard RFC 4648 / RFC 2045 6-bit Base64 alphabet character.
        let val = match b {
            b'A'..=b'Z' => b.saturating_sub(b'A'),
            b'a'..=b'z' => b.saturating_sub(b'a').saturating_add(26),
            b'0'..=b'9' => b.saturating_sub(b'0').saturating_add(52),
            b'+' => 62,
            b'/' => 63,
            _ => {
                return Err(DFDLError::parse_static(
                    dfdl_core::ParseKind::LayerError,
                    "Parse Error: Invalid non-Base64 character in base64_MIME layer",
                ));
            }
        };

        // Store 6-bit value into the current quantum slot and advance input/consumed cursors.
        if let Some(slot) = quantum.get_mut(q_len) {
            *slot = val;
        }
        q_len = q_len.saturating_add(1);
        i = i.saturating_add(1);
        consumed = i;

        // Flush full 4-symbol (24-bit) quantum into 3 decoded bytes.
        if q_len == 4 {
            // Check output limit and reserve fallibly before writing 3 bytes.
            if decoded.len().saturating_add(3) > max_bytes {
                return Err(DFDLError::limit_static(
                    dfdl_core::LimitKind::LayerBufferLen,
                    "Implementation Limit: Base64 decoded output exceeded maximum limit",
                ));
            }
            decoded.try_reserve(3).map_err(|_| {
                DFDLError::limit_static(
                    dfdl_core::LimitKind::OutOfMemory,
                    "Implementation Limit: Memory allocation failed decoding base64_MIME layer",
                )
            })?;
            let d0 = quantum.first().copied().unwrap_or(0) as u32;
            let d1 = quantum.get(1).copied().unwrap_or(0) as u32;
            let d2 = quantum.get(2).copied().unwrap_or(0) as u32;
            let d3 = quantum.get(3).copied().unwrap_or(0) as u32;
            let n = (d0 << 18) | (d1 << 12) | (d2 << 6) | d3;
            decoded.push(((n >> 16) & 0xff) as u8);
            decoded.push(((n >> 8) & 0xff) as u8);
            decoded.push((n & 0xff) as u8);
            q_len = 0;
        }
    }

    // Any leftover 1..=3 unpadded symbols at EOF represent a truncated Base64 stream.
    if q_len != 0 {
        return Err(DFDLError::parse_static(
            dfdl_core::ParseKind::InsufficientData,
            "Parse Error: Truncated incomplete quantum in base64_MIME layer",
        ));
    }

    Ok((decoded, consumed))
}

/// Decodes a MIME Base64-encoded byte slice according to RFC 2045 section 6.8.
///
/// Convenience wrapper around `decode_base64_mime_checked` using `MAX_BASE64_DECODED_BYTES`
/// as the upper bound. Returns an empty `Vec<u8>` if decoding fails.
///
/// # Arguments
///
/// - `input`: Raw MIME Base64-encoded byte slice.
///
/// # Returns
///
/// Decoded binary bytes, or an empty `Vec<u8>` on parse or limit error.
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
/// - [RFC 2045 §6.8](https://www.rfc-editor.org/rfc/rfc2045#section-6.8)
#[must_use]
pub fn decode_base64_mime(input: &[u8]) -> Vec<u8> {
    // Discard consumed byte count and fall back to empty vector on error.
    decode_base64_mime_checked(input, MAX_BASE64_DECODED_BYTES)
        .map(|(v, _)| v)
        .unwrap_or_default()
}

/// Encodes raw bytes into MIME Base64 according to RFC 2045 section 6.8 with checked allocation.
///
/// Emits standard RFC 4648 Base64 output with `'='` padding when `input.len()` is not a
/// multiple of 3 and inserts `"\r\n"` line breaks after every 76 output characters.
///
/// # Arguments
///
/// - `input`: Raw binary byte slice to encode.
///
/// # Returns
///
/// `Ok(Vec<u8>)` containing the MIME Base64-encoded ASCII bytes.
///
/// # Errors
///
/// - `DFDLErrorKind::ImplementationLimit` if output `Vec<u8>` capacity reservation fails.
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
/// - [RFC 4648 (Base64)](https://www.rfc-editor.org/rfc/rfc4648)
/// - [RFC 2045 §6.8](https://www.rfc-editor.org/rfc/rfc2045#section-6.8)
pub fn try_encode_base64_mime(input: &[u8]) -> DFDLResult<Vec<u8>> {
    // Standard 64-symbol Base64 alphabet lookup table (indices 0..=63).
    const B64_CHARS: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    // Compute exact MIME output length including `\r\n` wraps after every 76 Base64 chars.
    let b64_len = input.len().div_ceil(3).checked_mul(4).ok_or_else(|| {
        DFDLError::limit_static(
            dfdl_core::LimitKind::LayerBufferLen,
            "Implementation Limit: base64_MIME encoded length overflow",
        )
    })?;
    let crlf_count = if b64_len > 76 {
        b64_len.saturating_sub(1) / 76
    } else {
        0
    };
    let exact_cap = crlf_count
        .checked_mul(2)
        .and_then(|c| b64_len.checked_add(c))
        .ok_or_else(|| {
            DFDLError::limit_static(
                dfdl_core::LimitKind::LayerBufferLen,
                "Implementation Limit: base64_MIME encoded length overflow",
            )
        })?;
    let mut out = Vec::new();
    // Guard against OOM panic and avoid unchecked reallocations during encoding.
    out.try_reserve_exact(exact_cap).map_err(|_| {
        DFDLError::limit_static(
            dfdl_core::LimitKind::OutOfMemory,
            "Implementation Limit: Memory allocation failed encoding base64_MIME layer",
        )
    })?;
    // Current character column on the active MIME line (wrapped at 76 per RFC 2045 §6.8).
    let mut col: usize = 0;

    for chunk in input.chunks(3) {
        // Wrap before emitting the next 4-character quantum once the line reaches 76 columns.
        if col >= 76 {
            out.push(b'\r');
            out.push(b'\n');
            col = 0;
        }
        match chunk.len() {
            // Full 3-byte (24-bit) input group -> 4 Base64 characters, no padding.
            3 => {
                if let (Some(&c0), Some(&c1), Some(&c2)) =
                    (chunk.first(), chunk.get(1), chunk.get(2))
                {
                    let n = ((c0 as u32) << 16) | ((c1 as u32) << 8) | (c2 as u32);
                    if let (Some(&b0), Some(&b1), Some(&b2), Some(&b3)) = (
                        B64_CHARS.get(((n >> 18) & 0x3f) as usize),
                        B64_CHARS.get(((n >> 12) & 0x3f) as usize),
                        B64_CHARS.get(((n >> 6) & 0x3f) as usize),
                        B64_CHARS.get((n & 0x3f) as usize),
                    ) {
                        out.push(b0);
                        out.push(b1);
                        out.push(b2);
                        out.push(b3);
                        col = col.saturating_add(4);
                    }
                }
            }
            // 2-byte (16-bit) trailing group -> 3 Base64 characters + single '=' pad.
            2 => {
                if let (Some(&c0), Some(&c1)) = (chunk.first(), chunk.get(1)) {
                    let n = ((c0 as u32) << 16) | ((c1 as u32) << 8);
                    if let (Some(&b0), Some(&b1), Some(&b2)) = (
                        B64_CHARS.get(((n >> 18) & 0x3f) as usize),
                        B64_CHARS.get(((n >> 12) & 0x3f) as usize),
                        B64_CHARS.get(((n >> 6) & 0x3f) as usize),
                    ) {
                        out.push(b0);
                        out.push(b1);
                        out.push(b2);
                        out.push(b'=');
                        col = col.saturating_add(4);
                    }
                }
            }
            // 1-byte (8-bit) trailing group -> 2 Base64 characters + double '==' pad.
            1 => {
                if let Some(&c0) = chunk.first() {
                    let n = (c0 as u32) << 16;
                    if let (Some(&b0), Some(&b1)) = (
                        B64_CHARS.get(((n >> 18) & 0x3f) as usize),
                        B64_CHARS.get(((n >> 12) & 0x3f) as usize),
                    ) {
                        out.push(b0);
                        out.push(b1);
                        out.push(b'=');
                        out.push(b'=');
                        col = col.saturating_add(4);
                    }
                }
            }
            // Unreachable for slice::chunks(3), kept to satisfy exhaustive integer match.
            _ => {}
        }
    }

    Ok(out)
}

/// Encodes raw bytes into MIME Base64 according to RFC 2045 section 6.8.
///
/// Convenience wrapper around `try_encode_base64_mime` that returns an empty `Vec<u8>`
/// if memory reservation fails.
///
/// # Arguments
///
/// - `input`: Raw binary byte slice to encode.
///
/// # Returns
///
/// MIME Base64-encoded ASCII bytes, or an empty `Vec<u8>` on allocation failure.
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
/// - [RFC 2045 §6.8](https://www.rfc-editor.org/rfc/rfc2045#section-6.8)
#[must_use]
pub fn encode_base64_mime(input: &[u8]) -> Vec<u8> {
    // Fall back to empty vector if allocation fails.
    try_encode_base64_mime(input).unwrap_or_default()
}

/// Layer implementation for MIME Base64 encoding and decoding (`base64_MIME`).
///
/// Registered in `dfdl_core::kernel::layer::LayerRegistry` to process DFDL `dfdlx:layer`
/// sequences configured with `base64_MIME`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
/// - [RFC 4648 (Base64)](https://www.rfc-editor.org/rfc/rfc4648)
#[derive(Default)]
pub struct Base64MimeLayer;

impl Layer for Base64MimeLayer {
    /// Returns the canonical layer name `"base64_MIME"`.
    fn name(&self) -> &'static str {
        "base64_MIME"
    }

    /// Matches `"base64_MIME"` case-insensitively after stripping any XML namespace prefix.
    fn matches_name(&self, name: &str) -> bool {
        // Strip optional QName prefix (e.g. "dfdlx:base64_MIME" -> "base64_MIME").
        let clean = name.split(':').next_back().unwrap_or(name);
        clean.eq_ignore_ascii_case("base64_mime")
    }

    /// Decodes `raw_bytes` using `decode_base64_mime_checked` up to `MAX_BASE64_DECODED_BYTES`.
    ///
    /// Returns `LayerParseInput::Transformed` with `orig_consumed_bytes` set to `Some(consumed)`
    /// so the outer reader advances exactly past the decoded Base64 payload (ending at valid
    /// terminal padding or EOF / enclosing layer boundary) without consuming subsequent
    /// delimiter bytes (`AUD-M12`).
    fn parse_wrap(
        &self,
        raw_bytes: &[u8],
        _ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        let (decoded, consumed) = decode_base64_mime_checked(raw_bytes, MAX_BASE64_DECODED_BYTES)?;
        Ok(LayerParseInput::Transformed {
            data: decoded,
            orig_byte_offsets: None,
            orig_consumed_bytes: Some(consumed),
            data_bit_limit: None,
        })
    }

    /// Encodes the unparsed inner binary `buffer` in-place into 76-column CRLF-wrapped Base64.
    fn unparse_transform(
        &self,
        buffer: &mut Vec<u8>,
        _ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        // Replace raw binary buffer with MIME Base64 bytes prior to outer stream emission.
        *buffer = try_encode_base64_mime(buffer)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use dfdl_core::error::DFDLErrorKind;
    /// Regression test for `AUD-009`: whitespace-only Base64 input must not allocate
    /// proportional to input length, and exact-capacity encoding requires zero reallocs.
    #[test]
    fn test_aud009_base64_whitespace_and_exact_encode_cap() {
        let ws = alloc::vec![b' '; 1024 * 1024];
        let (decoded, consumed) = match decode_base64_mime_checked(&ws, MAX_BASE64_DECODED_BYTES) {
            Ok(v) => v,
            Err(e) => {
                assert_eq!("ok", e.message.as_str());
                return;
            }
        };
        assert!(decoded.is_empty());
        assert_eq!(consumed, 0);
        assert!(decoded.capacity() <= 4096);

        let raw = alloc::vec![0xABu8; 4096];
        let encoded = match try_encode_base64_mime(&raw) {
            Ok(v) => v,
            Err(e) => {
                assert_eq!("ok", e.message.as_str());
                return;
            }
        };
        assert_eq!(encoded.len(), encoded.capacity());
    }

    /// Verifies `base64_MIME` strictly rejects non-zero trailing padding bits per RFC 4648 §3.5 (`AUD-20`).
    #[test]
    fn test_aud20_base64_rejects_nonzero_trailing_pad_bits() {
        // `AB==`: second char 'B' (1) has non-zero low 4 bits (`0x01`).
        assert!(matches!(
            decode_base64_mime_checked(b"AB==", 64),
            Err(ref e) if e.kind == DFDLErrorKind::Parse
        ));
        // `AAB=`: third char 'B' (1) has non-zero low 2 bits (`0x01`).
        assert!(matches!(
            decode_base64_mime_checked(b"AAB=", 64),
            Err(ref e) if e.kind == DFDLErrorKind::Parse
        ));
        // Canonical zero pad bits (`AA==`, `AAA=`) succeed.
        assert_eq!(
            decode_base64_mime_checked(b"AA==", 64).ok().map(|v| v.0),
            Some(alloc::vec![0])
        );
        assert_eq!(
            decode_base64_mime_checked(b"AAA=", 64).ok().map(|v| v.0),
            Some(alloc::vec![0, 0])
        );
    }
}
