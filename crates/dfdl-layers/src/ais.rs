//! AIS payload armoring layer extension (`aisPayloadArmor`, `aisPayloadArmoring`).
//!
//! Provides encoding/decoding for ITU-R M.1371 Automatic Identification System (AIS)
//! 6-bit ASCII payload armoring.
//!
//! Normative reference: [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143), [Apache Daffodil Layers](https://daffodil.apache.org/layers/).

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::kernel::layer::{Layer, LayerParseContext, LayerParseInput, LayerUnparseContext};

/// Decodes ITU-R M.1371 / NMEA 0183 6-bit ASCII payload armor into packed binary bytes
/// and returns `(decoded_bytes, exact_bit_length)`.
///
/// Each armored character maps to a 6-bit value (`0..=63`) and is packed MSBF into output bytes.
pub fn dearmor_ais_payload_with_bits(raw_bytes: &[u8]) -> DFDLResult<(Vec<u8>, usize)> {
    let out_cap = raw_bytes.len().saturating_mul(6).div_ceil(8);
    let mut out = Vec::new();
    out.try_reserve_exact(out_cap).map_err(|_| {
        DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit: Memory allocation failed decoding AIS payload armor",
        )
    })?;

    let mut acc: u16 = 0;
    let mut bits_in_acc: u8 = 0;
    for &c in raw_bytes {
        let six_bits = match c {
            0x30..=0x57 => c.saturating_sub(48),
            0x60..=0x77 => c.saturating_sub(56),
            _ => {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Parse Error: Invalid character in AIS 6-bit armored payload",
                ));
            }
        };
        acc = (acc << 6) | u16::from(six_bits);
        bits_in_acc = bits_in_acc.saturating_add(6);
        while bits_in_acc >= 8 {
            bits_in_acc = bits_in_acc.saturating_sub(8);
            out.push(((acc >> bits_in_acc) & 0xFF) as u8);
            let keep_mask = (1u16 << bits_in_acc).saturating_sub(1);
            acc &= keep_mask;
        }
    }
    if bits_in_acc > 0 {
        let pad_shift = 8u8.saturating_sub(bits_in_acc);
        out.push(((acc << pad_shift) & 0xFF) as u8);
    }
    Ok((out, raw_bytes.len().saturating_mul(6)))
}

/// Decodes ITU-R M.1371 / NMEA 0183 6-bit ASCII payload armor into packed binary bytes.
pub fn dearmor_ais_payload(raw_bytes: &[u8]) -> DFDLResult<Vec<u8>> {
    dearmor_ais_payload_with_bits(raw_bytes).map(|(bytes, _)| bytes)
}

/// Encodes binary bytes with an exact `bit_len` into ITU-R M.1371 / NMEA 0183 6-bit ASCII payload armor.
pub fn armor_ais_payload_bits(bytes: &[u8], bit_len: usize) -> DFDLResult<Vec<u8>> {
    let valid_bits = bit_len.min(bytes.len().saturating_mul(8));
    let target_chars = valid_bits.div_ceil(6);
    let mut out = Vec::new();
    out.try_reserve_exact(target_chars).map_err(|_| {
        DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit: Memory allocation failed encoding AIS payload armor",
        )
    })?;

    let encode_6bit = |v: u8| -> u8 {
        let masked = v & 0x3F;
        if masked < 40 {
            masked.saturating_add(48)
        } else {
            masked.saturating_add(56)
        }
    };

    let mut acc: u16 = 0;
    let mut bits_in_acc: u8 = 0;
    for &b in bytes {
        if out.len() >= target_chars {
            break;
        }
        acc = (acc << 8) | u16::from(b);
        bits_in_acc = bits_in_acc.saturating_add(8);
        while bits_in_acc >= 6 && out.len() < target_chars {
            bits_in_acc = bits_in_acc.saturating_sub(6);
            let sym = ((acc >> bits_in_acc) & 0x3F) as u8;
            out.push(encode_6bit(sym));
            let keep_mask = (1u16 << bits_in_acc).saturating_sub(1);
            acc &= keep_mask;
        }
    }
    if bits_in_acc > 0 && out.len() < target_chars {
        let pad_shift = 6u8.saturating_sub(bits_in_acc);
        let sym = ((acc << pad_shift) & 0x3F) as u8;
        out.push(encode_6bit(sym));
    }
    Ok(out)
}

/// Encodes binary bytes into ITU-R M.1371 / NMEA 0183 6-bit ASCII payload armor.
pub fn armor_ais_payload(bytes: &[u8]) -> DFDLResult<Vec<u8>> {
    armor_ais_payload_bits(bytes, bytes.len().saturating_mul(8))
}

/// Layer implementation for AIS payload armoring.
#[derive(Default)]
pub struct AisPayloadArmorLayer;

impl Layer for AisPayloadArmorLayer {
    fn name(&self) -> &'static str {
        "aisPayloadArmor"
    }

    fn matches_name(&self, name: &str) -> bool {
        let clean = name.split(':').next_back().unwrap_or(name);
        clean.eq_ignore_ascii_case("aispayloadarmor")
            || clean.eq_ignore_ascii_case("aispayloadarmoring")
    }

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

    fn unparse_transform(
        &self,
        buffer: &mut Vec<u8>,
        ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        let bit_len = if ctx.bit_length == 0 && !buffer.is_empty() {
            buffer.len().saturating_mul(8)
        } else {
            ctx.bit_length
        };
        *buffer = armor_ais_payload_bits(buffer, bit_len)?;
        Ok(())
    }
}
