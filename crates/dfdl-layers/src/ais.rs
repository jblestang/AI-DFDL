//! AIS payload armoring layer extension (`aisPayloadArmor`, `aisPayloadArmoring`).
//!
//! Provides encoding and decoding for ITU-R M.1371 / NMEA 0183 Automatic Identification System
//! (AIS) 6-bit ASCII payload armoring as a DFDL layer transformation.
//!
//! # Architecture Role
//!
//! On parse, `AisPayloadArmorLayer` decodes 6-bit ASCII armored payload bytes into a packed
//! big-endian (MSBF) binary buffer and sets `data_bit_limit` so inner sequence elements consume
//! only the exact `raw_bytes.len() * 6` payload bits rather than trailing zero-pad bits. On
//! unparse, it re-packs the binary buffer (honoring `ctx.bit_length` when non-zero) back into
//! 6-bit ASCII characters.
//!
//! # Key Invariants
//!
//! - Valid armored bytes fall strictly in `0x30..=0x57` (`'0'..='W'`, values `0..=39`) or
//!   `0x60..=0x77` (`` '`'..='w' ``, values `40..=63`); the gap `0x58..=0x5F` is invalid.
//! - Bit packing is strictly most-significant-bit-first (MSBF) across both encoding and decoding.
//! - Any trailing bits needed to pad to an 8-bit byte boundary (on decode) or 6-bit symbol
//!   boundary (on encode) are zero-filled in the least-significant bit positions.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing and Layering)
//! - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162) (Bit Order)
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::kernel::layer::{Layer, LayerParseContext, LayerParseInput, LayerUnparseContext};

/// Maximum AIS armored payload input size accepted before decoding (`AUD-H22`).
const MAX_AIS_INPUT_BYTES: usize = 64 * 1024 * 1024;

/// Decodes ITU-R M.1371 / NMEA 0183 6-bit ASCII payload armor into packed binary bytes
/// and returns `(decoded_bytes, exact_bit_length)`.
///
/// Each armored character maps to a 6-bit value (`0..=63`) and is packed MSBF into output bytes.
/// When `raw_bytes.len() * 6` is not a multiple of 8, the remaining high bits are left-aligned
/// (zero-padded on the right) in the final byte while `exact_bit_length` records the true
/// number of decoded payload bits.
///
/// # Arguments
///
/// - `raw_bytes`: Slice of 6-bit ASCII armored payload bytes (0-based indexing).
///
/// # Returns
///
/// `Ok((decoded_bytes, exact_bit_length))` where `exact_bit_length == raw_bytes.len() * 6`.
///
/// # Errors
///
/// - `DFDLErrorKind::ImplementationLimit` if output `Vec<u8>` capacity reservation fails.
/// - `DFDLErrorKind::Parse` if any byte in `raw_bytes` lies outside `0x30..=0x57` and `0x60..=0x77`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
/// - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
pub fn dearmor_ais_payload_with_bits(raw_bytes: &[u8]) -> DFDLResult<(Vec<u8>, usize)> {
    if raw_bytes.len() > MAX_AIS_INPUT_BYTES {
        return Err(DFDLError::limit_static(
            dfdl_core::LimitKind::LayerBufferLen,
            "Implementation Limit: AIS armored payload exceeds maximum allowed size",
        ));
    }
    // Pre-compute exact packed byte count: ceil(raw_bytes.len() * 6 / 8).
    let out_cap = raw_bytes.len().saturating_mul(6).div_ceil(8);
    let mut out = Vec::new();
    // Guard against unbounded allocation on oversized armored inputs.
    out.try_reserve_exact(out_cap).map_err(|_| {
        DFDLError::limit_static(
            dfdl_core::LimitKind::OutOfMemory,
            "Implementation Limit: Memory allocation failed decoding AIS payload armor",
        )
    })?;

    // Bit accumulator holds at most 7 leftover bits + 6 incoming bits = 13 bits, fitting in u16.
    let mut acc: u16 = 0;
    let mut bits_in_acc: u8 = 0;
    for &c in raw_bytes {
        // Map ITU-R M.1371 6-bit ASCII armor ranges, rejecting the gap 0x58..=0x5F ('X'..='_').
        let six_bits = match c {
            0x30..=0x57 => c.saturating_sub(48),
            0x60..=0x77 => c.saturating_sub(56),
            _ => {
                return Err(DFDLError::parse_static(
                    dfdl_core::ParseKind::LayerError,
                    "Parse Error: Invalid character in AIS 6-bit armored payload",
                ));
            }
        };
        // Shift accumulator left by 6 and append the decoded 6-bit symbol at the LSB end (MSBF stream).
        acc = (acc << 6) | u16::from(six_bits);
        bits_in_acc = bits_in_acc.saturating_add(6);
        // Emit every complete 8-bit byte available at the top of the accumulator.
        while bits_in_acc >= 8 {
            bits_in_acc = bits_in_acc.saturating_sub(8);
            out.push(((acc >> bits_in_acc) & 0xFF) as u8);
            // Clear already-emitted upper bits so subsequent shifts cannot overflow or pollute output.
            let keep_mask = (1u16 << bits_in_acc).saturating_sub(1);
            acc &= keep_mask;
        }
    }
    // Left-align any trailing 1..=7 bits into the final byte with zero padding in the LSB positions.
    if bits_in_acc > 0 {
        let pad_shift = 8u8.saturating_sub(bits_in_acc);
        out.push(((acc << pad_shift) & 0xFF) as u8);
    }
    Ok((out, raw_bytes.len().saturating_mul(6)))
}

/// Decodes ITU-R M.1371 / NMEA 0183 6-bit ASCII payload armor into packed binary bytes.
///
/// Convenience wrapper over `dearmor_ais_payload_with_bits` for callers that do not require
/// the exact 6-bit-multiple bit length.
///
/// # Arguments
///
/// - `raw_bytes`: Slice of 6-bit ASCII armored payload bytes.
///
/// # Returns
///
/// `Ok(Vec<u8>)` containing the MSBF-packed binary bytes (with trailing zero-pad bits if
/// `raw_bytes.len() * 6` is not byte-aligned).
///
/// # Errors
///
/// Propagates `DFDLErrorKind::ImplementationLimit` or `DFDLErrorKind::Parse` from
/// `dearmor_ais_payload_with_bits`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
pub fn dearmor_ais_payload(raw_bytes: &[u8]) -> DFDLResult<Vec<u8>> {
    // Delegate to the bit-length-aware decoder and discard the bit count.
    dearmor_ais_payload_with_bits(raw_bytes).map(|(bytes, _)| bytes)
}

/// Encodes binary bytes with an exact `bit_len` into ITU-R M.1371 / NMEA 0183 6-bit ASCII payload armor.
///
/// Reads at most `min(bit_len, bytes.len() * 8)` MSBF bits from `bytes` and emits
/// `ceil(valid_bits / 6)` armored ASCII bytes.
///
/// # Arguments
///
/// - `bytes`: Packed MSBF binary input slice.
/// - `bit_len`: Number of significant bits to encode from the start of `bytes` (0-based bit stream).
///
/// # Returns
///
/// `Ok(Vec<u8>)` containing the armored ASCII characters. Returns an empty `Vec<u8>` when
/// `bit_len == 0` or `bytes` is empty.
///
/// # Errors
///
/// - `DFDLErrorKind::ImplementationLimit` if output `Vec<u8>` capacity reservation fails.
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
/// - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
pub fn armor_ais_payload_bits(bytes: &[u8], bit_len: usize) -> DFDLResult<Vec<u8>> {
    // Clamp bit_len to available input bits so truncated buffers never over-emit characters.
    let valid_bits = bit_len.min(bytes.len().saturating_mul(8));
    // Compute exact number of 6-bit ASCII characters needed to represent valid_bits.
    let target_chars = valid_bits.div_ceil(6);
    let mut out = Vec::new();
    // Pre-allocate exact target character count, failing cleanly on OOM.
    out.try_reserve_exact(target_chars).map_err(|_| {
        DFDLError::limit_static(
            dfdl_core::LimitKind::OutOfMemory,
            "Implementation Limit: Memory allocation failed encoding AIS payload armor",
        )
    })?;

    // Inverse of the ITU-R M.1371 6-bit ASCII mapping: 0..=39 -> '0'..='W', 40..=63 -> '`'..='w'.
    let encode_6bit = |v: u8| -> u8 {
        let masked = v & 0x3F;
        if masked < 40 {
            masked.saturating_add(48)
        } else {
            masked.saturating_add(56)
        }
    };

    // Accumulator holds at most 5 leftover bits + 8 incoming bits = 13 bits, fitting in u16.
    let mut acc: u16 = 0;
    let mut bits_in_acc: u8 = 0;
    let last_valid_byte = valid_bits.saturating_sub(1) / 8;
    let last_rem_bits = valid_bits % 8;
    for (idx, &raw_b) in bytes.iter().enumerate() {
        // Stop once all target_chars derived from valid_bits have been emitted.
        if out.len() >= target_chars {
            break;
        }
        // Mask unused LSB padding bits in the final partial byte (`AUD-H22`).
        let b = if idx == last_valid_byte && last_rem_bits > 0 {
            raw_b & (0xFFu8 << (8usize.saturating_sub(last_rem_bits)))
        } else {
            raw_b
        };
        // Append the next 8 MSBF bits to the accumulator.
        acc = (acc << 8) | u16::from(b);
        bits_in_acc = bits_in_acc.saturating_add(8);
        // Drain complete 6-bit symbols while ensuring trailing unused byte-padding bits are not emitted.
        while bits_in_acc >= 6 && out.len() < target_chars {
            bits_in_acc = bits_in_acc.saturating_sub(6);
            let sym = ((acc >> bits_in_acc) & 0x3F) as u8;
            out.push(encode_6bit(sym));
            // Mask off consumed upper bits to keep accumulator clean.
            let keep_mask = (1u16 << bits_in_acc).saturating_sub(1);
            acc &= keep_mask;
        }
    }
    // Emit one final 6-bit symbol right-padded with zeros if valid_bits is not a multiple of 6.
    if bits_in_acc > 0 && out.len() < target_chars {
        let pad_shift = 6u8.saturating_sub(bits_in_acc);
        let sym = ((acc << pad_shift) & 0x3F) as u8;
        out.push(encode_6bit(sym));
    }
    Ok(out)
}

/// Encodes binary bytes into ITU-R M.1371 / NMEA 0183 6-bit ASCII payload armor.
///
/// Convenience wrapper over `armor_ais_payload_bits` that encodes all `bytes.len() * 8` bits.
///
/// # Arguments
///
/// - `bytes`: Packed MSBF binary input slice.
///
/// # Returns
///
/// `Ok(Vec<u8>)` containing the armored ASCII representation of all input bytes.
///
/// # Errors
///
/// Propagates `DFDLErrorKind::ImplementationLimit` if allocation fails.
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
pub fn armor_ais_payload(bytes: &[u8]) -> DFDLResult<Vec<u8>> {
    // Encode every whole byte in the slice.
    armor_ais_payload_bits(bytes, bytes.len().saturating_mul(8))
}

/// Layer implementation for AIS payload armoring (`aisPayloadArmor` / `aisPayloadArmoring`).
///
/// Registered in `dfdl_core::kernel::layer::LayerRegistry` to handle `dfdlx:layer` transforms
/// for ITU-R M.1371 6-bit ASCII armored payloads.
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
#[derive(Default)]
pub struct AisPayloadArmorLayer;

impl Layer for AisPayloadArmorLayer {
    /// Returns the canonical layer name `"aisPayloadArmor"`.
    fn name(&self) -> &'static str {
        "aisPayloadArmor"
    }

    /// Matches either `"aisPayloadArmor"` or `"aisPayloadArmoring"` (case-insensitive, ignoring any QName prefix).
    fn matches_name(&self, name: &str) -> bool {
        // Strip optional XML namespace prefix (e.g., "dfdlx:aisPayloadArmor" -> "aisPayloadArmor").
        let clean = name.split(':').next_back().unwrap_or(name);
        clean.eq_ignore_ascii_case("aispayloadarmor")
            || clean.eq_ignore_ascii_case("aispayloadarmoring")
    }

    /// Decodes `raw_bytes` from 6-bit ASCII armor into an MSBF binary `LayerParseInput::Transformed`.
    ///
    /// Sets `orig_consumed_bytes` to `Some(raw_bytes.len())` and `data_bit_limit` to `Some(exact_bits)`
    /// (`raw_bytes.len() * 6`) so the inner sequence reader stops before trailing byte-alignment pad bits.
    fn parse_wrap(
        &self,
        raw_bytes: &[u8],
        _ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        let (decoded, exact_bits) = dearmor_ais_payload_with_bits(raw_bytes)?;
        Ok(LayerParseInput::Transformed {
            data: decoded,
            orig_byte_offsets: None,
            orig_consumed_bytes: Some(raw_bytes.len()),
            data_bit_limit: Some(exact_bits),
        })
    }

    /// Encodes the unparsed inner binary `buffer` in-place into 6-bit ASCII armor.
    ///
    /// Uses `ctx.bit_length` when non-zero to avoid emitting extra armored characters for
    /// byte-alignment padding; falls back to `buffer.len() * 8` when `ctx.bit_length == 0`
    /// on a non-empty buffer.
    fn unparse_transform(
        &self,
        buffer: &mut Vec<u8>,
        ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        // Preserve exact bit_length from unparser when provided; otherwise encode all flushed bytes.
        let bit_len = if ctx.bit_length == 0 && !buffer.is_empty() {
            buffer.len().saturating_mul(8)
        } else {
            ctx.bit_length
        };
        *buffer = armor_ais_payload_bits(buffer, bit_len)?;
        Ok(())
    }
}
