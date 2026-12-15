//! RFC 1952 GZIP compression layer extension.
//!
//! Provides transparent compression and decompression of wrapped DFDL sequence streams
//! with standard CRC-32 integrity validation.
//!
//! Normative reference: [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143), [Apache Daffodil Layers](https://daffodil.apache.org/layers/), [RFC 1952 (GZIP)](https://www.rfc-editor.org/rfc/rfc1952).

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::kernel::layer::{Layer, LayerParseContext, LayerParseInput, LayerUnparseContext};

/// Maximum allowed uncompressed output size from a single GZIP/DEFLATE layer (64 MiB).
pub const MAX_GZIP_DECOMPRESSED_BYTES: usize = 64 * 1024 * 1024;

/// Computes one reflected IEEE 802.3 CRC-32 lookup entry at compile time.
const fn crc32_entry(byte: u8) -> u32 {
    let mut crc = byte as u32;
    let mut bit: u32 = 0;
    while bit < 8 {
        let mask = (crc & 1).wrapping_neg();
        crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        bit = bit.saturating_add(1);
    }
    crc
}

macro_rules! build_crc32_table {
    ($($hi:expr),+ $(,)?) => {
        [
            $(
                crc32_entry($hi | 0x0), crc32_entry($hi | 0x1), crc32_entry($hi | 0x2), crc32_entry($hi | 0x3),
                crc32_entry($hi | 0x4), crc32_entry($hi | 0x5), crc32_entry($hi | 0x6), crc32_entry($hi | 0x7),
                crc32_entry($hi | 0x8), crc32_entry($hi | 0x9), crc32_entry($hi | 0xA), crc32_entry($hi | 0xB),
                crc32_entry($hi | 0xC), crc32_entry($hi | 0xD), crc32_entry($hi | 0xE), crc32_entry($hi | 0xF),
            )+
        ]
    };
}

/// Compile-time generated IEEE 802.3 CRC-32 lookup table (polynomial `0xEDB88320`).
const CRC32_TABLE: [u32; 256] = build_crc32_table!(
    0x00, 0x10, 0x20, 0x30,
    0x40, 0x50, 0x60, 0x70,
    0x80, 0x90, 0xA0, 0xB0,
    0xC0, 0xD0, 0xE0, 0xF0,
);

/// Computes the standard IEEE 802.3 32-bit Cyclic Redundancy Check (CRC-32).
#[must_use]
pub fn compute_crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in bytes {
        let idx = ((crc ^ (b as u32)) & 0xff) as usize;
        let entry = CRC32_TABLE.get(idx).copied().unwrap_or(0);
        crc = (crc >> 8) ^ entry;
    }
    !crc
}

/// Decompresses raw DEFLATE bytes without zlib or gzip wrappers, bounded by [`MAX_GZIP_DECOMPRESSED_BYTES`].
pub fn inflate_raw(bytes: &[u8]) -> DFDLResult<Vec<u8>> {
    miniz_oxide::inflate::decompress_to_vec_with_limit(bytes, MAX_GZIP_DECOMPRESSED_BYTES).map_err(|e| {
        if e.status == miniz_oxide::inflate::TINFLStatus::HasMoreOutput {
            let msg = alloc::format!(
                "Implementation Limit: DEFLATE decompression exceeded maximum output limit ({} bytes)",
                MAX_GZIP_DECOMPRESSED_BYTES
            );
            DFDLError::new(DFDLErrorKind::ImplementationLimit, &msg)
        } else {
            let msg = alloc::format!("Parse Error: DEFLATE decompression error: {:?}", e.status);
            DFDLError::new(DFDLErrorKind::Parse, &msg)
        }
    })
}

/// Compresses raw bytes using the raw DEFLATE algorithm.
#[must_use]
pub fn deflate_raw(bytes: &[u8], level: u8) -> Vec<u8> {
    miniz_oxide::deflate::compress_to_vec(bytes, level)
}

/// Decompresses an RFC 1952 GZIP stream member with an explicit output byte cap.
///
/// Validates the RFC 1952 header, tracks exact DEFLATE stream termination, and verifies both
/// the trailing CRC-32 checksum and modulo-2^32 uncompressed ISIZE. Returns `(decompressed_bytes,
/// consumed_compressed_bytes)` so any DFDL fields following the layer remain readable.
pub fn gzip_decompress_with_limit(bytes: &[u8], max_bytes: usize) -> DFDLResult<(Vec<u8>, usize)> {
    let mut decompressed = Vec::new();
    let mut member_start = 0usize;

    loop {
        let member_bytes = bytes.get(member_start..).unwrap_or(&[]);
        if member_bytes.len() < 18 {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Parse Error: Insufficient data for GZIP member header and trailer",
            ));
        }
        if member_bytes.first() != Some(&0x1f) || member_bytes.get(1) != Some(&0x8b) {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Parse Error: Invalid GZIP magic header (expected 0x1F, 0x8B)",
            ));
        }
        if member_bytes.get(2) != Some(&0x08) {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Parse Error: Unsupported GZIP compression method (only method 8 / DEFLATE supported)",
            ));
        }

        let flg = member_bytes.get(3).copied().unwrap_or(0);
        // RFC 1952 §2.3.1: reserved FLG bits 5..7 must be zero.
        if (flg & 0xE0) != 0 {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Parse Error: Invalid non-zero reserved GZIP FLG bits",
            ));
        }
        let mut offset = member_start.saturating_add(10);

        // FEXTRA flag
        if (flg & 0x04) != 0 {
            if offset.saturating_add(2) > bytes.len() {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Parse Error: Truncated GZIP FEXTRA length",
                ));
            }
            let xlen = u16::from_le_bytes([
                bytes.get(offset).copied().unwrap_or(0),
                bytes.get(offset.saturating_add(1)).copied().unwrap_or(0),
            ]) as usize;
            offset = offset.saturating_add(2).saturating_add(xlen);
        }

        // FNAME flag
        if (flg & 0x08) != 0 {
            while offset < bytes.len() && bytes.get(offset) != Some(&0) {
                offset = offset.saturating_add(1);
            }
            if offset >= bytes.len() {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Parse Error: Unterminated GZIP FNAME string",
                ));
            }
            offset = offset.saturating_add(1);
        }

        // FCOMMENT flag
        if (flg & 0x10) != 0 {
            while offset < bytes.len() && bytes.get(offset) != Some(&0) {
                offset = offset.saturating_add(1);
            }
            if offset >= bytes.len() {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Parse Error: Unterminated GZIP FCOMMENT string",
                ));
            }
            offset = offset.saturating_add(1);
        }

        // FHCRC flag (CRC16 = lower 16 bits of CRC32 over GZIP header up to offset)
        if (flg & 0x02) != 0 {
            if offset.saturating_add(2) > bytes.len() {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Parse Error: Truncated GZIP FHCRC header field",
                ));
            }
            let hdr_slice = bytes.get(member_start..offset).ok_or_else(|| {
                DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Parse Error: Invalid GZIP header range for FHCRC validation",
                )
            })?;
            let expected_fhcrc = (compute_crc32(hdr_slice) & 0xFFFF) as u16;
            let actual_fhcrc = u16::from_le_bytes([
                bytes.get(offset).copied().unwrap_or(0),
                bytes.get(offset.saturating_add(1)).copied().unwrap_or(0),
            ]);
            if actual_fhcrc != expected_fhcrc {
                let msg = alloc::format!(
                    "Parse Error: GZIP FHCRC mismatch (expected 0x{:04X}, got 0x{:04X})",
                    expected_fhcrc, actual_fhcrc
                );
                return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
            }
            offset = offset.saturating_add(2);
        }

        if offset.saturating_add(8) > bytes.len() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Parse Error: Truncated GZIP stream before compressed payload",
            ));
        }

        let member_out_start = decompressed.len();
        let mut state = miniz_oxide::inflate::stream::InflateState::new_boxed(miniz_oxide::DataFormat::Raw);
        let mut chunk = [0u8; 4096];
        let mut in_pos = offset;

        loop {
            let input_slice = bytes.get(in_pos..).unwrap_or(&[]);
            let res = miniz_oxide::inflate::stream::inflate(
                &mut state,
                input_slice,
                &mut chunk,
                miniz_oxide::MZFlush::None,
            );
            if res.bytes_written > 0 {
                let new_len = decompressed
                    .len()
                    .checked_add(res.bytes_written)
                    .ok_or_else(|| {
                        DFDLError::new_static(
                            DFDLErrorKind::ImplementationLimit,
                            "Implementation Limit: GZIP decompressed size overflow",
                        )
                    })?;
                if new_len > max_bytes {
                    let msg = alloc::format!(
                        "Implementation Limit: GZIP decompression exceeded maximum output limit ({} bytes)",
                        max_bytes
                    );
                    return Err(DFDLError::new(DFDLErrorKind::ImplementationLimit, &msg));
                }
                if let Some(written) = chunk.get(..res.bytes_written) {
                    decompressed.extend_from_slice(written);
                }
            }
            in_pos = in_pos.saturating_add(res.bytes_consumed);
            match res.status {
                Ok(miniz_oxide::MZStatus::StreamEnd) => break,
                Ok(miniz_oxide::MZStatus::Ok | miniz_oxide::MZStatus::NeedDict) => {
                    if res.bytes_consumed == 0 && res.bytes_written == 0 {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Parse Error: Truncated or malformed DEFLATE stream in GZIP layer",
                        ));
                    }
                }
                Err(err) => {
                    let msg = alloc::format!("Parse Error: DEFLATE decompression error: {:?}", err);
                    return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                }
            }
        }

        let trailer_end = in_pos.saturating_add(8);
        let trailer = bytes.get(in_pos..trailer_end).ok_or_else(|| {
            DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Parse Error: Truncated GZIP trailer (missing CRC-32 / ISIZE)",
            )
        })?;
        let expected_crc = u32::from_le_bytes([
            trailer.first().copied().unwrap_or(0),
            trailer.get(1).copied().unwrap_or(0),
            trailer.get(2).copied().unwrap_or(0),
            trailer.get(3).copied().unwrap_or(0),
        ]);
        let member_plain = decompressed.get(member_out_start..).unwrap_or(&[]);
        let actual_crc = compute_crc32(member_plain);
        if actual_crc != expected_crc {
            let msg = alloc::format!(
                "Parse Error: GZIP CRC-32 mismatch (expected 0x{:08X}, computed 0x{:08X})",
                expected_crc, actual_crc
            );
            return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
        }

        let expected_isize = u32::from_le_bytes([
            trailer.get(4).copied().unwrap_or(0),
            trailer.get(5).copied().unwrap_or(0),
            trailer.get(6).copied().unwrap_or(0),
            trailer.get(7).copied().unwrap_or(0),
        ]);
        let actual_isize = member_plain.len() as u32;
        if actual_isize != expected_isize {
            let msg = alloc::format!(
                "Parse Error: GZIP ISIZE mismatch (expected {}, decompressed {})",
                expected_isize, actual_isize
            );
            return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
        }

        member_start = trailer_end;
        if bytes.get(member_start..member_start.saturating_add(2)) != Some(&[0x1f, 0x8b]) {
            break;
        }
    }

    Ok((decompressed, member_start))
}

/// Decompresses an RFC 1952 GZIP stream member bounded by [`MAX_GZIP_DECOMPRESSED_BYTES`].
///
/// Returns `(decompressed_bytes, consumed_compressed_bytes)`.
pub fn gzip_decompress(bytes: &[u8]) -> DFDLResult<(Vec<u8>, usize)> {
    gzip_decompress_with_limit(bytes, MAX_GZIP_DECOMPRESSED_BYTES)
}

/// Compresses raw bytes into an RFC 1952 GZIP stream with checked allocation.
pub fn try_gzip_compress(bytes: &[u8], level: u8) -> DFDLResult<Vec<u8>> {
    let mut out = Vec::new();
    out.try_reserve(bytes.len().saturating_add(32)).map_err(|_| {
        DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit: Memory allocation failed compressing gzip layer",
        )
    })?;
    // 10-byte GZIP header
    out.extend_from_slice(&[0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff]);

    let deflated = deflate_raw(bytes, level);
    out.try_reserve(deflated.len().saturating_add(8)).map_err(|_| {
        DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit: Memory allocation failed writing gzip layer output",
        )
    })?;
    out.extend_from_slice(&deflated);

    let crc = compute_crc32(bytes);
    out.extend_from_slice(&crc.to_le_bytes());

    let isize = (bytes.len() as u32).to_le_bytes();
    out.extend_from_slice(&isize);

    Ok(out)
}

/// Compresses raw bytes into an RFC 1952 GZIP stream.
#[must_use]
pub fn gzip_compress(bytes: &[u8], level: u8) -> Vec<u8> {
    try_gzip_compress(bytes, level).unwrap_or_default()
}

/// Layer implementation for GZIP stream compression and decompression.
#[derive(Default)]
pub struct GzipLayer;

impl Layer for GzipLayer {
    fn name(&self) -> &'static str {
        "gzip"
    }

    fn matches_name(&self, name: &str) -> bool {
        let clean = name.split(':').next_back().unwrap_or(name);
        clean.eq_ignore_ascii_case("gzip")
    }

    fn parse_wrap(
        &self,
        raw_bytes: &[u8],
        _ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        let (decompressed, consumed_compressed) = gzip_decompress(raw_bytes)?;
        Ok(LayerParseInput::Transformed {
            data: decompressed,
            orig_byte_offsets: None,
            orig_consumed_bytes: Some(consumed_compressed),
            data_bit_limit: None,
        })
    }

    fn unparse_transform(
        &self,
        buffer: &mut Vec<u8>,
        ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        let level = ctx
            .variable_map
            .get_variable("compressionLevel")
            .and_then(|v| match v {
                dfdl_core::infoset::value::DfdlValue::Int(i) if *i >= 0 && *i <= 9 => Some(*i as u8),
                dfdl_core::infoset::value::DfdlValue::Short(s) if *s >= 0 && *s <= 9 => Some(*s as u8),
                dfdl_core::infoset::value::DfdlValue::Long(l) if *l >= 0 && *l <= 9 => Some(*l as u8),
                dfdl_core::infoset::value::DfdlValue::UnsignedInt(i) if *i <= 9 => Some(*i as u8),
                dfdl_core::infoset::value::DfdlValue::UnsignedShort(s) if *s <= 9 => Some(*s as u8),
                _ => None,
            })
            .unwrap_or(6);

        *buffer = try_gzip_compress(buffer, level)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_gzip_roundtrip_and_trailing_bytes_preserved() {
        let plain = b"Hello DFDL RFC 1952 GZIP Layer!";
        let mut combined = gzip_compress(plain, 6);
        let compressed_len = combined.len();
        combined.extend_from_slice(b"TRAILING_FIELD_DATA");

        let (decoded, consumed) = match gzip_decompress(&combined) {
            Ok(v) => v,
            Err(e) => {
                assert_eq!("ok", e.message.as_str());
                return;
            }
        };
        assert_eq!(decoded, plain);
        assert_eq!(consumed, compressed_len);
    }

    #[test]
    fn test_gzip_rejects_corrupt_crc_and_isize() {
        let plain = b"Integrity check payload";
        let compressed = gzip_compress(plain, 6);
        let len = compressed.len();

        let mut bad_crc = compressed.clone();
        if let Some(b) = bad_crc.get_mut(len.saturating_sub(8)) {
            *b ^= 0xFF;
        }
        assert!(matches!(
            gzip_decompress(&bad_crc),
            Err(ref e) if e.kind == DFDLErrorKind::Parse && e.message.as_str().contains("CRC-32")
        ));

        let mut bad_isize = compressed;
        if let Some(b) = bad_isize.get_mut(len.saturating_sub(4)) {
            *b ^= 0x01;
        }
        assert!(matches!(
            gzip_decompress(&bad_isize),
            Err(ref e) if e.kind == DFDLErrorKind::Parse && e.message.as_str().contains("ISIZE")
        ));
    }

    #[test]
    fn test_gzip_rejects_decompression_above_limit() {
        let plain = alloc::vec![b'A'; 4096];
        let compressed = gzip_compress(&plain, 6);
        let res = gzip_decompress_with_limit(&compressed, 1024);
        assert!(matches!(
            res,
            Err(ref e) if e.kind == DFDLErrorKind::ImplementationLimit
        ));
    }

    #[test]
    fn test_compute_crc32_standard_vector() {
        assert_eq!(compute_crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(compute_crc32(b""), 0x0000_0000);
    }

    #[test]
    fn test_gzip_rfc1952_flg_reserved_fhcrc_and_multi_member() {
        // 1. Reject reserved FLG bits (0xE0)
        let mut bad_flg = gzip_compress(b"abc", 6);
        if let Some(f) = bad_flg.get_mut(3) {
            *f = 0x20;
        }
        assert!(matches!(
            gzip_decompress(&bad_flg),
            Err(ref e) if e.kind == DFDLErrorKind::Parse && e.message.as_str().contains("reserved")
        ));

        // 2. Validate FHCRC (valid vs corrupt)
        let base = gzip_compress(b"hdr crc test", 6);
        let mut with_fhcrc = Vec::new();
        with_fhcrc.extend_from_slice(&[0x1f, 0x8b, 0x08, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff]);
        let fhcrc = (compute_crc32(&with_fhcrc) & 0xFFFF) as u16;
        with_fhcrc.extend_from_slice(&fhcrc.to_le_bytes());
        with_fhcrc.extend_from_slice(base.get(10..).unwrap_or(&[]));
        let (dec_ok, _) = gzip_decompress(&with_fhcrc).unwrap_or_default();
        assert_eq!(dec_ok, b"hdr crc test");

        if let Some(b) = with_fhcrc.get_mut(10) {
            *b ^= 0xFF;
        }
        assert!(matches!(
            gzip_decompress(&with_fhcrc),
            Err(ref e) if e.kind == DFDLErrorKind::Parse && e.message.as_str().contains("FHCRC")
        ));

        // 3. Concatenated multi-member stream + trailing raw non-gzip data
        let m1 = gzip_compress(b"first-", 6);
        let m2 = gzip_compress(b"second", 6);
        let mut multi = Vec::new();
        multi.extend_from_slice(&m1);
        multi.extend_from_slice(&m2);
        let total_gz_len = multi.len();
        multi.extend_from_slice(b"POST");
        let (dec_multi, consumed) = gzip_decompress(&multi).unwrap_or_default();
        assert_eq!(dec_multi, b"first-second");
        assert_eq!(consumed, total_gz_len);
    }
}
