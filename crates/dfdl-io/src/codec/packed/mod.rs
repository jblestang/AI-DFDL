//! Packed decimal, BCD, and IBM 4690 packed codecs for DFDL binary numbers.
//!
//! # Architecture Role
//!
//! This module lives in `crates/dfdl-core/src/codec` and provides stateless
//! byte-level parsers (`decode_*`) and serializers (`encode_*`) for the three
//! nibble-oriented binary number representations defined by DFDL 1.0:
//!
//! - **IBM Comp-3 Packed Decimal** (`dfdl:binaryNumberRep = "packed"`): two
//!   BCD decimal digits (`0..=9`) per byte in big-endian nibble order, with a
//!   trailing 4-bit sign nibble in the low nibble of the final byte.
//! - **Binary Coded Decimal (BCD)** (`dfdl:binaryNumberRep = "bcd"`): unsigned
//!   pairs of decimal digits (`0..=9`) per byte with no sign nibble, optionally
//!   left-padded with `0x00` bytes to a fixed minimum byte length.
//! - **IBM 4690 Packed Decimal** (`dfdl:binaryNumberRep = "ibm4690Packed"`):
//!   big-endian nibble stream starting with zero or more `0xF` filler nibbles,
//!   an optional leading `0xD` negative sign nibble, and one or more decimal
//!   digit nibbles (`0..=9`).
//!
//! # Wire Layout
//!
//! ```text
//! Comp-3 Packed : [d0|d1] [d2|d3] ... [dn|sign]   (sign in 0xA..=0xF or 0x0)
//! BCD           : [d0|d1] [d2|d3] ... [dm|dn]     (all nibbles in 0..=9)
//! IBM 4690      : [0xF]* [0xD]? [d0] [d1] ... [dn] (byte-aligned with leading 0xF)
//! ```
//!
//! # Key Invariants
//!
//! - String-returning decoders (`decode_packed_decimal_checked`,
//!   `decode_ibm4690_packed_str`) preserve arbitrary precision without `i64`
//!   overflow, normalizing zero values to `"0"` and stripping leading zeros.
//! - Integer-returning decoders (`decode_packed_decimal_with_signs`,
//!   `decode_packed_decimal`, `decode_ibm4690_packed`) parse magnitudes as
//!   `u64` and special-case `i64::MIN` so `-(2^63)` decodes without overflow.
//! - Default IBM Comp-3 sign nibbles are `(pos=0xC, neg=0xD, unsigned=0xF,
//!   zero=0xC)` unless overridden via `dfdl:binaryPackedSignCodes`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147)
//!   (Binary integer and decimal length representations)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
//!   (Properties specific to Number with Binary Representation)
//! - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
//!   (Packed decimal, BCD, and IBM 4690 packed representations)

use dfdl_types::error::{DFDLError, DFDLResult};

pub mod bcd;
pub mod comp3;
pub mod ibm4690;

pub use bcd::{encode_bcd, encode_bcd_digits};
pub use comp3::{
    decode_packed_decimal, decode_packed_decimal_checked, decode_packed_decimal_with_signs,
    encode_packed_decimal, encode_packed_decimal_with_signs, parse_packed_sign_codes,
    validate_packed_sign_nibble,
};
pub use ibm4690::{
    decode_ibm4690_packed, decode_ibm4690_packed_str, encode_ibm4690_packed,
    encode_ibm4690_packed_digits,
};

/// Parses an unsigned ASCII decimal digit string paired with a sign flag into `i64`.
///
/// Parses the magnitude as `u64` first so `-2^63` maps losslessly to `i64::MIN`
/// without premature overflow. Shared by both IBM Comp-3 and IBM 4690 decoders.
pub(super) fn parse_signed_digits_to_i64(
    is_neg: bool,
    digits: &str,
    overflow_msg: &'static str,
) -> DFDLResult<i64> {
    let abs_u64 = digits
        .parse::<u64>()
        .map_err(|_| DFDLError::arithmetic_overflow(overflow_msg))?;
    if is_neg {
        if abs_u64 == (i64::MIN as i128).unsigned_abs() as u64 {
            Ok(i64::MIN)
        } else if abs_u64 <= i64::MAX as u64 {
            (abs_u64 as i64)
                .checked_neg()
                .ok_or_else(|| DFDLError::arithmetic_overflow(overflow_msg))
        } else {
            Err(DFDLError::arithmetic_overflow(overflow_msg))
        }
    } else {
        i64::try_from(abs_u64).map_err(|_| DFDLError::arithmetic_overflow(overflow_msg))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies strict unsigned packed decimal rejects signed-zero nibble `0x0C` (DFDL §13.7.1).
    #[test]
    fn test_strict_unsigned_packed_rejects_signed_zero_nibble() {
        let policy = dfdl_types::BinaryNumberCheckPolicy::Strict;
        assert!(validate_packed_sign_nibble(0x0F, true, None, policy, false).is_ok());
        assert!(validate_packed_sign_nibble(0x0C, true, None, policy, false).is_err());
        assert!(validate_packed_sign_nibble(0x0C, true, None, policy, true).is_ok());
    }

    #[test]
    fn test_parse_signed_digits_to_i64_bounds_and_comp3_single_pass() {
        assert_eq!(
            parse_signed_digits_to_i64(true, "9223372036854775808", "ovf"),
            Ok(i64::MIN)
        );
        assert_eq!(
            parse_signed_digits_to_i64(false, "9223372036854775807", "ovf"),
            Ok(i64::MAX)
        );
        assert!(parse_signed_digits_to_i64(false, "9223372036854775808", "ovf").is_err());
        assert!(parse_signed_digits_to_i64(true, "9223372036854775809", "ovf").is_err());
        assert_eq!(
            decode_packed_decimal_with_signs(&[0x12, 0x3C], Some("C D F 0")),
            Ok(123)
        );
        assert_eq!(
            decode_packed_decimal_with_signs(&[0x00], Some("C D F 0")),
            Ok(0)
        );
        assert!(decode_packed_decimal_with_signs(&[0x12, 0x3E], Some("C D F 0")).is_err());
    }
}
