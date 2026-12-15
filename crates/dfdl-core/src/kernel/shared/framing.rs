//! Direction-agnostic framing checks shared between parser and unparser.
//!
//! Normative reference: [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139), [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140), [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144).

use crate::error::{DFDLError, DFDLErrorCode, DFDLErrorKind, DFDLResult};

/// Ensures a `dfdl:bitOrder` switch only occurs on a byte boundary (§11.3, §11.4).
#[inline]
pub(crate) fn check_bit_order_byte_boundary(bit_pos: usize) -> DFDLResult<()> {
    let rem = bit_pos % 8;
    if rem != 0 {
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

/// Validates that a raw-byte pad character (`%#rXX;`) is not paired with a multi-byte encoding (§13.2).
pub(crate) fn check_raw_byte_pad_encoding(
    rb: u8,
    eff_enc: &crate::encoding::EncodingKind,
) -> DFDLResult<()> {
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
