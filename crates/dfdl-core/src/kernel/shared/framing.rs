//! Direction-agnostic framing checks shared between parser and unparser.
//!
//! # Architecture Role
//! Centralizes bit-alignment and raw-byte padding invariants enforced symmetrically by
//! both the parser and unparser kernels, preventing parse/unparse drift on framing rules.
//!
//! # Key Invariants
//! - `dfdl:bitOrder` transitions are checked against 0-based stream bit offsets and must
//!   fall on an exact byte boundary (`bit_pos % 8 == 0`).
//! - Raw-byte pad character entities (`%#rXX;`) are only permitted when the effective
//!   encoding's code-unit width (`encoding_unit_bits`) is at most 8 bits.
//! - Successful checks perform zero heap allocations; error paths format contextual
//!   Schema Definition Error diagnostics.
//!
//! # Normative References
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL string literals and raw-byte entities)
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:byteOrder`)
//! - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (`dfdl:bitOrder`)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and framing)
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text representation padding properties)

use crate::error::{DFDLError, DFDLErrorCode, DFDLErrorKind, DFDLResult};

/// Ensures a `dfdl:bitOrder` switch only occurs on a byte boundary.
///
/// DFDL forbids changing `dfdl:bitOrder` mid-byte because bit-significance ordering
/// (`mostSignificantBitFirst` vs. `leastSignificantBitFirst`) governs how bits are packed
/// within each byte. Any misaligned transition is a Runtime Schema Definition Error.
///
/// # Arguments
/// - `bit_pos`: Current 0-based absolute bit position in the input or output bitstream.
///
/// # Returns
/// `Ok(())` when `bit_pos` is byte-aligned (`bit_pos % 8 == 0`).
///
/// # Errors
/// Returns `DFDLErrorKind::SchemaDefinition` tagged with `DFDLErrorCode::NotByteAligned`
/// when `bit_pos % 8 != 0`.
///
/// # Normative References
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
#[inline]
pub(crate) fn check_bit_order_byte_boundary(bit_pos: usize) -> DFDLResult<()> {
    // Compute the 0-based intra-byte bit offset (0..=7).
    let rem = bit_pos % 8;
    if rem != 0 {
        // Report 1-based intra-byte bit offset (1..=8) in the SDE diagnostic and attach
        // `NotByteAligned` so callers can distinguish alignment SDEs from general SDEs.
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Runtime Schema Definition Error: Can only change bitOrder on a byte boundary (dfdl:bitOrder). Bit position {} is not on a byte boundary",
                rem.saturating_add(1)
            ),
        )
        .with_code(DFDLErrorCode::NotByteAligned));
    }
    Ok(())
}

/// Validates that a raw-byte pad character (`%#rXX;`) is not paired with a multi-byte encoding.
///
/// Raw-byte entities specify a single byte (`0x00..=0xFF`), which cannot represent a valid
/// code unit in encodings whose minimum unit exceeds 8 bits (such as UTF-16 or UTF-32).
/// Single-byte and sub-byte encodings (`encoding_unit_bits <= 8`) are accepted.
///
/// # Arguments
/// - `rb`: Raw byte value (`0x00..=0xFF`) decoded from a `%#rXX;` DFDL string literal.
/// - `eff_enc`: Effective `EncodingKind` resolved for the enclosing element or delimiter.
///
/// # Returns
/// `Ok(())` if `encoding_unit_bits(eff_enc) <= 8`.
///
/// # Errors
/// Returns `DFDLErrorKind::SchemaDefinition` when `encoding_unit_bits(eff_enc) > 8`.
///
/// # Normative References
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071)
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160)
pub(crate) fn check_raw_byte_pad_encoding(
    rb: u8,
    eff_enc: &crate::encoding::EncodingKind,
) -> DFDLResult<()> {
    // Reject encodings whose minimum code unit is wider than one byte (e.g., UTF-16, UTF-32).
    if crate::encoding::encoding_unit_bits(eff_enc) > 8 {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: Raw byte pad character (%#r{:02X};) is not allowed for multi-byte encoding '{}'",
                rb, eff_enc
            ),
        ));
    }
    Ok(())
}
