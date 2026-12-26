//! Binary arbitrary-precision decimals and packed/BCD/IBM-4690 nibble encoding.

extern crate alloc;

use crate::UnparserEngine;
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::io::traits::ByteOrder;
use dfdl_sir::semantic::SemanticTerm;
use dfdl_sir::types::LengthKind;

use super::*;

impl<'a> UnparserEngine<'a> {
    /// Unparses a binary `xs:decimal` or `xs:integer` string into a signed or unsigned
    /// two's-complement bit field, scaling by `dfdl:binaryDecimalVirtualPoint` (`eff_vp`).
    ///
    /// Selects between two encoding paths:
    /// 1. **Arbitrary-precision byte path** (`target_bits > 64`, `lengthKind="prefixed"` without
    ///    explicit bit width, or byte-aligned fields with more than 15 scaled digits): converts
    ///    exact decimal digits to big-endian two's-complement bytes via
    ///    `decimal_digits_to_twos_complement_bytes`, handles non-byte-multiple leading `rem8`
    ///    bits with sign-preservation overflow checks, and emits bytes in `eff_byte_order`.
    /// 2. **Compact `i128`/`u64` path** (`<= 64` bits and `<= 15` digits): parses scaled digits
    ///    into `u128`/`i128`, validates range (including 1-bit signed `{-1, 0, 1}`), masks to
    ///    `target_bits`, and delegates to `write_ordered_binary_int`.
    ///
    /// # Arguments
    ///
    /// - `s`: Canonical decimal string from `DfdlValue::Decimal`.
    /// - `term`: Schema [`SemanticTerm`] owning length and framing properties.
    /// - `requested_bits_opt`: Explicit bit width if resolved (defaults to 32 bits when `None`
    ///   and not `Prefixed`).
    /// - `eff_vp`: Effective `dfdl:binaryDecimalVirtualPoint` scaling exponent.
    /// - `eff_signed`: Whether negative values are permitted (`dfdl:decimalSigned` / XSD type).
    /// - `eff_byte_order`: Resolved `dfdl:byteOrder` for arbitrary-precision byte emission.
    /// - `needs_byte_swap`: Byte-swap flag for `<= 64`-bit MSBF little-endian writes.
    ///
    /// # Returns
    ///
    /// `Ok(())` once the binary two's-complement field is written.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` for `lengthKind="implicit"` without explicit
    /// length, or `DFDLErrorKind::Unparse` on decimal scaling errors, negative unsigned values,
    /// or bit-width overflow.
    ///
    /// # Precision and Overflow Strategy
    ///
    /// Byte-aligned values longer than 15 decimal digits are routed through the arbitrary-precision
    /// path even when `target_bits <= 64`, avoiding any `u128`/`i128` edge ambiguity around
    /// intermediate scaling. Sub-byte-aligned fields (`rem8 != 0`) validate that all upper
    /// `(8 - rem8)` bits in the most-significant byte match the sign bit (`1` for negative signed,
    /// `0` otherwise) before emitting the `rem8`-bit prefix/suffix.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (`dfdl:binaryDecimalVirtualPoint`, `dfdl:decimalSigned`)
    pub(super) fn unparse_binary_decimal(
        &mut self,
        s: &str,
        term: &SemanticTerm,
        spec: BinaryDecimalSpec,
    ) -> DFDLResult<()> {
        let BinaryDecimalSpec {
            requested_bits_opt,
            eff_vp,
            eff_signed,
            eff_byte_order,
            needs_byte_swap,
        } = spec;
        let eff_len_kind = self.eff_length_kind(term);
        // Binary xs:decimal/xs:integer has no fixed implicit width; require explicit or prefixed length.
        if eff_len_kind == LengthKind::Implicit && requested_bits_opt.is_none() {
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                "Schema Definition Error: lengthKind=\"implicit\" is not supported for binary xs:decimal/xs:integer",
            ));
        }
        // Prefixed fields without a fixed bit width serialize to minimal byte length.
        let is_prefixed_unbounded =
            eff_len_kind == LengthKind::Prefixed && requested_bits_opt.is_none();
        // Default implicit binary decimal width is 32 bits when not overridden.
        let target_bits = requested_bits_opt.unwrap_or(32);
        // Scale decimal string by `eff_vp` without floating-point loss of precision.
        let (is_neg, scaled_digits) = dfdl_core::util::scale_decimal_string_exact(s, eff_vp)?;
        // Route > 64-bit, unbounded prefixed, or > 15-digit byte-aligned values through big-int bytes.
        let is_large_or_exact = target_bits > 64
            || is_prefixed_unbounded
            || (target_bits.is_multiple_of(8) && scaled_digits.len() > 15);
        if is_large_or_exact {
            let is_be = eff_byte_order == ByteOrder::BigEndian;
            // Prefixed unbounded decimals emit minimal two's-complement bytes in target byte order.
            if is_prefixed_unbounded {
                let bytes = decimal_digits_to_twos_complement_bytes(
                    is_neg,
                    &scaled_digits,
                    None,
                    eff_signed,
                    is_be,
                )?;
                // Write minimal byte representation verbatim to bitstream.
                for byte in bytes {
                    self.writer.write_bits(byte as u64, 8)?;
                }
                return Ok(());
            }
            // Fixed-width arbitrary-precision path: generate big-endian bytes of `ceil(target_bits / 8)`.
            let num_bytes = target_bits.div_ceil(8);
            let bytes = decimal_digits_to_twos_complement_bytes(
                is_neg,
                &scaled_digits,
                Some(num_bytes),
                eff_signed,
                true,
            )?;
            // Check whether `target_bits` falls on an exact byte boundary or leaves a partial top byte.
            let rem8 = target_bits.checked_rem(8).unwrap_or(0);
            if rem8 == 0 {
                // Byte-aligned width: emit bytes forward for big-endian or reversed for little-endian.
                if is_be {
                    for &byte in &bytes {
                        self.writer.write_bits(byte as u64, 8)?;
                    }
                } else {
                    for &byte in bytes.iter().rev() {
                        self.writer.write_bits(byte as u64, 8)?;
                    }
                }
            } else if let Some((&first, rest)) = bytes.split_first() {
                // Non-byte-multiple width: verify discarded upper `(8 - rem8)` bits preserve sign/zero.
                let mask = 1u8.checked_shl(rem8 as u32).unwrap_or(0).wrapping_sub(1);
                let top_mask = !mask;
                // Highest active bit inside the `rem8`-bit field acts as the two's-complement sign bit.
                let sign_bit = 1u8.checked_shl(rem8.saturating_sub(1) as u32).unwrap_or(0);
                let overflows = if eff_signed {
                    if is_neg {
                        // Negative values must have all discarded bits = 1 and active sign bit = 1.
                        (first & top_mask) != top_mask || (first & sign_bit) == 0
                    } else {
                        // Non-negative signed values must have discarded bits = 0 and active sign bit = 0.
                        (first & top_mask) != 0 || (first & sign_bit) != 0
                    }
                } else {
                    // Unsigned values only require discarded upper bits to be zero.
                    (first & top_mask) != 0
                };
                // Report overflow if any significant magnitude or sign bit would be lost.
                if overflows {
                    return Err(DFDLError::unparse(
                        dfdl_core::UnparseKind::ValueOutOfRange,
                        &alloc::format!(
                            "Unparse Error: Decimal value '{}' overflows {}-bit binary field",
                            s,
                            target_bits
                        ),
                    ));
                }
                // Write the partial `rem8` MSB chunk before full bytes (BE) or after reversed bytes (LE).
                if is_be {
                    // Big-endian: emit the partial top `rem8` bits first, then full trailing octets.
                    self.writer.write_bits((first & mask) as u64, rem8)?;
                    for &byte in rest {
                        self.writer.write_bits(byte as u64, 8)?;
                    }
                } else {
                    // Little-endian: emit least-significant full octets first, then the partial `rem8` MSB bits.
                    for &byte in rest.iter().rev() {
                        self.writer.write_bits(byte as u64, 8)?;
                    }
                    self.writer.write_bits((first & mask) as u64, rem8)?;
                }
            }
            return Ok(());
        }
        // Compact <= 64-bit path: parse scaled magnitude into u128 and apply sign in i128.
        let abs_u128 = scaled_digits.parse::<u128>().map_err(|_| {
            DFDLError::unparse(
                dfdl_core::UnparseKind::ValueOutOfRange,
                &alloc::format!(
                    "Unparse Error: Decimal value '{}' overflows {}-bit binary field",
                    s,
                    target_bits
                ),
            )
        })?;
        // Unsigned binary decimals cannot represent negative non-zero values.
        if !eff_signed && is_neg && abs_u128 > 0 {
            return Err(DFDLError::unparse_static(
                dfdl_core::UnparseKind::ValueOutOfRange,
                "Unparse Error: Negative value cannot be unparsed as unsigned binary decimal",
            ));
        }
        // Convert unsigned magnitude to signed `i128` (negating when `is_neg` is true).
        let val_i128 = i128::try_from(abs_u128)
            .ok()
            .and_then(|v| if is_neg { v.checked_neg() } else { Some(v) })
            .ok_or_else(|| {
                DFDLError::unparse(
                    dfdl_core::UnparseKind::ValueOutOfRange,
                    &alloc::format!(
                        "Unparse Error: Decimal value '{}' overflows {}-bit binary field",
                        s,
                        target_bits
                    ),
                )
            })?;
        // Verify `val_i128` fits within `target_bits` according to signedness.
        let fits = if eff_signed {
            if target_bits == 1 {
                // DFDL §13.7.1 / Daffodil ExplicitTests.tdml (outOfRangeLengthBinaryDecimal5/6):
                // 1-bit signed fields permit 0, 1, or -1 unless 1-bit signed ints are disallowed.
                val_i128 == -1 || val_i128 == 0 || val_i128 == 1
            } else {
                // Standard two's-complement signed range: [-2^(target_bits-1), 2^(target_bits-1) - 1].
                let shift = target_bits.saturating_sub(1);
                let limit = 1i128.checked_shl(shift as u32).unwrap_or(i128::MAX);
                let min = limit.saturating_neg();
                let max = limit.saturating_sub(1);
                val_i128 >= min && val_i128 <= max
            }
        } else {
            // Unsigned binary range: [0, 2^target_bits - 1] (capped at u64::MAX when 64 bits).
            let max = if target_bits >= 64 {
                u64::MAX as i128
            } else {
                (1i128 << target_bits).saturating_sub(1)
            };
            val_i128 >= 0 && val_i128 <= max
        };
        if !fits {
            return Err(DFDLError::unparse(
                dfdl_core::UnparseKind::ValueOutOfRange,
                &alloc::format!(
                    "Unparse Error: Decimal value '{}' overflows {}-bit binary field",
                    s,
                    target_bits
                ),
            ));
        }
        // Mask off sign-extension bits above `target_bits` for sub-64-bit signed values.
        let raw_u64 = if target_bits >= 64 {
            val_i128 as u64
        } else {
            (val_i128 as u64) & ((1u64 << target_bits).wrapping_sub(1))
        };
        self.write_ordered_binary_int(raw_u64, target_bits, needs_byte_swap)
    }
}

/// Extracts `(is_negative, scaled_digits)` for Packed, IBM4690, and BCD unparsing without `f64`.
///
/// Integer `DfdlValue` variants format their exact unsigned magnitude via `unsigned_abs()`
/// (ignoring `virtual_point` because integers have no fractional digits), whereas `Decimal`
/// and `String` variants invoke `dfdl_core::util::scale_decimal_string_exact` to shift the
/// decimal point by `virtual_point` cleanly in base-10.
///
/// # Arguments
///
/// - `val`: Numeric, decimal, or string `DfdlValue` to decompose.
/// - `virtual_point`: Effective `dfdl:binaryDecimalVirtualPoint` applied to `Decimal`/`String`.
/// - `rep_label`: Representation name included in unsupported-type error messages.
///
/// # Returns
///
/// Tuple `(is_negative, ascii_digits)` with unsigned ASCII decimal digits and sign flag.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Unparse` if `val` is a non-numeric type (e.g., `Float`, `Boolean`,
/// `HexBinary`, or calendar) or if `scale_decimal_string_exact` rejects invalid decimal text.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (`dfdl:binaryDecimalVirtualPoint`)
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177)
pub(super) fn val_to_scaled_decimal_parts(
    val: &DfdlValue,
    virtual_point: i32,
    rep_label: &str,
) -> DFDLResult<(bool, alloc::string::String)> {
    match val {
        // Signed integer primitives convert via `unsigned_abs()` to avoid `MIN` negation overflow.
        DfdlValue::Int(v) => Ok((*v < 0, alloc::format!("{}", v.unsigned_abs()))),
        DfdlValue::Long(v) => Ok((*v < 0, alloc::format!("{}", v.unsigned_abs()))),
        DfdlValue::Short(v) => Ok((*v < 0, alloc::format!("{}", v.unsigned_abs()))),
        DfdlValue::Byte(v) => Ok((*v < 0, alloc::format!("{}", v.unsigned_abs()))),
        // Unsigned integer primitives are always non-negative (`is_neg = false`).
        DfdlValue::UnsignedInt(v) => Ok((false, alloc::format!("{}", v))),
        DfdlValue::UnsignedLong(v) => Ok((false, alloc::format!("{}", v))),
        DfdlValue::UnsignedShort(v) => Ok((false, alloc::format!("{}", v))),
        DfdlValue::UnsignedByte(v) => Ok((false, alloc::format!("{}", v))),
        // Decimal/string inputs perform exact string-based scaling by `virtual_point`.
        DfdlValue::Decimal(s) | DfdlValue::String(s) => {
            dfdl_core::util::scale_decimal_string_exact(s, virtual_point)
        }
        // Non-numeric values cannot be encoded as packed/BCD decimal digits.
        _ => Err(DFDLError::unparse(
            dfdl_core::UnparseKind::ConversionFailed,
            &alloc::format!("Cannot unparse {:?} as {}", val, rep_label),
        )),
    }
}

/// Converts scaled integer digits `(is_neg, digits)` into two's-complement bytes, checking overflow.
///
/// Performs exact base-10 to base-256 conversion by repeated division by 256 so arbitrary-width
/// `xs:decimal` and `xs:integer` elements (> 64 bits) never lose precision. Handles:
/// - Twos-complement negation (inserting a `0x00` headroom byte before bitwise-NOT + 1 when the
///   magnitude's MSB is set and is not an exact power of two `0x80 0x00..`).
/// - Positive sign-bit disambiguation (prepending `0x00` when `signed == true` and MSB is set).
/// - Fixed-length sign/zero extension or leading-byte truncation with overflow verification
///   when `num_bytes` is `Some(target_len)`.
/// - Byte-order reversal when `is_be` is `false`.
///
/// # Arguments
///
/// - `is_neg`: `true` if the value is negative (`digits == "0"` is treated as non-negative).
/// - `digits`: Unsigned ASCII decimal digit string (already scaled by virtual decimal point).
/// - `num_bytes`: Optional fixed output byte width (`Some(n)`) or `None` for minimal length
///   (used for unbounded `lengthKind="prefixed"` decimals).
/// - `signed`: Whether the binary representation is signed (`dfdl:decimalSigned`).
/// - `is_be`: `true` for big-endian byte order, `false` for little-endian.
///
/// # Returns
///
/// `Vec<u8>` containing the two's-complement (or unsigned) binary representation in `is_be` order.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Unparse` if a negative non-zero value is passed with `signed == false`,
/// or if the encoded byte sequence overflows `num_bytes`.
///
/// # Base-256 Long Division & Sign Extension
///
/// Base-10 digits are iteratively divided by `256` (`cur = rem * 10 + d`) to extract
/// little-endian base-256 bytes without intermediate integer width limits. After reversing
/// to big-endian, negative magnitudes are two's-complemented, positive signed values with
/// bit 7 set gain a leading `0x00`, and fixed-length truncation validates that all discarded
/// upper bytes are redundant sign/zero extensions.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (Arbitrary-precision two's-complement binary decimals)
pub use dfdl_core::codec::decimal::decimal_digits_to_twos_complement_bytes;
