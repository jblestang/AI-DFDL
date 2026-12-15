//! RFC 2045 MIME Base64 layer extension (`base64_MIME`).
//!
//! Provides Base64 encoding and decoding with automatic omission of MIME whitespace
//! and standard 76-character column wrapping.
//!
//! Normative reference: [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143), [Apache Daffodil Layers](https://daffodil.apache.org/layers/), [RFC 4648 (Base64)](https://www.rfc-editor.org/rfc/rfc4648).

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::kernel::layer::{Layer, LayerParseContext, LayerParseInput, LayerUnparseContext};

/// Maximum decoded output size permitted from a single MIME Base64 layer (64 MiB).
pub const MAX_BASE64_DECODED_BYTES: usize = 64 * 1024 * 1024;

/// Decodes a MIME Base64-encoded byte slice according to RFC 2045 section 6.8 with validation,
/// padding termination, output-size bounds, and consumed-byte tracking.
///
/// Returns `(decoded_bytes, consumed_input_bytes)`.
pub fn decode_base64_mime_checked(input: &[u8], max_bytes: usize) -> DFDLResult<(Vec<u8>, usize)> {
    let cap = (input.len().saturating_mul(3) / 4).saturating_add(3);
    let mut decoded = Vec::new();
    decoded.try_reserve(cap.min(max_bytes)).map_err(|_| {
        DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit: Memory allocation failed decoding base64_MIME layer",
        )
    })?;

    let mut quantum = [0u8; 4];
    let mut q_len = 0usize;
    let mut consumed = 0usize;

    let mut i = 0usize;
    while i < input.len() {
        let b = input.get(i).copied().unwrap_or(0);
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
            i = i.saturating_add(1);
            continue;
        }
        if b == b'=' {
            if q_len < 2 {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Parse Error: Invalid Base64 padding '=' at start of quantum",
                ));
            }
            if let Some(slot) = quantum.get_mut(q_len) {
                *slot = 0xFE;
            }
            q_len = q_len.saturating_add(1);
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
                        consumed = j.saturating_add(1);
                    }
                    break;
                }
                if q_len != 4 {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Parse,
                        "Parse Error: Incomplete Base64 padding (expected '==')",
                    ));
                }
            } else {
                consumed = i.saturating_add(1);
            }

            let d0 = quantum.first().copied().unwrap_or(0) as u32;
            let d1 = quantum.get(1).copied().unwrap_or(0) as u32;
            let out_len = if quantum.get(2).copied() == Some(0xFE) { 1 } else { 2 };
            if decoded.len().saturating_add(out_len) > max_bytes {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::ImplementationLimit,
                    "Implementation Limit: Base64 decoded output exceeded maximum limit",
                ));
            }
            decoded.push(((d0 << 2) | (d1 >> 4)) as u8);
            if out_len == 2 {
                let d2 = quantum.get(2).copied().unwrap_or(0) as u32;
                decoded.push((((d1 & 0x0f) << 4) | (d2 >> 2)) as u8);
            }
            return Ok((decoded, consumed));
        }

        let val = match b {
            b'A'..=b'Z' => b.saturating_sub(b'A'),
            b'a'..=b'z' => b.saturating_sub(b'a').saturating_add(26),
            b'0'..=b'9' => b.saturating_sub(b'0').saturating_add(52),
            b'+' => 62,
            b'/' => 63,
            _ => {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Parse Error: Invalid non-Base64 character in base64_MIME layer",
                ));
            }
        };

        if let Some(slot) = quantum.get_mut(q_len) {
            *slot = val;
        }
        q_len = q_len.saturating_add(1);
        i = i.saturating_add(1);
        consumed = i;

        if q_len == 4 {
            if decoded.len().saturating_add(3) > max_bytes {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::ImplementationLimit,
                    "Implementation Limit: Base64 decoded output exceeded maximum limit",
                ));
            }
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

    if q_len != 0 {
        return Err(DFDLError::new_static(
            DFDLErrorKind::Parse,
            "Parse Error: Truncated incomplete quantum in base64_MIME layer",
        ));
    }

    Ok((decoded, consumed))
}

/// Decodes a MIME Base64-encoded byte slice according to RFC 2045 section 6.8.
#[must_use]
pub fn decode_base64_mime(input: &[u8]) -> Vec<u8> {
    decode_base64_mime_checked(input, MAX_BASE64_DECODED_BYTES)
        .map(|(v, _)| v)
        .unwrap_or_default()
}

/// Encodes raw bytes into MIME Base64 according to RFC 2045 section 6.8 with checked allocation.
pub fn try_encode_base64_mime(input: &[u8]) -> DFDLResult<Vec<u8>> {
    const B64_CHARS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let cap = (input.len().saturating_mul(4) / 3).saturating_add(64);
    let mut out = Vec::new();
    out.try_reserve(cap).map_err(|_| {
        DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit: Memory allocation failed encoding base64_MIME layer",
        )
    })?;
    let mut col: usize = 0;

    for chunk in input.chunks(3) {
        if col >= 76 {
            out.push(b'\r');
            out.push(b'\n');
            col = 0;
        }
        match chunk.len() {
            3 => {
                if let (Some(&c0), Some(&c1), Some(&c2)) = (chunk.first(), chunk.get(1), chunk.get(2)) {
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
            _ => {}
        }
    }

    Ok(out)
}

/// Encodes raw bytes into MIME Base64 according to RFC 2045 section 6.8.
#[must_use]
pub fn encode_base64_mime(input: &[u8]) -> Vec<u8> {
    try_encode_base64_mime(input).unwrap_or_default()
}

/// Layer implementation for MIME Base64 encoding and decoding.
#[derive(Default)]
pub struct Base64MimeLayer;

impl Layer for Base64MimeLayer {
    fn name(&self) -> &'static str {
        "base64_MIME"
    }

    fn matches_name(&self, name: &str) -> bool {
        let clean = name.split(':').next_back().unwrap_or(name);
        clean.eq_ignore_ascii_case("base64_mime")
    }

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

    fn unparse_transform(
        &self,
        buffer: &mut Vec<u8>,
        _ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        *buffer = try_encode_base64_mime(buffer)?;
        Ok(())
    }
}
