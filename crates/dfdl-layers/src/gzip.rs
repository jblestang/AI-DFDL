//! RFC 1952 GZIP compression layer extension.
//!
//! Provides transparent compression and decompression of wrapped DFDL sequence streams
//! with standard RFC 1952 header validation, multi-member concatenation support,
//! CRC-32 integrity checks, and modulo-2^32 `ISIZE` verification.
//!
//! # Architecture Role
//!
//! `GzipLayer` implements `Layer` and is registered in [`crate::register_all`] under
//! the canonical name `"gzip"` (matching QNames such as `dfdlx:gzip` case-insensitively).
//! - During **parsing** (`parse_wrap`), it decompresses one or more concatenated GZIP members
//!   into a `LayerParseInput::Transformed` buffer and reports `orig_consumed_bytes` so
//!   subsequent DFDL elements after the layered sequence resume at the exact post-trailer byte.
//! - During **unparsing** (`unparse_transform`), it inspects the `compressionLevel` DFDL
//!   variable (valid range `0..=9`, defaulting to `6`) and replaces the unparsed sequence
//!   buffer with a single RFC 1952 GZIP member.
//!
//! # Key Invariants
//!
//! - `#![no_std]` compatible via `alloc::vec::Vec` and `alloc::format!`.
//! - Bounded decompression: `MAX_GZIP_DECOMPRESSED_BYTES` (64 MiB) or a caller-specified
//!   `max_bytes` cap protects against decompression bombs (`DFDLErrorKind::ImplementationLimit`).
//! - Strict RFC 1952 validation: rejects non-DEFLATE methods, non-zero reserved `FLG` bits,
//!   corrupt `FHCRC` header checksums, truncated streams, and trailer `CRC32`/`ISIZE` mismatches.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Sequence groups & layering)
//! - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045) (Processing errors & implementation limits)
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) (Layer extension framework)
//! - [RFC 1952 (GZIP)](https://www.rfc-editor.org/rfc/rfc1952) (GZIP file format specification)

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::kernel::layer::{Layer, LayerParseContext, LayerParseInput, LayerUnparseContext};

/// Maximum allowed uncompressed output size from a single GZIP/DEFLATE layer (64 MiB).
///
/// Enforced by [`inflate_raw`] and [`gzip_decompress`] to bound memory allocation when
/// parsing untrusted or malformed compressed streams, surfacing
/// `DFDLErrorKind::ImplementationLimit` if exceeded.
pub const MAX_GZIP_DECOMPRESSED_BYTES: usize = 64 * 1024 * 1024;

/// Computes one reflected IEEE 802.3 CRC-32 lookup entry at compile time.
///
/// Uses the bit-reversed IEEE 802.3 / RFC 1952 polynomial `0xEDB8_8320` (corresponding to
/// normal polynomial `0x04C1_1DB7`) to evaluate all 8 bit shifts for a single byte index.
///
/// # Arguments
///
/// * `byte` - Unsigned 8-bit table index (`0..=255`).
///
/// # Returns
///
/// The 32-bit reflected CRC-32 table entry for `byte`.
///
/// # Normative References
///
/// - [RFC 1952 (GZIP)](https://www.rfc-editor.org/rfc/rfc1952) (§8.1.1.6 CRC-32 algorithm)
const fn crc32_entry(byte: u8) -> u32 {
    // Seed the shift register with the zero-extended input byte.
    let mut crc = byte as u32;
    let mut bit: u32 = 0;
    // Perform 8 LSB-first polynomial division steps without branching.
    while bit < 8 {
        // Produce `0xFFFF_FFFF` when LSB is 1, or `0x0000_0000` when LSB is 0.
        let mask = (crc & 1).wrapping_neg();
        crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        bit = bit.saturating_add(1);
    }
    crc
}

/// Compile-time helper macro expanding 16 high-nibble rows into a 256-entry CRC-32 table.
///
/// Invokes [`crc32_entry`] for each nibble combination `$hi | 0x0..=0xF` in row-major order.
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
///
/// Indexed by `((crc ^ byte) & 0xFF) as usize` during byte-at-a-time CRC-32 updates.
const CRC32_TABLE: [u32; 256] = build_crc32_table!(
    0x00, 0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80, 0x90, 0xA0, 0xB0, 0xC0, 0xD0, 0xE0, 0xF0,
);

/// Computes the standard IEEE 802.3 32-bit Cyclic Redundancy Check (CRC-32).
///
/// Applies standard `0xFFFF_FFFF` pre-conditioning and post-inversion over all input bytes.
/// Used both for RFC 1952 `CRC32` trailer verification and `FHCRC` (lower 16 bits).
///
/// # Arguments
///
/// * `bytes` - Input byte slice to checksum (0-based byte indexing).
///
/// # Returns
///
/// The 32-bit CRC-32 checksum (e.g., `0xCBF4_3926` for `b"123456789"`).
///
/// # Normative References
///
/// - [RFC 1952 (GZIP)](https://www.rfc-editor.org/rfc/rfc1952) (§2.3.1, §8.1.1.6)
#[must_use]
pub fn compute_crc32(bytes: &[u8]) -> u32 {
    // Pre-condition register to all ones per IEEE 802.3 / RFC 1952.
    let mut crc = 0xffff_ffffu32;
    for &b in bytes {
        // XOR low byte of current CRC with input byte to form the 8-bit table index.
        let idx = ((crc ^ (b as u32)) & 0xff) as usize;
        // Use checked `.get()` to satisfy `#![forbid(unsafe_code)]` and panic-free style.
        let entry = CRC32_TABLE.get(idx).copied().unwrap_or(0);
        crc = (crc >> 8) ^ entry;
    }
    // Post-condition by inverting all 32 bits.
    !crc
}

/// Decompresses raw DEFLATE bytes without zlib or gzip wrappers, bounded by [`MAX_GZIP_DECOMPRESSED_BYTES`].
///
/// Wraps `miniz_oxide::inflate::decompress_to_vec_with_limit` and maps decompression
/// status codes into DFDL-typed errors.
///
/// # Arguments
///
/// * `bytes` - Raw RFC 1951 DEFLATE compressed byte stream.
///
/// # Returns
///
/// Uncompressed payload bytes on success.
///
/// # Errors
///
/// * `DFDLErrorKind::ImplementationLimit` - Decompressed output would exceed [`MAX_GZIP_DECOMPRESSED_BYTES`].
/// * `DFDLErrorKind::Parse` - Input is truncated, corrupt, or invalid raw DEFLATE data.
///
/// # Normative References
///
/// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045) (Processing errors & limits)
pub fn inflate_raw(bytes: &[u8]) -> DFDLResult<Vec<u8>> {
    miniz_oxide::inflate::decompress_to_vec_with_limit(bytes, MAX_GZIP_DECOMPRESSED_BYTES).map_err(|e| {
        // Distinguish output cap exhaustion from malformed compressed bitstreams.
        if e.status == miniz_oxide::inflate::TINFLStatus::HasMoreOutput {
            let msg = alloc::format!(
                "Implementation Limit: DEFLATE decompression exceeded maximum output limit ({} bytes)",
                MAX_GZIP_DECOMPRESSED_BYTES
            );
            DFDLError::limit(dfdl_core::LimitKind::LayerBufferLen, &msg)
        } else {
            let msg = alloc::format!("Parse Error: DEFLATE decompression error: {:?}", e.status);
            DFDLError::parse(dfdl_core::ParseKind::LayerError, &msg)
        }
    })
}

/// Compresses raw bytes using raw RFC 1951 DEFLATE with fallible allocation and no panic paths.
///
/// Heap-allocates `CompressorOxide` so embedded `#![no_std]` stacks are protected, grows the
/// output buffer fallibly via `try_reserve`, caps output at `MAX_GZIP_DECOMPRESSED_BYTES + 65_536`,
/// and returns `DFDLErrorKind::Unparse` on unexpected `TDEFLStatus` instead of panicking.
pub fn try_deflate_raw(bytes: &[u8], level: u8) -> DFDLResult<Vec<u8>> {
    use miniz_oxide::deflate::core::{
        compress, create_comp_flags_from_zip_params, CompressorOxide, TDEFLFlush, TDEFLStatus,
    };
    if bytes.len() > MAX_GZIP_DECOMPRESSED_BYTES {
        return Err(DFDLError::limit_static(
            dfdl_core::LimitKind::LayerBufferLen,
            "Implementation Limit: DEFLATE input exceeded maximum supported size",
        ));
    }
    let max_out = MAX_GZIP_DECOMPRESSED_BYTES.saturating_add(65_536);
    let clamped_level = level.min(10);
    let flags = create_comp_flags_from_zip_params(i32::from(clamped_level), 0, 0);
    // Box the compressor state so large hash/window tables do not exhaust #![no_std] stacks.
    let mut compressor = alloc::boxed::Box::new(CompressorOxide::new(flags));
    let init_cap = (bytes.len() / 2).max(64).min(max_out);
    let mut output = Vec::new();
    output.try_reserve_exact(init_cap).map_err(|_| {
        DFDLError::limit_static(
            dfdl_core::LimitKind::OutOfMemory,
            "Implementation Limit: Memory allocation failed initializing DEFLATE output buffer",
        )
    })?;
    output.resize(init_cap, 0u8);

    let mut input = bytes;
    let mut out_pos: usize = 0;
    loop {
        let out_slice = output.get_mut(out_pos..).ok_or_else(|| {
            DFDLError::internal_invariant_static(
                "Internal Invariant: DEFLATE output cursor exceeded buffer length",
            )
        })?;
        let (status, bytes_in, bytes_out) =
            compress(&mut compressor, input, out_slice, TDEFLFlush::Finish);
        out_pos = out_pos.checked_add(bytes_out).ok_or_else(|| {
            DFDLError::limit_static(
                dfdl_core::LimitKind::LayerBufferLen,
                "Implementation Limit: DEFLATE output length overflow",
            )
        })?;
        match status {
            TDEFLStatus::Done => {
                output.truncate(out_pos);
                return Ok(output);
            }
            TDEFLStatus::Okay if bytes_in <= input.len() => {
                input = input.get(bytes_in..).unwrap_or(&[]);
                let free = output.len().saturating_sub(out_pos);
                if free < 32 {
                    let next_len = output.len().checked_mul(2).unwrap_or(max_out).min(max_out);
                    if next_len <= output.len() {
                        return Err(DFDLError::limit_static(dfdl_core::LimitKind::LayerBufferLen,
                            "Implementation Limit: DEFLATE compressed output exceeded maximum limit",
                        ));
                    }
                    let extra = next_len.saturating_sub(output.len());
                    output.try_reserve_exact(extra).map_err(|_| {
                        DFDLError::limit_static(
                            dfdl_core::LimitKind::OutOfMemory,
                            "Implementation Limit: Memory allocation failed growing DEFLATE buffer",
                        )
                    })?;
                    output.resize(next_len, 0u8);
                } else if bytes_in == 0 && bytes_out == 0 {
                    return Err(DFDLError::unparse_static(
                        dfdl_core::UnparseKind::LayerError,
                        "Unparse Error: DEFLATE compression stalled without making progress",
                    ));
                }
            }
            _ => {
                return Err(DFDLError::unparse_static(
                    dfdl_core::UnparseKind::LayerError,
                    "Unparse Error: DEFLATE compression failed unexpectedly",
                ));
            }
        }
    }
}

/// Compresses raw bytes using the raw DEFLATE algorithm.
///
/// Infallible convenience wrapper around [`try_deflate_raw`] that returns an empty vector on
/// error or allocation failure. Prefer [`try_deflate_raw`] on fallible paths.
#[must_use]
pub fn deflate_raw(bytes: &[u8], level: u8) -> Vec<u8> {
    try_deflate_raw(bytes, level).unwrap_or_default()
}

/// Decompresses an RFC 1952 GZIP stream member with an explicit output byte cap.
///
/// Supports single-member and concatenated multi-member GZIP streams per RFC 1952 §2.2.
/// For each member, validates the 10-byte fixed header, skips/validates optional header
/// extensions (`FEXTRA`, `FNAME`, `FCOMMENT`, `FHCRC`), streams the raw DEFLATE payload to
/// locate its exact end offset, and verifies the 8-byte little-endian `CRC32` and modulo-2^32
/// `ISIZE` trailer.
///
/// # Arguments
///
/// * `bytes` - Input slice starting at byte offset 0 of the first GZIP member; may contain
///   arbitrary non-GZIP trailing DFDL data after the final member's trailer.
/// * `max_bytes` - Cumulative maximum uncompressed output size in bytes across all members.
///
/// # Returns
///
/// `Ok((decompressed_bytes, consumed_compressed_bytes))` where `consumed_compressed_bytes`
/// is the exact byte offset immediately following the last parsed member's 8-byte trailer,
/// ensuring any subsequent DFDL fields remain aligned and readable.
///
/// # Errors
///
/// * `DFDLErrorKind::Parse` - Input is shorter than 18 bytes, lacks the `0x1F 0x8B` magic ID,
///   uses an unsupported compression method (`!= 0x08`), sets reserved `FLG` bits (`0xE0`),
///   truncates optional header fields, fails `FHCRC` verification, has a corrupt/truncated
///   DEFLATE stream, or fails trailer `CRC32` / `ISIZE` validation.
/// * `DFDLErrorKind::ImplementationLimit` - Cumulative uncompressed size overflows `usize` or
///   exceeds `max_bytes`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Layer stream consumption)
/// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045) (Parse errors & limits)
/// - [RFC 1952 (GZIP)](https://www.rfc-editor.org/rfc/rfc1952) (§2.2–§2.3.1 member format)
pub fn gzip_decompress_with_limit(bytes: &[u8], max_bytes: usize) -> DFDLResult<(Vec<u8>, usize)> {
    // Accumulates concatenated plaintext across all GZIP members in the stream.
    let mut decompressed = Vec::new();
    // 0-based byte offset in `bytes` where the current GZIP member begins.
    let mut member_start = 0usize;

    // Iterate over one or more concatenated RFC 1952 GZIP members.
    loop {
        let member_bytes = bytes.get(member_start..).unwrap_or(&[]);
        // Minimum valid GZIP member is 18 bytes: 10-byte header + 0-byte payload + 8-byte trailer.
        if member_bytes.len() < 18 {
            return Err(DFDLError::parse_static(
                dfdl_core::ParseKind::LayerError,
                "Parse Error: Insufficient data for GZIP member header and trailer",
            ));
        }
        // RFC 1952 §2.3.1: ID1 = 0x1F, ID2 = 0x8B identify the GZIP format.
        if member_bytes.first() != Some(&0x1f) || member_bytes.get(1) != Some(&0x8b) {
            return Err(DFDLError::parse_static(
                dfdl_core::ParseKind::LayerError,
                "Parse Error: Invalid GZIP magic header (expected 0x1F, 0x8B)",
            ));
        }
        // RFC 1952 §2.3.1: CM = 8 denotes DEFLATE; methods 0..=7 are reserved.
        if member_bytes.get(2) != Some(&0x08) {
            return Err(DFDLError::parse_static(dfdl_core::ParseKind::LayerError,
                "Parse Error: Unsupported GZIP compression method (only method 8 / DEFLATE supported)",
            ));
        }

        let flg = member_bytes.get(3).copied().unwrap_or(0);
        // RFC 1952 §2.3.1: reserved FLG bits 5..7 must be zero.
        if (flg & 0xE0) != 0 {
            return Err(DFDLError::parse_static(
                dfdl_core::ParseKind::LayerError,
                "Parse Error: Invalid non-zero reserved GZIP FLG bits",
            ));
        }
        // Advance past the fixed 10-byte header (ID1, ID2, CM, FLG, MTIME[4], XFL, OS).
        let mut offset = member_start.saturating_add(10);

        // FEXTRA flag (bit 2, 0x04): 2-byte little-endian XLEN followed by XLEN extra bytes.
        if (flg & 0x04) != 0 {
            if offset.saturating_add(2) > bytes.len() {
                return Err(DFDLError::parse_static(
                    dfdl_core::ParseKind::InsufficientData,
                    "Parse Error: Truncated GZIP FEXTRA length",
                ));
            }
            let xlen = u16::from_le_bytes([
                bytes.get(offset).copied().unwrap_or(0),
                bytes.get(offset.saturating_add(1)).copied().unwrap_or(0),
            ]) as usize;
            // Skip past the 2-byte XLEN field and the XLEN-byte extra subfield payload.
            offset = offset.saturating_add(2).saturating_add(xlen);
        }

        // FNAME flag (bit 3, 0x08): NUL-terminated original file name (ISO 8859-1).
        if (flg & 0x08) != 0 {
            while offset < bytes.len() && bytes.get(offset) != Some(&0) {
                offset = offset.saturating_add(1);
            }
            if offset >= bytes.len() {
                return Err(DFDLError::parse_static(
                    dfdl_core::ParseKind::LayerError,
                    "Parse Error: Unterminated GZIP FNAME string",
                ));
            }
            // Consume the terminating NUL byte.
            offset = offset.saturating_add(1);
        }

        // FCOMMENT flag (bit 4, 0x10): NUL-terminated file comment (ISO 8859-1).
        if (flg & 0x10) != 0 {
            while offset < bytes.len() && bytes.get(offset) != Some(&0) {
                offset = offset.saturating_add(1);
            }
            if offset >= bytes.len() {
                return Err(DFDLError::parse_static(
                    dfdl_core::ParseKind::LayerError,
                    "Parse Error: Unterminated GZIP FCOMMENT string",
                ));
            }
            // Consume the terminating NUL byte.
            offset = offset.saturating_add(1);
        }

        // FHCRC flag (bit 1, 0x02): 2-byte CRC16 = lower 16 bits of CRC32 over header bytes [member_start..offset].
        if (flg & 0x02) != 0 {
            if offset.saturating_add(2) > bytes.len() {
                return Err(DFDLError::parse_static(
                    dfdl_core::ParseKind::InsufficientData,
                    "Parse Error: Truncated GZIP FHCRC header field",
                ));
            }
            let hdr_slice = bytes.get(member_start..offset).ok_or_else(|| {
                DFDLError::parse_static(
                    dfdl_core::ParseKind::InsufficientData,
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
                    expected_fhcrc,
                    actual_fhcrc
                );
                return Err(DFDLError::parse(dfdl_core::ParseKind::LayerError, &msg));
            }
            // Advance past the 2-byte FHCRC field to reach the compressed DEFLATE stream.
            offset = offset.saturating_add(2);
        }

        // Ensure at least 8 bytes remain for the mandatory trailing CRC32 + ISIZE fields
        // (and implicitly verify FEXTRA XLEN did not jump past the end of `bytes`).
        if offset.saturating_add(8) > bytes.len() {
            return Err(DFDLError::parse_static(
                dfdl_core::ParseKind::InsufficientData,
                "Parse Error: Truncated GZIP stream before compressed payload",
            ));
        }

        // Record start index of this member's output so per-member CRC32/ISIZE can be checked.
        let member_out_start = decompressed.len();
        // Use streaming raw DEFLATE so `inflate()` stops at the exact end of the compressed
        // block without consuming the 8-byte GZIP trailer or any trailing DFDL data.
        let mut state =
            miniz_oxide::inflate::stream::InflateState::new_boxed(miniz_oxide::DataFormat::Raw);
        let mut chunk = [0u8; 4096];
        let mut in_pos = offset;

        // Stream DEFLATE chunks until `MZStatus::StreamEnd` or an error/stall occurs.
        loop {
            let input_slice = bytes.get(in_pos..).unwrap_or(&[]);
            let res = miniz_oxide::inflate::stream::inflate(
                &mut state,
                input_slice,
                &mut chunk,
                miniz_oxide::MZFlush::None,
            );
            if res.bytes_written > 0 {
                // Guard against `usize` overflow before comparing against `max_bytes`.
                let new_len = decompressed
                    .len()
                    .checked_add(res.bytes_written)
                    .ok_or_else(|| {
                        DFDLError::limit_static(
                            dfdl_core::LimitKind::LayerBufferLen,
                            "Implementation Limit: GZIP decompressed size overflow",
                        )
                    })?;
                if new_len > max_bytes {
                    let msg = alloc::format!(
                        "Implementation Limit: GZIP decompression exceeded maximum output limit ({} bytes)",
                        max_bytes
                    );
                    return Err(DFDLError::limit(dfdl_core::LimitKind::LayerBufferLen, &msg));
                }
                if let Some(written) = chunk.get(..res.bytes_written) {
                    decompressed.try_reserve(written.len()).map_err(|_| {
                        DFDLError::limit_static(dfdl_core::LimitKind::OutOfMemory,
                            "Implementation Limit: Memory allocation failed growing GZIP output buffer",
                        )
                    })?;
                    decompressed.extend_from_slice(written);
                }
            }
            // Advance input cursor by the exact number of compressed bytes consumed this step.
            in_pos = in_pos.saturating_add(res.bytes_consumed);
            match res.status {
                Ok(miniz_oxide::MZStatus::StreamEnd) => break,
                Ok(miniz_oxide::MZStatus::Ok | miniz_oxide::MZStatus::NeedDict) => {
                    // If the inflater neither consumed input nor produced output, the stream
                    // is truncated before reaching its final DEFLATE block (`BFINAL=1`).
                    if res.bytes_consumed == 0 && res.bytes_written == 0 {
                        return Err(DFDLError::parse_static(
                            dfdl_core::ParseKind::InsufficientData,
                            "Parse Error: Truncated or malformed DEFLATE stream in GZIP layer",
                        ));
                    }
                }
                Err(err) => {
                    let msg = alloc::format!("Parse Error: DEFLATE decompression error: {:?}", err);
                    return Err(DFDLError::parse(
                        dfdl_core::ParseKind::InsufficientData,
                        &msg,
                    ));
                }
            }
        }

        // Read the 8-byte RFC 1952 trailer immediately following the DEFLATE stream:
        // bytes [0..4] = CRC32 (LE), bytes [4..8] = ISIZE (LE).
        let trailer_end = in_pos.saturating_add(8);
        let trailer = bytes.get(in_pos..trailer_end).ok_or_else(|| {
            DFDLError::parse_static(
                dfdl_core::ParseKind::InsufficientData,
                "Parse Error: Truncated GZIP trailer (missing CRC-32 / ISIZE)",
            )
        })?;
        let expected_crc = u32::from_le_bytes([
            trailer.first().copied().unwrap_or(0),
            trailer.get(1).copied().unwrap_or(0),
            trailer.get(2).copied().unwrap_or(0),
            trailer.get(3).copied().unwrap_or(0),
        ]);
        // Validate CRC-32 strictly over the current member's decompressed bytes.
        let member_plain = decompressed.get(member_out_start..).unwrap_or(&[]);
        let actual_crc = compute_crc32(member_plain);
        if actual_crc != expected_crc {
            let msg = alloc::format!(
                "Parse Error: GZIP CRC-32 mismatch (expected 0x{:08X}, computed 0x{:08X})",
                expected_crc,
                actual_crc
            );
            return Err(DFDLError::parse(dfdl_core::ParseKind::LayerError, &msg));
        }

        // Validate ISIZE: RFC 1952 §2.3.1 specifies uncompressed size modulo 2^32 (`as u32`).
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
                expected_isize,
                actual_isize
            );
            return Err(DFDLError::parse(dfdl_core::ParseKind::LayerError, &msg));
        }

        // Advance `member_start` past this member's trailer; continue if another GZIP magic
        // header (`0x1F, 0x8B`) begins immediately, otherwise return trailing data untouched.
        member_start = trailer_end;
        if bytes.get(member_start..member_start.saturating_add(2)) != Some(&[0x1f, 0x8b]) {
            break;
        }
    }

    Ok((decompressed, member_start))
}

/// Decompresses an RFC 1952 GZIP stream member bounded by [`MAX_GZIP_DECOMPRESSED_BYTES`].
///
/// Convenience wrapper over [`gzip_decompress_with_limit`] using the default 64 MiB cap.
///
/// # Arguments
///
/// * `bytes` - Input slice beginning with an RFC 1952 GZIP member.
///
/// # Returns
///
/// `Ok((decompressed_bytes, consumed_compressed_bytes))` on success.
///
/// # Errors
///
/// Propagates `DFDLErrorKind::Parse` or `DFDLErrorKind::ImplementationLimit` from
/// [`gzip_decompress_with_limit`].
pub fn gzip_decompress(bytes: &[u8]) -> DFDLResult<(Vec<u8>, usize)> {
    gzip_decompress_with_limit(bytes, MAX_GZIP_DECOMPRESSED_BYTES)
}

/// Compresses raw bytes into an RFC 1952 GZIP stream with checked allocation.
///
/// Emits a minimal 10-byte RFC 1952 header (`FLG = 0x00`, `MTIME = 0`, `XFL = 0`, `OS = 0xFF`),
/// followed by the raw DEFLATE payload and the 8-byte little-endian `CRC32` + `ISIZE` trailer.
///
/// # Arguments
///
/// * `bytes` - Uncompressed input bytes to wrap in a GZIP member.
/// * `level` - DEFLATE compression level (`0..=9`, where `6` is standard default).
///
/// # Returns
///
/// A complete, single-member RFC 1952 GZIP byte vector.
///
/// # Errors
///
/// * `DFDLErrorKind::ImplementationLimit` - Checked `Vec::try_reserve` fails due to memory
///   exhaustion.
///
/// # Normative References
///
/// - [RFC 1952 (GZIP)](https://www.rfc-editor.org/rfc/rfc1952) (§2.3.1 header & trailer layout)
pub fn try_gzip_compress(bytes: &[u8], level: u8) -> DFDLResult<Vec<u8>> {
    if bytes.len() > MAX_GZIP_DECOMPRESSED_BYTES {
        return Err(DFDLError::limit_static(
            dfdl_core::LimitKind::OutOfMemory,
            "Implementation Limit: GZIP input exceeded maximum supported size",
        ));
    }
    let mut out = Vec::new();
    // Pre-reserve an initial capacity estimate (payload + header/trailer headroom) safely.
    out.try_reserve(bytes.len().saturating_add(32))
        .map_err(|_| {
            DFDLError::limit_static(
                dfdl_core::LimitKind::OutOfMemory,
                "Implementation Limit: Memory allocation failed compressing gzip layer",
            )
        })?;
    // 10-byte GZIP header: ID1=0x1F, ID2=0x8B, CM=0x08 (DEFLATE), FLG=0x00, MTIME=0, XFL=0, OS=0xFF (unknown).
    out.extend_from_slice(&[0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff]);

    // Compress payload with fallible raw DEFLATE and reserve space for payload + 8-byte trailer.
    let deflated = try_deflate_raw(bytes, level)?;
    out.try_reserve(deflated.len().saturating_add(8))
        .map_err(|_| {
            DFDLError::limit_static(
                dfdl_core::LimitKind::OutOfMemory,
                "Implementation Limit: Memory allocation failed writing gzip layer output",
            )
        })?;
    out.extend_from_slice(&deflated);

    // Append 4-byte little-endian IEEE 802.3 CRC-32 of the uncompressed input.
    let crc = compute_crc32(bytes);
    out.extend_from_slice(&crc.to_le_bytes());

    // Append 4-byte little-endian ISIZE (uncompressed byte length modulo 2^32).
    let isize = (bytes.len() as u32).to_le_bytes();
    out.extend_from_slice(&isize);

    Ok(out)
}

/// Compresses raw bytes into an RFC 1952 GZIP stream.
///
/// Infallible convenience wrapper around [`try_gzip_compress`] that returns an empty
/// `Vec<u8>` if memory reservation fails. Prefer [`try_gzip_compress`] on fallible paths.
///
/// # Arguments
///
/// * `bytes` - Uncompressed payload slice.
/// * `level` - DEFLATE compression level (`0..=9`).
///
/// # Returns
///
/// GZIP-encoded bytes, or an empty vector on allocation failure.
#[must_use]
pub fn gzip_compress(bytes: &[u8], level: u8) -> Vec<u8> {
    try_gzip_compress(bytes, level).unwrap_or_default()
}

/// DFDL layer extension for RFC 1952 GZIP stream compression and decompression.
///
/// Stateless marker struct implementing [`Layer`] for `dfdlx:layer="gzip"`.
/// When wrapping a DFDL `<xs:sequence>`, parsing decompresses the compressed byte stream
/// for the inner sequence, and unparsing compresses the serialized inner sequence bytes
/// using the optional `compressionLevel` DFDL variable.
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Sequence groups)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) (Built-in `gzip` layer)
/// - [RFC 1952 (GZIP)](https://www.rfc-editor.org/rfc/rfc1952)
#[derive(Default)]
pub struct GzipLayer;

impl Layer for GzipLayer {
    /// Returns the canonical layer identifier `"gzip"`.
    fn name(&self) -> &'static str {
        "gzip"
    }

    /// Matches `"gzip"` or any QName whose local part equals `"gzip"` case-insensitively.
    ///
    /// # Arguments
    ///
    /// * `name` - Layer name or QName from `dfdlx:layer` (e.g., `"gzip"` or `"dfdlx:gzip"`).
    fn matches_name(&self, name: &str) -> bool {
        // Strip optional XML namespace prefix (e.g., `dfdlx:`) before comparing local name.
        let clean = name.split(':').next_back().unwrap_or(name);
        clean.eq_ignore_ascii_case("gzip")
    }

    /// Decompresses `raw_bytes` into a transformed sub-reader buffer for the inner DFDL sequence.
    ///
    /// # Arguments
    ///
    /// * `raw_bytes` - Slice of raw compressed input bytes starting at the layer boundary.
    /// * `_ctx` - Layer parse context (unused because GZIP does not read/write DFDL variables on parse).
    ///
    /// # Returns
    ///
    /// [`LayerParseInput::Transformed`] containing the decompressed bytes and exact
    /// `orig_consumed_bytes` so the parent reader advances past the GZIP trailer.
    ///
    /// # Errors
    ///
    /// Propagates any [`DFDLError`] from [`gzip_decompress`].
    fn parse_wrap(
        &self,
        raw_bytes: &[u8],
        _ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        let (decompressed, consumed_compressed) = gzip_decompress(raw_bytes)?;
        // Return transformed stream without a 1:1 byte offset map; advance parent stream by
        // the exact number of compressed member bytes consumed (`orig_consumed_bytes`).
        Ok(LayerParseInput::Transformed {
            data: decompressed,
            orig_byte_offsets: None,
            orig_consumed_bytes: Some(consumed_compressed),
            data_bit_limit: None,
        })
    }

    /// Compresses the unparsed inner sequence `buffer` in place as an RFC 1952 GZIP member.
    ///
    /// Reads the optional `compressionLevel` variable from `ctx.variable_map` (accepting
    /// integer types in `0..=9`; defaults to `6` when absent or out of range).
    ///
    /// # Arguments
    ///
    /// * `buffer` - Mutable byte buffer holding the unparsed inner sequence; replaced in place
    ///   with the GZIP-compressed output.
    /// * `ctx` - Layer unparse context providing access to the active `VariableMap`.
    ///
    /// # Errors
    ///
    /// Propagates `DFDLErrorKind::ImplementationLimit` if [`try_gzip_compress`] fails to allocate.
    fn unparse_transform(
        &self,
        buffer: &mut Vec<u8>,
        ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        // Resolve optional `compressionLevel` DFDL variable with full lifecycle validation.
        // Absent (undeclared) defaults to `6`; declared-but-undefined raises SchemaDefinition;
        // non-integer or out-of-range (`!= 0..=9`) raises Unparse error.
        let level = match ctx
            .variable_map
            .read_variable_opt("compressionLevel", false)?
        {
            None => 6u8,
            Some(v) => {
                use dfdl_core::infoset::value::DfdlValue;
                let parsed: Option<i128> = match v {
                    DfdlValue::Byte(n) => Some(i128::from(n)),
                    DfdlValue::Short(n) => Some(i128::from(n)),
                    DfdlValue::Int(n) => Some(i128::from(n)),
                    DfdlValue::Long(n) => Some(i128::from(n)),
                    DfdlValue::UnsignedByte(n) => Some(i128::from(n)),
                    DfdlValue::UnsignedShort(n) => Some(i128::from(n)),
                    DfdlValue::UnsignedInt(n) => Some(i128::from(n)),
                    DfdlValue::UnsignedLong(n) => Some(i128::from(n)),
                    DfdlValue::Decimal(s) => s.trim().parse::<i128>().ok(),
                    _ => None,
                };
                match parsed {
                    Some(n) if (0..=9).contains(&n) => n as u8,
                    _ => {
                        return Err(DFDLError::unparse_static(dfdl_core::UnparseKind::LayerError,
                            "Unparse Error: gzip compressionLevel variable must be an integer in 0..=9",
                        ));
                    }
                }
            }
        };

        // Replace plaintext buffer with the single-member RFC 1952 GZIP representation.
        *buffer = try_gzip_compress(buffer, level)?;
        Ok(())
    }
}

/// Unit tests covering RFC 1952 GZIP framing, CRC-32 vectors, multi-member streams, and limits.
#[cfg(test)]
mod tests {
    use super::*;

    use dfdl_core::error::DFDLErrorKind;
    /// Verifies compress/decompress roundtrip and exact consumption when trailing data follows.
    #[test]
    fn test_gzip_roundtrip_and_trailing_bytes_preserved() {
        // Arrange: compress payload and append non-GZIP trailing bytes simulating post-layer fields.
        let plain = b"Hello DFDL RFC 1952 GZIP Layer!";
        let mut combined = gzip_compress(plain, 6);
        let compressed_len = combined.len();
        combined.extend_from_slice(b"TRAILING_FIELD_DATA");

        // Act: decompress from the start of the combined buffer.
        let (decoded, consumed) = match gzip_decompress(&combined) {
            Ok(v) => v,
            Err(e) => {
                assert_eq!("ok", e.message.as_str());
                return;
            }
        };
        // Assert: plaintext matches and `consumed` stops right before `TRAILING_FIELD_DATA`.
        assert_eq!(decoded, plain);
        assert_eq!(consumed, compressed_len);
    }

    /// Verifies that corrupting either the trailer CRC-32 or ISIZE yields a `Parse` error.
    #[test]
    fn test_gzip_rejects_corrupt_crc_and_isize() {
        // Arrange: produce a valid GZIP member and record its total length.
        let plain = b"Integrity check payload";
        let compressed = gzip_compress(plain, 6);
        let len = compressed.len();

        // Act & Assert (CRC-32): flip bits at `len - 8` (first byte of CRC32 trailer field).
        let mut bad_crc = compressed.clone();
        if let Some(b) = bad_crc.get_mut(len.saturating_sub(8)) {
            *b ^= 0xFF;
        }
        assert!(matches!(
            gzip_decompress(&bad_crc),
            Err(ref e) if e.kind == DFDLErrorKind::Parse && e.message.as_str().contains("CRC-32")
        ));

        // Act & Assert (ISIZE): flip LSB at `len - 4` (first byte of ISIZE trailer field).
        let mut bad_isize = compressed;
        if let Some(b) = bad_isize.get_mut(len.saturating_sub(4)) {
            *b ^= 0x01;
        }
        assert!(matches!(
            gzip_decompress(&bad_isize),
            Err(ref e) if e.kind == DFDLErrorKind::Parse && e.message.as_str().contains("ISIZE")
        ));
    }

    /// Verifies that exceeding `max_bytes` during decompression raises `ImplementationLimit`.
    #[test]
    fn test_gzip_rejects_decompression_above_limit() {
        // Arrange: compress a 4 KiB payload that exceeds a 1 KiB limit once inflated.
        let plain = alloc::vec![b'A'; 4096];
        let compressed = gzip_compress(&plain, 6);
        // Act: decompress with a 1024-byte cap.
        let res = gzip_decompress_with_limit(&compressed, 1024);
        // Assert: rejected with `DFDLErrorKind::ImplementationLimit`.
        assert!(matches!(
            res,
            Err(ref e) if e.kind == DFDLErrorKind::ImplementationLimit
        ));
    }

    /// Verifies [`compute_crc32`] against the standard ASCII `"123456789"` and empty test vectors.
    #[test]
    fn test_compute_crc32_standard_vector() {
        // Standard IEEE 802.3 check value (`0xCBF43926`) and empty-slice identity (`0x00000000`).
        assert_eq!(compute_crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(compute_crc32(b""), 0x0000_0000);
    }

    /// Verifies RFC 1952 reserved `FLG` rejection, `FHCRC` validation, and multi-member parsing.
    #[test]
    fn test_gzip_rfc1952_flg_reserved_fhcrc_and_multi_member() {
        // 1. Reject reserved FLG bits (0xE0): set bit 5 (`0x20`) in byte 3.
        let mut bad_flg = gzip_compress(b"abc", 6);
        if let Some(f) = bad_flg.get_mut(3) {
            *f = 0x20;
        }
        assert!(matches!(
            gzip_decompress(&bad_flg),
            Err(ref e) if e.kind == DFDLErrorKind::Parse && e.message.as_str().contains("reserved")
        ));

        // 2. Validate FHCRC (valid vs corrupt): construct header with `FLG = 0x02` and 2-byte CRC16.
        let base = gzip_compress(b"hdr crc test", 6);
        let mut with_fhcrc = Vec::new();
        with_fhcrc.extend_from_slice(&[0x1f, 0x8b, 0x08, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff]);
        let fhcrc = (compute_crc32(&with_fhcrc) & 0xFFFF) as u16;
        with_fhcrc.extend_from_slice(&fhcrc.to_le_bytes());
        // Splice DEFLATE payload and trailer from `base` after its 10-byte header.
        with_fhcrc.extend_from_slice(base.get(10..).unwrap_or(&[]));
        let (dec_ok, _) = gzip_decompress(&with_fhcrc).unwrap_or_default();
        assert_eq!(dec_ok, b"hdr crc test");

        // Corrupt byte 10 (first byte of FHCRC) and confirm `Parse` error mentioning `FHCRC`.
        if let Some(b) = with_fhcrc.get_mut(10) {
            *b ^= 0xFF;
        }
        assert!(matches!(
            gzip_decompress(&with_fhcrc),
            Err(ref e) if e.kind == DFDLErrorKind::Parse && e.message.as_str().contains("FHCRC")
        ));

        // 3. Concatenated multi-member stream + trailing raw non-gzip data (`b"POST"`).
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

    /// Regression test for `AUD-009`: `try_deflate_raw` round-trips across levels 0..=9,
    /// undefined `compressionLevel` raises `SchemaDefinition`, and out-of-range raises `Unparse`.
    #[test]
    fn test_aud009_gzip_fallible_deflate_and_compression_level_validation() {
        use dfdl_core::expr::variables::VariableMap;
        use dfdl_core::infoset::value::{DfdlSimpleType, DfdlValue};
        use dfdl_core::types::QName;

        let payload = b"DFDL layer fallible DEFLATE roundtrip payload 0123456789";
        for level in 0u8..=9 {
            let compressed = match try_deflate_raw(payload, level) {
                Ok(c) => c,
                Err(e) => {
                    assert_eq!("ok", e.message.as_str());
                    return;
                }
            };
            let decompressed = match inflate_raw(&compressed) {
                Ok(d) => d,
                Err(e) => {
                    assert_eq!("ok", e.message.as_str());
                    return;
                }
            };
            assert_eq!(decompressed, payload);
        }

        let layer = GzipLayer;
        // Declared-but-undefined `compressionLevel` must fail with SchemaDefinition.
        let mut undef_vars = VariableMap::new();
        undef_vars.define_variable(QName::local("compressionLevel"), DfdlSimpleType::Int, None);
        let mut ctx_undef = LayerUnparseContext {
            variable_map: &mut undef_vars,
            bit_length: 0,
        };
        let mut buf = payload.to_vec();
        assert!(matches!(
            layer.unparse_transform(&mut buf, &mut ctx_undef),
            Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition
        ));

        // Out-of-range `compressionLevel = 10` must fail with Unparse.
        let mut bad_vars = VariableMap::new();
        bad_vars.define_variable(
            QName::local("compressionLevel"),
            DfdlSimpleType::UnsignedByte,
            Some(DfdlValue::UnsignedByte(10)),
        );
        let mut ctx_bad = LayerUnparseContext {
            variable_map: &mut bad_vars,
            bit_length: 0,
        };
        let mut buf2 = payload.to_vec();
        assert!(matches!(
            layer.unparse_transform(&mut buf2, &mut ctx_bad),
            Err(ref e) if e.kind == DFDLErrorKind::Unparse
        ));
    }

    #[test]
    fn gzip_compress_roundtrip_levels_and_incompressible() {
        // Pseudo-random incompressible buffer exercised across all levels + clamped level 255.
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut random_buf = Vec::with_capacity(4096);
        for _ in 0..4096 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            random_buf.push((state & 0xff) as u8);
        }
        for sample in [b"".as_slice(), random_buf.as_slice()] {
            for level in (0u8..=9).chain(core::iter::once(255u8)) {
                let gz = match try_gzip_compress(sample, level) {
                    Ok(g) => g,
                    Err(e) => {
                        assert_eq!("ok", e.message.as_str());
                        return;
                    }
                };
                let (plain, consumed) = match gzip_decompress_with_limit(&gz, 64 * 1024) {
                    Ok(res) => res,
                    Err(e) => {
                        assert_eq!("ok", e.message.as_str());
                        return;
                    }
                };
                assert_eq!(consumed, gz.len());
                assert_eq!(plain, sample);
            }
        }
    }
}
