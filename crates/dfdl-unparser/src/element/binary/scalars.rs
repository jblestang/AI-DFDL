//! Binary integer, boolean, IEEE-754 float, hexBinary, and string unparsing.

extern crate alloc;

use crate::UnparserEngine;
use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_sir::semantic::SemanticTerm;
use dfdl_sir::types::{BinaryFloatRep, BinaryNumberRep, LengthKind, LengthUnits};

use super::decimal_packed::val_to_scaled_decimal_parts;
use super::*;

/// Returns `true` when an already-coerced scalar value fits cleanly inside a fixed `bits`
/// binary slot without triggering range-overflow or 1-bit signed integer errors.
///
/// Used by pre-unparse planning and fast-path checks to confirm whether a scalar `DfdlValue`
/// matches both the expected `DfdlSimpleType` variant and the exact bit-width bounds before
/// committing bits to the output stream.
///
/// # Arguments
///
/// - `val`: Coerced scalar value to inspect.
/// - `simple_type`: Schema simple type assigned to the target element.
/// - `bits`: Target binary field width in bits (0-based counts are handled by integer helpers;
///   floats require 32, doubles require 64, booleans require `1..=32`).
/// - `is_ovc`: `true` if the element uses `dfdl:outputValueCalc`, allowing signed fields to
///   accept unsigned bit-pattern magnitudes up to `2^bits - 1`.
/// - `disallow_1bit_signed`: When `true`, 1-bit signed binary integers are rejected to enforce
///   strict two's-complement sign-bit rules.
///
/// # Returns
///
/// `true` if `val` conforms to `simple_type` and fits within `bits` without error; `false`
/// for mismatched variants, out-of-range magnitudes, or non-numeric/non-boolean simple types.
///
/// # Bit-Width Rules by Type
///
/// - `Float`: requires exactly `32` bits (ignores `is_ovc` and `disallow_1bit_signed`).
/// - `Double`: requires exactly `64` bits (ignores `is_ovc` and `disallow_1bit_signed`).
/// - `Boolean`: requires `1..=32` bits (all boolean values fit any valid bit slot).
/// - `Byte` / `Short` / `Int` / `Long` and `Unsigned*`: delegated to `check_binary_int_fits_bits`,
///   inverting `disallow_1bit_signed` into `allow_1bit_signed` and forwarding `is_ovc` so
///   outputValueCalc bit-fields accept unsigned bit-pattern upper bounds.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172)
pub(crate) fn binary_value_fits_exact_bits(
    val: &DfdlValue,
    simple_type: dfdl_core::infoset::DfdlSimpleType,
    bits: usize,
    is_ovc: bool,
    disallow_1bit_signed: bool,
) -> bool {
    use dfdl_core::infoset::DfdlSimpleType;
    match simple_type {
        // IEEE/IBM390 single-precision floats are strictly 32 bits.
        DfdlSimpleType::Float => matches!(val, DfdlValue::Float(_)) && bits == 32,
        // IEEE/IBM390 double-precision floats are strictly 64 bits.
        DfdlSimpleType::Double => matches!(val, DfdlValue::Double(_)) && bits == 64,
        // Binary xs:boolean supports explicit bit lengths in the inclusive range 1..=32.
        DfdlSimpleType::Boolean => matches!(val, DfdlValue::Boolean(_)) && (1..=32).contains(&bits),
        // All 8-to-64-bit signed and unsigned integer simple types delegate to range checking.
        DfdlSimpleType::Byte
        | DfdlSimpleType::Short
        | DfdlSimpleType::Int
        | DfdlSimpleType::Long
        | DfdlSimpleType::UnsignedByte
        | DfdlSimpleType::UnsignedShort
        | DfdlSimpleType::UnsignedInt
        | DfdlSimpleType::UnsignedLong => {
            check_binary_int_fits_bits(val, bits, !disallow_1bit_signed, is_ovc).is_ok()
        }
        // Other simple types (strings, decimals, hexBinary, calendars) are not fixed-slot scalars here.
        _ => false,
    }
}

/// Verifies that a binary integer `val` fits in an explicit `bits`-bit two's-complement or
/// unsigned field when `bits < 64`.
///
/// Fields with `bits == 0` or `bits >= 64` bypass narrow bit-width clamping here because zero-bit
/// length validation is handled separately in `validate_binary_value_constraints` and all Rust
/// primitive integers (`u8`..`u64`, `i8`..`i64`) fit within 64 bits.
///
/// # Arguments
///
/// - `val`: Scalar `DfdlValue` to validate. Non-integer variants pass through as `Ok(())`.
/// - `bits`: Target field width in bits.
/// - `allow_1bit_signed`: Permits values in `-1..=1` when `bits == 1` on signed integer types.
/// - `allow_unsigned_ovc`: Relaxes the signed upper bound to `2^bits - 1` for OVC fields.
///
/// # Returns
///
/// `Ok(())` when `val` can be represented in `bits` bits.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Unparse` if `val` exceeds the signed or unsigned representable range
/// for the given bit width.
///
/// # Signedness & Range Semantics
///
/// - Unsigned variants (`UnsignedByte`..`UnsignedLong`) widen to `u64` and enforce `[0, 2^bits - 1]`.
/// - Signed variants (`Byte`..`Long`) widen to `i128` and enforce `[-2^(bits-1), 2^(bits-1) - 1]`,
///   with optional 1-bit (`-1..=1`) and OVC unsigned-upper-bound (`2^bits - 1`) relaxations.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
pub(super) fn check_binary_int_fits_bits(
    val: &DfdlValue,
    bits: usize,
    allow_1bit_signed: bool,
    allow_unsigned_ovc: bool,
) -> DFDLResult<()> {
    // 0-bit errors are checked elsewhere; >= 64 bits always accommodates any <= 64-bit integer.
    if bits == 0 || bits >= 64 {
        return Ok(());
    }
    match val {
        // Unsigned integers: widen to u64 and check against [0, 2^bits - 1].
        DfdlValue::UnsignedByte(v) => check_unsigned_range(*v as u64, bits, val),
        DfdlValue::UnsignedShort(v) => check_unsigned_range(*v as u64, bits, val),
        DfdlValue::UnsignedInt(v) => check_unsigned_range(*v as u64, bits, val),
        DfdlValue::UnsignedLong(v) => check_unsigned_range(*v, bits, val),
        // Signed integers: widen to i128 to avoid overflow when computing 2^(bits-1) bounds.
        DfdlValue::Byte(v) => {
            check_signed_range(*v as i128, bits, allow_1bit_signed, allow_unsigned_ovc, val)
        }
        DfdlValue::Short(v) => {
            check_signed_range(*v as i128, bits, allow_1bit_signed, allow_unsigned_ovc, val)
        }
        DfdlValue::Int(v) => {
            check_signed_range(*v as i128, bits, allow_1bit_signed, allow_unsigned_ovc, val)
        }
        DfdlValue::Long(v) => {
            check_signed_range(*v as i128, bits, allow_1bit_signed, allow_unsigned_ovc, val)
        }
        // Non-integer variants are validated by their dedicated unparse paths.
        _ => Ok(()),
    }
}

/// Validates that an unsigned integer `v` does not exceed the maximum value `2^bits - 1`
/// representable in a `bits`-wide unsigned binary field.
///
/// # Arguments
///
/// - `v`: Unsigned magnitude promoted to `u64`.
/// - `bits`: Target field width in bits (`1..64` expected from caller).
/// - `val`: Original `DfdlValue` reference used only for diagnostic error formatting.
///
/// # Returns
///
/// `Ok(())` if `v <= 2^bits - 1`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Unparse` when `v` exceeds the `bits`-bit unsigned maximum.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
pub(super) fn check_unsigned_range(v: u64, bits: usize, val: &DfdlValue) -> DFDLResult<()> {
    // Use checked_shl so bits == 64 safely falls back to u64::MAX without shift overflow.
    // For bits in 1..=63, `(1u64 << bits) - 1` yields the exact inclusive maximum.
    let max = 1_u64
        .checked_shl(bits as u32)
        .map_or(u64::MAX, |p| p.saturating_sub(1));
    // Reject unsigned values exceeding the `bits`-bit capacity.
    if v > max {
        return Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!(
                "Unparse Error: Value {} cannot fit in unsigned binary number {} bit(s)",
                val,
                bits
            ),
        ));
    }
    Ok(())
}

/// Validates that a signed integer `v` fits within a `bits`-bit two's-complement binary field.
///
/// Normally checks `[-2^(bits-1), 2^(bits-1) - 1]`, with two compatibility extensions:
/// 1. When `bits == 1` and `allow_1bit_signed` is `true`, values in `-1..=1` are accepted.
/// 2. When `allow_unsigned_ovc` is `true`, the upper bound expands to `2^bits - 1` so signed
///    `dfdl:outputValueCalc` bit-fields can hold unsigned bit-mask values.
///
/// # Arguments
///
/// - `v`: Signed integer promoted to `i128` for overflow-free bound arithmetic.
/// - `bits`: Target field width in bits (`1..64` expected from caller).
/// - `allow_1bit_signed`: Enables 1-bit signed values (`-1`, `0`, `1`).
/// - `allow_unsigned_ovc`: Expands upper bound to `2^bits - 1` for OVC elements.
/// - `val`: Original `DfdlValue` reference used for error reporting.
///
/// # Returns
///
/// `Ok(())` when `v` lies within the permitted signed range.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Unparse` if `v` falls outside the allowed range.
///
/// # Edge Cases
///
/// - When `bits == 1` and `allow_1bit_signed` is `true`, values in `-1..=1` pass; when
///   `allow_1bit_signed` is `false`, `validate_binary_value_constraints` rejects 1-bit signed
///   fields before reaching this check.
/// - `bits >= 64` is filtered out by `check_binary_int_fits_bits`, so `bits` here is strictly
///   in `1..=63`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
pub(super) fn check_signed_range(
    v: i128,
    bits: usize,
    allow_1bit_signed: bool,
    allow_unsigned_ovc: bool,
    val: &DfdlValue,
) -> DFDLResult<()> {
    // 1-bit signed fields accept {-1, 0, 1} when permitted by schema/tunable settings.
    if bits == 1 && allow_1bit_signed {
        if (-1..=1).contains(&v) {
            return Ok(());
        }
    } else {
        // Compute half = 2^(bits - 1) in i128 so min = -2^(bits-1) never overflows.
        let half = 1_i128
            .checked_shl((bits.saturating_sub(1)) as u32)
            .unwrap_or(i128::MAX);
        let min = 0_i128.saturating_sub(half);
        // OVC elements may carry unsigned bit patterns up to 2^bits - 1 in a signed integer type.
        // Compute upper bound 2^(bits-1) - 1 or 2^bits - 1 (OVC) without signed overflow.
        let max = if allow_unsigned_ovc {
            1_i128
                .checked_shl(bits as u32)
                .unwrap_or(i128::MAX)
                .saturating_sub(1)
        } else {
            half.saturating_sub(1)
        };
        // Accept values within [min, max] inclusive.
        if v >= min && v <= max {
            return Ok(());
        }
    }
    // Format diagnostic matching Daffodil's signed binary range error text.
    Err(DFDLError::new(
        DFDLErrorKind::Unparse,
        &alloc::format!(
            "Unparse Error: Value {} cannot fit in signed binary number {} bit(s)",
            val,
            bits
        ),
    ))
}

impl<'a> UnparserEngine<'a> {
    /// Writes `bits` low-order bits of `raw_u64` to the output bitstream, reversing byte order
    /// first when `needs_byte_swap` is `true` (MSBF + little-endian).
    ///
    /// When `bits` is not a multiple of 8 on a little-endian MSBF stream,
    /// `dfdl_core::util::order_integer_bytes_unparse` reverses only the whole octets and shifts them
    /// above the trailing `bits % 8` partial bits so `BitWriter::write_bits` emits bytes in
    /// DFDL wire order.
    ///
    /// # Arguments
    ///
    /// - `raw_u64`: Right-aligned integer bit pattern to emit.
    /// - `bits`: Number of bits to write (`0..=64`).
    /// - `needs_byte_swap`: Whether multi-byte reordering for little-endian MSBF is required.
    ///
    /// # Returns
    ///
    /// `Ok(())` on successful bitstream write.
    ///
    /// # Errors
    ///
    /// Propagates any underlying `BitWriter` I/O or capacity error.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:byteOrder`)
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (`dfdl:bitOrder`)
    pub(crate) fn write_ordered_binary_int(
        &mut self,
        raw_u64: u64,
        bits: usize,
        needs_byte_swap: bool,
    ) -> DFDLResult<()> {
        // Reorder multi-byte little-endian fields before writing MSBF bits; otherwise emit as-is.
        let val_u64 = if needs_byte_swap {
            dfdl_core::util::order_integer_bytes_unparse(raw_u64, bits, ByteOrder::LittleEndian)
        } else {
            raw_u64
        };
        self.writer.write_bits(val_u64, bits)
    }

    /// Attempts to unparse a numeric `val` using a nibble-packed representation (`packed`,
    /// `ibm4690Packed`, or `bcd`) when configured on `term`.
    ///
    /// Returns `Ok(false)` immediately when `term`'s `binaryNumberRep` is `Binary` (caller
    /// falls through to two's-complement integer/decimal unparsing). Otherwise scales `val`
    /// by `eff_vp`, rejects `lengthKind="implicit"` without explicit length, encodes sign and
    /// digit nibbles, and emits padded bytes/nibbles via `write_nibble_packed_bytes`.
    ///
    /// # Arguments
    ///
    /// - `val`: Numeric or decimal `DfdlValue` to serialize.
    /// - `term`: Schema [`SemanticTerm`] defining `binaryNumberRep` and packed sign codes.
    /// - `requested_bits_opt`: Explicit/prefixed bit width, if present.
    /// - `eff_vp`: Effective `dfdl:binaryDecimalVirtualPoint` (positive shifts left, negative shifts right).
    /// - `eff_signed`: Whether negative non-zero values are permitted (`dfdl:decimalSigned`).
    /// - `rt_len_err_kind`: Error kind for invalid bit-width constraints.
    ///
    /// # Returns
    ///
    /// `Ok(true)` if handled by a nibble-packed encoding, or `Ok(false)` if `binaryNumberRep`
    /// is standard `binary`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` for `lengthKind="implicit"` or invalid sign
    /// codes, or `DFDLErrorKind::Unparse` for negative values in unsigned/BCD fields or explicit
    /// length overflow.
    ///
    /// # Representation Parameters
    ///
    /// - `BinaryNumberRep::Packed`: minimum 8 bits (1 digit + 1 sign nibble), zero-padded (`0x00`),
    ///   honoring `dfdl:binaryPackedSignCodes` and `dfdl:decimalSigned`.
    /// - `BinaryNumberRep::Ibm4690Packed`: minimum 4 bits, `0xFF`/`0x0F` high-nibble padded,
    ///   rejects negative non-zero values when `eff_signed` is `false`.
    /// - `BinaryNumberRep::Bcd`: minimum 4 bits, `0x00` zero-padded, rejects negative non-zero
    ///   values with `DFDLErrorCode::BcdNegativeValue`.
    ///
    /// # Error Codes & Sign Handling
    ///
    /// Negative non-zero values on `BinaryNumberRep::Bcd` attach
    /// `DFDLErrorCode::BcdNegativeValue`, whereas `Ibm4690Packed` and `Packed` reject negative
    /// non-zero values only when `eff_signed` (`dfdl:decimalSigned`) is `false`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
    /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177)
    pub(super) fn try_unparse_binary_nibble_packed(
        &mut self,
        val: &DfdlValue,
        term: &SemanticTerm,
        requested_bits_opt: Option<usize>,
        eff_vp: i32,
        eff_signed: bool,
        rt_len_err_kind: DFDLErrorKind,
    ) -> DFDLResult<bool> {
        let bf_opt = term.binary_format(self.schema);
        let rep = bf_opt.map_or(BinaryNumberRep::Binary, |b| b.binary_number_rep);
        // Bail out early if `binaryNumberRep` is standard two's-complement `binary`.
        let rep_name = match rep {
            BinaryNumberRep::Packed => "packed",
            BinaryNumberRep::Ibm4690Packed => "ibm4690Packed",
            BinaryNumberRep::Bcd => "bcd",
            _ => return Ok(false),
        };
        // Select scaling label for diagnostic messages.
        let scale_label = match rep {
            BinaryNumberRep::Packed => "packed decimal",
            BinaryNumberRep::Ibm4690Packed => "ibm4690 packed decimal",
            _ => "bcd",
        };
        // Convert integer/decimal to exact `(is_negative, scaled_ascii_digits)` without float rounding.
        let (is_neg, digits) = val_to_scaled_decimal_parts(val, eff_vp, scale_label)?;
        // Nibble-packed formats have no implicit bit length; lengthKind="implicit" is illegal.
        if self.eff_length_kind(term) == LengthKind::Implicit && requested_bits_opt.is_none() {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: lengthKind=\"implicit\" is not supported for binaryNumberRep=\"{}\"",
                    rep_name
                ),
            ));
        }
        match rep {
            BinaryNumberRep::Packed => {
                // IBM packed decimal: trailing sign nibble (C/D/F or custom), 0x00 zero-padding, >= 8 bits.
                let bytes = if bf_opt.is_some_and(|b| b.parsed_packed_sign_codes.is_some())
                    || bf_opt
                        .and_then(|b| b.binary_packed_sign_codes.as_deref())
                        .is_none()
                {
                    dfdl_core::util::encode_packed_decimal_with_parsed_signs(
                        &digits,
                        is_neg,
                        bf_opt.and_then(|b| b.parsed_packed_sign_codes),
                        eff_signed,
                    )?
                } else {
                    dfdl_core::util::encode_packed_decimal_with_signs(
                        &digits,
                        is_neg,
                        bf_opt.and_then(|b| b.binary_packed_sign_codes.as_deref()),
                        eff_signed,
                    )?
                };
                self.write_nibble_packed_bytes(
                    &bytes,
                    &NibblePackedSpec {
                        requested_bits_opt,
                        min_bits: 8,
                        pad_byte: 0x00,
                        high_pad_nibble: 0x00,
                        rep_label: "packed decimal",
                        len_err_kind: rt_len_err_kind,
                    },
                )?;
            }
            BinaryNumberRep::Ibm4690Packed => {
                // IBM 4690 packed decimal: leading 'D' sign when negative, 'F' (0x0F) high-pad filler, >= 4 bits.
                if is_neg && digits != "0" && !eff_signed {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Unparse,
                        "Unparse Error: Negative value cannot be unparsed when dfdl:decimalSigned is 'no'",
                    ));
                }
                // Encode digits with optional leading 'D' sign and 'F' filler if nibble count is odd.
                let bytes = dfdl_core::util::encode_ibm4690_packed_digits(&digits, is_neg);
                self.write_nibble_packed_bytes(
                    &bytes,
                    &NibblePackedSpec {
                        requested_bits_opt,
                        min_bits: 4,
                        pad_byte: 0xFF,
                        high_pad_nibble: 0x0F,
                        rep_label: "IBM 4690 packed decimal",
                        len_err_kind: rt_len_err_kind,
                    },
                )?;
            }
            BinaryNumberRep::Bcd => {
                // Unsigned BCD: strictly non-negative digits (negative zero normalizes to positive zero).
                if is_neg && digits != "0" {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: bcd only positive, cannot be negative: -{}",
                            digits
                        ),
                    )
                    .with_code(dfdl_core::error::DFDLErrorCode::BcdNegativeValue));
                }
                // Encode BCD digit pairs without a sign nibble (`min_bytes = None` for minimal width).
                let bytes = dfdl_core::util::encode_bcd_digits(&digits, None)?;
                self.write_nibble_packed_bytes(
                    &bytes,
                    &NibblePackedSpec {
                        requested_bits_opt,
                        min_bits: 4,
                        pad_byte: 0x00,
                        high_pad_nibble: 0x00,
                        rep_label: "BCD",
                        len_err_kind: rt_len_err_kind,
                    },
                )?;
            }
            // Exhaustive fallback for `BinaryNumberRep::Binary` (already filtered above).
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Unparses a binary `xs:boolean` value into a `1..=32`-bit field using configured
    /// `dfdl:binaryBooleanTrueRep` and `dfdl:binaryBooleanFalseRep` bit patterns.
    ///
    /// # Arguments
    ///
    /// - `b`: Boolean value (`true` or `false`) from the infoset.
    /// - `term`: Schema [`SemanticTerm`] carrying boolean representation properties.
    /// - `bits`: Target field width in bits (must be in `1..=32`; implicit default is 32).
    /// - `needs_byte_swap`: Whether multi-byte little-endian MSBF swapping is required.
    /// - `rt_len_err_kind`: Error kind for out-of-range bit lengths.
    /// - `rt_len_prefix`: Error message prefix matching `rt_len_err_kind`.
    ///
    /// # Returns
    ///
    /// `Ok(())` once the boolean bit pattern is written to `self.writer`.
    ///
    /// # Errors
    ///
    /// Returns `rt_len_err_kind` if `bits` is `0` or `> 32`, or `DFDLErrorKind::SchemaDefinition`
    /// if `binaryBooleanTrueRep` equals `binaryBooleanFalseRep` or cannot fit in `bits`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary boolean representation)
    pub(super) fn unparse_binary_boolean(
        &mut self,
        b: bool,
        term: &SemanticTerm,
        bits: usize,
        needs_byte_swap: bool,
        rt_len_err_kind: DFDLErrorKind,
        rt_len_prefix: &str,
    ) -> DFDLResult<()> {
        // DFDL §13.10 restricts binary boolean bit length to 1..=32.
        if bits == 0 || bits > 32 {
            return Err(DFDLError::new(
                rt_len_err_kind,
                &alloc::format!(
                    "{}: binary xs:boolean length in bits must be 1..=32, got {}",
                    rt_len_prefix,
                    bits
                ),
            ));
        }
        let bf_opt = term.binary_format(self.schema);
        // Validate that true/false representation integers fit within `bits` (`NotSpecified` falls back to 1/0).
        let true_rep = dfdl_kernel::shared::binary_scalar::validate_binary_boolean_rep(
            bf_opt
                .map(|bf| bf.binary_boolean_true_rep)
                .unwrap_or(dfdl_sir::types::BinaryBooleanRep::NotSpecified),
            bits,
        )?;
        // Repeat validation for `dfdl:binaryBooleanFalseRep` against the same `bits` slot.
        let false_rep = dfdl_kernel::shared::binary_scalar::validate_binary_boolean_rep(
            bf_opt
                .map(|bf| bf.binary_boolean_false_rep)
                .unwrap_or(dfdl_sir::types::BinaryBooleanRep::NotSpecified),
            bits,
        )?;
        // Explicit true and false representations must be distinct to remain unambiguous.
        if let (Some(t), Some(f)) = (true_rep, false_rep) {
            if t == f {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: dfdl:binaryBooleanTrueRep and dfdl:binaryBooleanFalseRep must not be equal",
                ));
            }
        }
        // Map `b` to configured true/false pattern (or default 1/0) and write with byte order.
        let raw_val = dfdl_kernel::shared::binary_scalar::encode_binary_boolean_bits(
            b, bits, true_rep, false_rep,
        );
        self.write_ordered_binary_int(raw_val, bits, needs_byte_swap)
    }

    /// Unparses a 32-bit binary `xs:float` in IEEE-754 or IBM 390 hexadecimal float format.
    ///
    /// # Arguments
    ///
    /// - `f`: Single-precision floating-point value.
    /// - `term`: Schema [`SemanticTerm`] used to resolve `dfdl:binaryFloatRep`.
    /// - `requested_bits_opt`: Optional explicit bit length; if `Some(bits)`, must equal `32`.
    /// - `needs_byte_swap`: `true` to swap byte order for little-endian MSBF streams.
    /// - `rt_len_err_kind`: Error kind for non-32-bit length errors.
    /// - `rt_len_prefix`: Diagnostic prefix matching `rt_len_err_kind`.
    ///
    /// # Returns
    ///
    /// `Ok(())` after writing 32 bits to `self.writer`.
    ///
    /// # Errors
    ///
    /// Returns `rt_len_err_kind` if `requested_bits_opt` is not `32`, or an `Unparse`/`SchemaDefinition`
    /// error if `binaryFloatRep` evaluation or IBM 390 encoding fails (e.g., NaN/Inf in IBM 390).
    ///
    /// # IBM 390 vs IEEE-754 Byte Order
    ///
    /// `encode_ibm390_f32` produces a big-endian 32-bit IBM hexadecimal float word, so `.swap_bytes()`
    /// is applied directly when `needs_byte_swap` is `true`, whereas `encode_ieee_float32_bits`
    /// handles byte swapping internally.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Binary float representation)
    pub(super) fn unparse_binary_float32(
        &mut self,
        f: f32,
        term: &SemanticTerm,
        requested_bits_opt: Option<usize>,
        needs_byte_swap: bool,
        rt_len_err_kind: DFDLErrorKind,
        rt_len_prefix: &str,
    ) -> DFDLResult<()> {
        // Binary xs:float is always 32 bits; any explicit length other than 32 is an error.
        if let Some(bits) = requested_bits_opt {
            if bits != 32 {
                let msg = alloc::format!(
                    "{}: binary xs:float must be 32 bits, got {} bits",
                    rt_len_prefix,
                    bits
                );
                return Err(DFDLError::new(rt_len_err_kind, &msg));
            }
        }
        // Resolve `dfdl:binaryFloatRep` (may evaluate a dynamic DFDL expression).
        let bfr = self.resolve_binary_float_rep(term)?;
        let bits = match bfr {
            BinaryFloatRep::Ibm390Hex => {
                // Encode big-endian IBM 390 hex float word, swapping bytes if little-endian MSBF.
                let raw = dfdl_core::util::encode_ibm390_f32(f)?;
                if needs_byte_swap {
                    raw.swap_bytes()
                } else {
                    raw
                }
            }
            BinaryFloatRep::Ieee => {
                // Encode IEEE-754 single-precision bit pattern with optional MSBF little-endian byte swap.
                dfdl_kernel::shared::binary_scalar::encode_ieee_float32_bits(f, needs_byte_swap)
            }
        };
        self.writer.write_bits(bits as u64, 32)
    }

    /// Unparses a 64-bit binary `xs:double` in IEEE-754 or IBM 390 hexadecimal float format.
    ///
    /// # Arguments
    ///
    /// - `d`: Double-precision floating-point value.
    /// - `term`: Schema [`SemanticTerm`] used to resolve `dfdl:binaryFloatRep`.
    /// - `requested_bits_opt`: Optional explicit bit length; if `Some(bits)`, must equal `64`.
    /// - `needs_byte_swap`: `true` to swap byte order for little-endian MSBF streams.
    /// - `rt_len_err_kind`: Error kind for non-64-bit length errors.
    /// - `rt_len_prefix`: Diagnostic prefix matching `rt_len_err_kind`.
    ///
    /// # Returns
    ///
    /// `Ok(())` after writing 64 bits to `self.writer`.
    ///
    /// # Errors
    ///
    /// Returns `rt_len_err_kind` if `requested_bits_opt` is not `64`, or an `Unparse`/`SchemaDefinition`
    /// error if `binaryFloatRep` evaluation or IBM 390 encoding fails.
    ///
    /// # IBM 390 vs IEEE-754 Byte Order
    ///
    /// `encode_ibm390_f64` produces a big-endian 64-bit IBM hexadecimal float doubleword, so
    /// `.swap_bytes()` is applied directly when `needs_byte_swap` is `true`, whereas
    /// `encode_ieee_float64_bits` handles byte swapping internally.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Binary float representation)
    pub(super) fn unparse_binary_float64(
        &mut self,
        d: f64,
        term: &SemanticTerm,
        requested_bits_opt: Option<usize>,
        needs_byte_swap: bool,
        rt_len_err_kind: DFDLErrorKind,
        rt_len_prefix: &str,
    ) -> DFDLResult<()> {
        // Binary xs:double is always 64 bits; any explicit length other than 64 is an error.
        if let Some(bits) = requested_bits_opt {
            if bits != 64 {
                let msg = alloc::format!(
                    "{}: binary xs:double must be 64 bits, got {} bits",
                    rt_len_prefix,
                    bits
                );
                return Err(DFDLError::new(rt_len_err_kind, &msg));
            }
        }
        // Resolve `dfdl:binaryFloatRep` (may evaluate a dynamic DFDL expression).
        let bfr = self.resolve_binary_float_rep(term)?;
        let bits = match bfr {
            BinaryFloatRep::Ibm390Hex => {
                // Encode big-endian IBM 390 hex float doubleword, swapping bytes if little-endian MSBF.
                let raw = dfdl_core::util::encode_ibm390_f64(d)?;
                if needs_byte_swap {
                    raw.swap_bytes()
                } else {
                    raw
                }
            }
            BinaryFloatRep::Ieee => {
                // Encode IEEE-754 double-precision bit pattern with optional MSBF little-endian byte swap.
                dfdl_kernel::shared::binary_scalar::encode_ieee_float64_bits(d, needs_byte_swap)
            }
        };
        self.writer.write_bits(bits, 64)
    }

    /// Unparses an opaque `xs:hexBinary` byte slice with support for sub-byte bit lengths,
    /// XSD length facets (`xs:length`, `xs:minLength`, `xs:maxLength`), and `dfdl:fillByte` padding.
    ///
    /// Handles two framing paths:
    /// 1. **Bit-granular explicit length** (`lengthKind="explicit"` with `lengthUnits="bits"`):
    ///    writes `target_bits / 8` full bytes (filling short payloads with `dfdl:fillByte`) and,
    ///    when `target_bits % 8 != 0`, validates that unused bits in the final payload byte are
    ///    zero according to `dfdl:bitOrder` before writing the remaining `rem_bits` bits.
    /// 2. **Byte-oriented lengths** (`Explicit` bytes, `Implicit`, `Delimited`, `Prefixed`,
    ///    `Pattern`, `EndOfParent`): checks maximum byte length against resolved `max_target`,
    ///    writes all payload bytes, and pads up to `pad_target` bytes using `dfdl:fillByte`.
    ///
    /// # Arguments
    ///
    /// - `b`: Raw byte payload of the `xs:hexBinary` element.
    /// - `term`: Schema [`SemanticTerm`] providing `lengthKind`, `lengthUnits`, XSD facets,
    ///   `bitOrder`, and `fillByte`.
    /// - `requested_bits_opt`: Resolved explicit or prefixed length in bits (unused on `Implicit`
    ///   or `Delimited` paths).
    ///
    /// # Returns
    ///
    /// `Ok(())` once payload and any required fill bytes/bits are written.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` for `lengthUnits="characters"` or `Implicit`
    /// without `xs:length`/`xs:maxLength`, or `DFDLErrorKind::Unparse` if `b` exceeds the target
    /// bit/byte limit or contains non-zero excess bits in a sub-byte tail.
    ///
    /// # Bit-Order Tail Semantics
    ///
    /// When `lengthKind="explicit"`, `lengthUnits="bits"`, and `target_bits % 8 != 0`:
    /// - Under `BitOrder::MostSignificantBitFirst`, the `rem_bits` active bits live in the high
    ///   bits of `b[full_bytes]`; the low `8 - rem_bits` bits must be zero.
    /// - Under `BitOrder::LeastSignificantBitFirst`, the `rem_bits` active bits live in the low
    ///   bits of `b[full_bytes]`; the high `8 - rem_bits` bits must be zero.
    ///
    /// # Padding & Fill Byte Resolution
    ///
    /// Fill bytes are resolved lazily via `self.eff_fill_byte_value(term)` only when the input
    /// blob is shorter than `pad_target` (or shorter than the explicit bit target), avoiding
    /// unnecessary expression evaluation on exact-length payloads.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`dfdl:lengthUnits`)
    /// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157) (Opaque `xs:hexBinary` length)
    /// - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (Opaque representation)
    pub(super) fn unparse_binary_hex_binary(
        &mut self,
        b: &[u8],
        term: &SemanticTerm,
        requested_bits_opt: Option<usize>,
    ) -> DFDLResult<()> {
        let eff_len_kind = self.eff_length_kind(term);
        // Bit-granular explicit hexBinary path: supports non-byte-multiple bit counts.
        if eff_len_kind == LengthKind::Explicit && term.framing.length_units == LengthUnits::Bits {
            if let Some(target_bits) = requested_bits_opt {
                // Maximum byte slice length that can possibly fit within `target_bits` (rounded up).
                let max_bytes = target_bits.div_ceil(8);
                if b.len() > max_bytes {
                    let actual_bits = b.len().saturating_mul(8);
                    let msg = alloc::format!(
                        "Unparse Error: Blob length {} bits exceeds {} bits",
                        actual_bits,
                        target_bits
                    );
                    return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
                }
                // Split `target_bits` into whole 8-bit octets and trailing `0..7` bits.
                let full_bytes = target_bits.checked_div(8).unwrap_or(0);
                let rem_bits = target_bits.checked_rem(8).unwrap_or(0);
                // Resolve fill byte only when payload is shorter than the target bit field.
                let need_fill = b.len() < full_bytes || (rem_bits > 0 && b.len() <= full_bytes);
                let fill = if need_fill {
                    self.eff_fill_byte_value(term)?
                } else {
                    0
                };
                // Emit complete 8-bit octets, substituting `fill` if `b` ends early.
                for i in 0..full_bytes {
                    let byte_val = b.get(i).copied().map_or(fill, u64::from);
                    self.writer.write_bits(byte_val, 8)?;
                }
                // Emit partial tail bits (1..=7) if `target_bits` is not a byte multiple.
                if rem_bits > 0 {
                    if let Some(&tail_byte) = b.get(full_bytes) {
                        // Excess bits outside the active `rem_bits` slice must be zero to prevent silent truncation.
                        let unused_bits_nonzero =
                            if term.framing.bit_order == BitOrder::MostSignificantBitFirst {
                                // In MSBF, active bits occupy the upper `rem_bits`; unused bits are the low `(8 - rem_bits)`.
                                let unused_mask = 1u8
                                    .checked_shl(8u32.saturating_sub(rem_bits as u32))
                                    .unwrap_or(0)
                                    .wrapping_sub(1);
                                (tail_byte & unused_mask) != 0
                            } else {
                                // In LSBF, active bits occupy the low `rem_bits`; unused bits are the upper `(8 - rem_bits)`.
                                tail_byte.checked_shr(rem_bits as u32).unwrap_or(0) != 0
                            };
                        // Reject non-zero excess bits with the full byte-aligned blob bit count.
                        if unused_bits_nonzero {
                            let actual_bits = full_bytes.saturating_mul(8).saturating_add(8);
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: Blob length {} bits has non-zero excess bits beyond {} bits",
                                    actual_bits, target_bits
                                ),
                            ));
                        }
                    }
                    // Extract active `rem_bits` right-aligned into `u64` for `BitWriter::write_bits`.
                    let raw_tail = b.get(full_bytes).copied().unwrap_or(fill as u8);
                    let tail_bits = if term.framing.bit_order == BitOrder::MostSignificantBitFirst {
                        // Shift down so the top `rem_bits` align to the LSB of `u64`.
                        let shift = 8usize.saturating_sub(rem_bits);
                        u64::from(raw_tail >> shift)
                    } else {
                        // Mask out upper bits so the bottom `rem_bits` pass through directly.
                        let mask = 1u8
                            .checked_shl(rem_bits as u32)
                            .unwrap_or(0)
                            .wrapping_sub(1);
                        u64::from(raw_tail & mask)
                    };
                    self.writer.write_bits(tail_bits, rem_bits)?;
                }
                return Ok(());
            }
        }
        // DFDL §12.3.5: lengthUnits="characters" is invalid for xs:hexBinary.
        if term.framing.length_units == LengthUnits::Characters
            && matches!(eff_len_kind, LengthKind::Explicit | LengthKind::Prefixed)
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: lengthUnits 'characters' is not allowed for xs:hexBinary",
            ));
        }
        // Determine `(max_target_bytes, pad_target_bytes)` from lengthKind and XSD facets.
        let (max_target, pad_target) = if eff_len_kind == LengthKind::Explicit {
            // Explicit non-bit-tail lengths (or fallback): round bit units up to full bytes.
            let resolved = self.resolve_explicit_length(term)?.map(|target_len| {
                match term.framing.length_units {
                    LengthUnits::Bits => target_len.div_ceil(8),
                    _ => target_len,
                }
            });
            (resolved, resolved)
        } else if eff_len_kind == LengthKind::Implicit {
            // Implicit xs:hexBinary requires xs:length or xs:maxLength to bound byte count.
            let max_t = self
                .eff_facets_length(term)
                .or_else(|| self.eff_facets_max_length(term));
            if max_t.is_none() {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: xs:hexBinary with lengthKind='implicit' requires xs:length or xs:maxLength facet",
                ));
            }
            // Pad up to `xs:length`/`xs:maxLength` (or `xs:minLength` if ever distinct).
            let pad_t = max_t.or_else(|| self.eff_facets_min_length(term));
            (max_t, pad_t)
        } else if matches!(
            eff_len_kind,
            LengthKind::Delimited
                | LengthKind::Prefixed
                | LengthKind::Pattern
                | LengthKind::EndOfParent
        ) {
            // Variable-length hexBinary may still pad short blobs to xs:minLength or xs:length.
            (
                None,
                self.eff_facets_min_length(term)
                    .or_else(|| self.eff_facets_length(term)),
            )
        } else {
            // Unbounded / unspecified lengthKind imposes no max or pad target.
            (None, None)
        };
        // Reject blobs exceeding the maximum permitted byte length.
        if let Some(max_t) = max_target {
            if b.len() > max_t {
                let actual_bits = b.len().saturating_mul(8);
                // Report exact bit count from explicit length when `lengthUnits="bits"`.
                let target_bits = match (eff_len_kind, term.framing.length_units) {
                    (LengthKind::Explicit, LengthUnits::Bits) => self
                        .resolve_explicit_length(term)?
                        .unwrap_or(max_t.saturating_mul(8)),
                    _ => max_t.saturating_mul(8),
                };
                let msg = alloc::format!(
                    "Unparse Error: Blob length {} bits exceeds {} bits",
                    actual_bits,
                    target_bits
                );
                return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
            }
        }
        // Write payload octets followed by any required fill bytes.
        for &byte in b {
            self.writer.write_bits(byte as u64, 8)?;
        }
        // Pad short `xs:hexBinary` payloads up to `pad_target` bytes using resolved `dfdl:fillByte`.
        if let Some(pad_t) = pad_target {
            if b.len() < pad_t {
                let fill = self.eff_fill_byte_value(term)?;
                for _ in 0..(pad_t.saturating_sub(b.len())) {
                    self.writer.write_bits(fill, 8)?;
                }
            }
        }
        Ok(())
    }

    /// Unparses a string-typed `DfdlValue` encountered in binary representation mode.
    ///
    /// Applies a three-way encoding heuristic for untyped or string-valued binary slots:
    /// 1. Even-length non-empty ASCII hex strings are decoded pair-wise into raw octets.
    /// 2. Strings parseable as `i64` are masked to `requested_bits_opt` (default 32 bits) and
    ///    written as ordered binary integers.
    /// 3. All other strings are emitted byte-for-byte as raw UTF-8/ASCII octets.
    ///
    /// # Arguments
    ///
    /// - `s`: String payload from `DfdlValue::String`.
    /// - `requested_bits_opt`: Optional bit width used only when `s` parses as an `i64`.
    /// - `needs_byte_swap`: Byte-swap flag forwarded to `write_ordered_binary_int` on numeric strings.
    ///
    /// # Returns
    ///
    /// `Ok(())` once all bytes/bits have been written.
    ///
    /// # Errors
    ///
    /// Propagates any `BitWriter` write failure.
    ///
    /// # Encoding Precedence
    ///
    /// Hex-pair decoding takes precedence over decimal integer parsing when the trimmed string
    /// consists solely of an even number of ASCII hex digits (e.g., `"0A1B"` or `"1234"`),
    /// ensuring byte-oriented binary string payloads are never misinterpreted as integers.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) (`dfdl:representation`)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
    pub(super) fn unparse_binary_string(
        &mut self,
        s: &str,
        requested_bits_opt: Option<usize>,
        needs_byte_swap: bool,
    ) -> DFDLResult<()> {
        let clean = s.trim();
        // Branch 1: Even-length hex digit string -> decode directly into raw bytes.
        if clean.len().is_multiple_of(2)
            && !clean.is_empty()
            && clean.chars().all(|c| c.is_ascii_hexdigit())
        {
            let b_arr = clean.as_bytes();
            // Step two ASCII hex characters at a time into one 8-bit byte.
            for i in (0..b_arr.len()).step_by(2) {
                if let (Some(&b1), Some(&b2)) = (b_arr.get(i), b_arr.get(i.saturating_add(1))) {
                    if let (Some(h1), Some(h2)) =
                        ((b1 as char).to_digit(16), (b2 as char).to_digit(16))
                    {
                        self.writer.write_bits(((h1 << 4) | h2) as u64, 8)?;
                    }
                }
            }
            Ok(())
        // Branch 2: Decimal integer text -> encode as masked `bits`-wide binary integer.
        } else if let Ok(val_i64) = clean.parse::<i64>() {
            let bits = requested_bits_opt.unwrap_or(32);
            // Build bitmask of `bits` 1-bits (avoiding `1u64 << 64` shift overflow).
            let mask = if bits >= 64 {
                u64::MAX
            } else {
                1u64.checked_shl(bits as u32).unwrap_or(0).saturating_sub(1)
            };
            let raw_u64 = (val_i64 as u64) & mask;
            self.write_ordered_binary_int(raw_u64, bits, needs_byte_swap)
        // Branch 3: Arbitrary text fallback -> write raw bytes verbatim.
        } else {
            // Emit raw un-trimmed `s` bytes so leading/trailing whitespace is preserved.
            for &byte in s.as_bytes() {
                self.writer.write_bits(byte as u64, 8)?;
            }
            Ok(())
        }
    }
}
