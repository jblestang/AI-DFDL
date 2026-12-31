//! Pure stateless binary bit-width bounds validation helpers.
//!
//! Extracted from `element::binary::scalars` as a leaf module so `measure` can validate
//! exact-bit binary scalars without creating an `element <-> measure` SCC cycle.

extern crate alloc;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::value::DfdlValue;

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
pub(crate) fn check_binary_int_fits_bits(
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
pub(crate) fn check_unsigned_range(v: u64, bits: usize, val: &DfdlValue) -> DFDLResult<()> {
    // Use checked_shl so bits == 64 safely falls back to u64::MAX without shift overflow.
    // For bits in 1..=63, `(1u64 << bits) - 1` yields the exact inclusive maximum.
    let max = 1_u64
        .checked_shl(bits as u32)
        .map_or(u64::MAX, |p| p.saturating_sub(1));
    // Reject unsigned values exceeding the `bits`-bit capacity.
    if v > max {
        return Err(DFDLError::unparse(
            dfdl_core::UnparseKind::ValueOutOfRange,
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
pub(crate) fn check_signed_range(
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
    Err(DFDLError::unparse(
        dfdl_core::UnparseKind::General,
        &alloc::format!(
            "Unparse Error: Value {} cannot fit in signed binary number {} bit(s)",
            val,
            bits
        ),
    ))
}
