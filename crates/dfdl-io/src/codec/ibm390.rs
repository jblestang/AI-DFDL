//! IBM System/390 hexadecimal floating-point codecs (DFDL §13.8).
//!
//! # Architecture Role
//!
//! Implements lossless-exponent / round-to-nearest-ties-to-even conversions
//! between IBM System/390 Hexadecimal Floating-Point (HFP) bit patterns
//! (`dfdl:binaryFloatRep="ibm390"`) and IEEE 754 `f32` / `f64` values for both
//! parsing and unparsing in `dfdl-core`.
//!
//! # IBM System/390 HFP Bit Layout
//!
//! - **Short (32-bit, `xs:float`)**: 1-bit sign (`bit 31`), 7-bit biased base-16
//!   characteristic (`bits 30..24`, bias `64`), 24-bit fraction (`bits 23..0`,
//!   6 hex digits).
//! - **Long (64-bit, `xs:double`)**: 1-bit sign (`bit 63`), 7-bit biased base-16
//!   characteristic (`bits 62..56`, bias `64`), 56-bit fraction (`bits 55..0`,
//!   14 hex digits).
//! - Value formula: `(-1)^sign * (frac / 2^frac_bits) * 16^(exp_raw - 64)`.
//!
//! # Key Invariants
//!
//! - IBM HFP has **no implicit leading `1` bit**, **no `NaN`**, and **no
//!   `Infinity`**. Any bit pattern with `frac == 0` represents true zero (`±0.0`)
//!   regardless of `exp_raw` (characteristic).
//! - Intermediate significands are normalized into a 64-bit fixed-point value
//!   `norm` with bit 63 set (`1.0 <= norm / 2^63 < 2.0`) paired with an unbiased
//!   base-2 exponent `e2` so IEEE 754 rounding (`pack_ieee_bits`) and HFP
//!   encoding (`encode_ibm390_parts`) share exact round-to-nearest-ties-to-even logic.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) — Properties for `xs:float` and `xs:double` (`dfdl:binaryFloatRep`)
//! - [IEEE 754](https://standards.ieee.org/ieee/754/6210/) — Binary Floating-Point Arithmetic

use dfdl_types::error::{DFDLError, DFDLResult};

/// Decodes a 32-bit IBM System/390 short hexadecimal floating-point bit pattern
/// into IEEE 754 `f32`.
///
/// Extracts the sign bit, 7-bit base-16 characteristic (bias `64`), and 24-bit
/// hexadecimal fraction, normalizes the fraction to a binary64-aligned
/// significand `(norm / 2^63) * 2^e2`, and rounds to IEEE 754 binary32 using
/// round-to-nearest-ties-to-even via `pack_ieee_bits`.
///
/// # Arguments
///
/// * `bits` - Raw 32-bit IBM System/390 HFP representation in host bit order
///   (caller has already resolved `dfdl:byteOrder`).
///
/// # Returns
///
/// `Ok(f)` with the nearest representable IEEE 754 `f32` value (preserving `-0.0`
/// when `frac24 == 0` and the sign bit is set).
///
/// # Errors
///
/// Returns `DFDLErrorKind::Parse` when a finite IBM390 value overflows IEEE 754
/// binary32 range (`|val| > f32::MAX`, i.e., `pack_ieee_bits` saturates to
/// `±Infinity`), since IBM390 short floats cover up to `~16^63` (`~7.23e75`)
/// whereas `f32::MAX` is `~3.40e38`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170)
/// - [IEEE 754](https://standards.ieee.org/ieee/754/6210/)
pub fn decode_ibm390_f32(bits: u32) -> DFDLResult<f32> {
    // Unpack sign (bit 31), 7-bit biased base-16 exponent (bits 30..24), and 24-bit fraction.
    let sign = (bits >> 31) != 0;
    let exp_raw = ((bits >> 24) & 0x7F) as u8;
    let frac24 = bits & 0x00FF_FFFF;
    // IBM HFP defines any zero fraction as signed zero regardless of characteristic.
    if frac24 == 0 {
        return Ok(if sign { -0.0 } else { 0.0 });
    }
    // Remove base-16 exponent bias (64) and left-align the 24-bit fraction into a 56-bit slot.
    let exp16 = i32::from(exp_raw).saturating_sub(64);
    let frac56 = u64::from(frac24) << 32;
    // Shift leading 1 bit to bit 63; since frac24 occupies bits 55..32, lz >= 8.
    let lz = frac56.leading_zeros() as i32;
    let norm = frac56 << lz;
    // Convert (frac24 / 2^24) * 16^exp16 = (norm / 2^63) * 2^(4 * exp16 + 7 - lz).
    let e2 = exp16.saturating_mul(4).saturating_add(7).saturating_sub(lz);
    // Pack into IEEE 754 binary32 (8-bit exp, 23-bit mantissa, bias 127).
    let ieee_bits = pack_ieee_bits(sign, e2, norm, 8, 23, 127) as u32;
    let f = f32::from_bits(ieee_bits);
    // IBM390 has no Infinity, so a non-finite IEEE result indicates binary32 range overflow.
    if !f.is_finite() {
        return Err(DFDLError::parse(dfdl_types::ParseKind::ValueOutOfRange,
            &alloc::format!(
                "Parse Error: IBM System/390 short float (0x{:08X}) overflows IEEE 754 xs:float range",
                bits
            ),
        ));
    }
    Ok(f)
}

/// Decodes a 64-bit IBM System/390 long hexadecimal floating-point bit pattern
/// into IEEE 754 `f64`.
///
/// Unlike `decode_ibm390_f32`, this conversion is infallible: the maximum
/// finite IBM390 long magnitude (`< 16^63 = 2^252`) and minimum positive
/// magnitude (`16^-64 * 2^-56 = 2^-312`) both lie strictly inside the normal
/// range of IEEE 754 binary64 (`[2^-1022, ~2^1024)`), so neither overflow nor
/// subnormal underflow can occur. Unlike [`decode_ibm390_f32`], this function is
/// infallible because IEEE 754 `f64` spans the full IBM HFP exponent range.
///
/// # Arguments
///
/// * `bits` - Raw 64-bit IBM System/390 HFP representation in host bit order.
///
/// # Returns
///
/// Nearest representable IEEE 754 `f64` value (preserving `-0.0` when `frac56 == 0`
/// and the sign bit is set).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170)
/// - [IEEE 754](https://standards.ieee.org/ieee/754/6210/)
pub fn decode_ibm390_f64(bits: u64) -> f64 {
    // Unpack sign (bit 63), 7-bit biased base-16 exponent (bits 62..56), and 56-bit fraction.
    let sign = (bits >> 63) != 0;
    let exp_raw = ((bits >> 56) & 0x7F) as u8;
    let frac56 = bits & 0x00FF_FFFF_FFFF_FFFF;
    // Zero fraction encodes ±0.0 regardless of exponent bits.
    if frac56 == 0 {
        return if sign { -0.0 } else { 0.0 };
    }
    // Normalize the 56-bit fraction so its leading 1 sits at bit 63 (lz >= 8).
    let exp16 = i32::from(exp_raw).saturating_sub(64);
    let lz = frac56.leading_zeros() as i32;
    let norm = frac56 << lz;
    // Compute binary exponent e2 matching (norm / 2^63) * 2^e2.
    let e2 = exp16.saturating_mul(4).saturating_add(7).saturating_sub(lz);
    // Pack into IEEE 754 binary64 (11-bit exp, 52-bit mantissa, bias 1023).
    let ieee_bits = pack_ieee_bits(sign, e2, norm, 11, 52, 1023);
    f64::from_bits(ieee_bits)
}

/// Packs a normalized binary significand `(norm / 2^63) * 2^e2` into an IEEE 754
/// `binary32` or `binary64` bit pattern using round-to-nearest-ties-to-even.
///
/// # Arguments
///
/// * `sign` - `true` for negative, `false` for positive.
/// * `e2` - Unbiased base-2 exponent corresponding to `1.xxxx * 2^e2`.
/// * `norm` - 64-bit left-aligned significand with bit 63 set (`1 <= norm / 2^63 < 2`).
/// * `exp_bits` - Exponent field width in bits (`8` for `f32`, `11` for `f64`).
/// * `mant_bits` - Explicit mantissa field width in bits (`23` for `f32`, `52` for `f64`).
/// * `exp_bias` - IEEE 754 exponent bias (`127` for `f32`, `1023` for `f64`).
///
/// # Returns
///
/// Encoded IEEE 754 bit pattern placed in the low `1 + exp_bits + mant_bits` bits
/// of a `u64` (producing `±Infinity` on overflow and signed zero/subnormal on underflow).
///
/// # Normative References
///
/// - [IEEE 754](https://standards.ieee.org/ieee/754/6210/)
fn pack_ieee_bits(
    sign: bool,
    mut e2: i32,
    norm: u64,
    exp_bits: usize,
    mant_bits: usize,
    exp_bias: i32,
) -> u64 {
    // Derive sign bit position, normal exponent bounds, and all-ones infinity exponent field.
    let sign_shift = exp_bits.saturating_add(mant_bits);
    let sign_mask = if sign { 1u64 << sign_shift } else { 0 };
    let max_e2 = exp_bias;
    let min_norm_e2 = 1i32.saturating_sub(exp_bias);
    let max_exp_field = (1u64 << exp_bits).saturating_sub(1);

    // Exponent strictly above max_e2 overflows directly to ±Infinity.
    if e2 > max_e2 {
        return sign_mask | (max_exp_field << mant_bits);
    }

    // Number of low significand bits discarded when keeping (1 + mant_bits) bits.
    let drop = 63usize.saturating_sub(mant_bits);
    if e2 >= min_norm_e2 {
        // Normal IEEE 754 path: extract implicit-1 + mantissa and remainder for ties-to-even rounding.
        let mut mant_with_imp = norm >> drop;
        let rem_mask = (1u64 << drop).saturating_sub(1);
        let rem = norm & rem_mask;
        let half = 1u64 << drop.saturating_sub(1);
        if rem > half || (rem == half && (mant_with_imp & 1) != 0) {
            mant_with_imp = mant_with_imp.saturating_add(1);
            // Rounding carry out of implicit-1 bit renormalizes significand and bumps exponent.
            if mant_with_imp >= (1u64 << mant_bits.saturating_add(1)) {
                mant_with_imp >>= 1;
                e2 = e2.saturating_add(1);
                if e2 > max_e2 {
                    return sign_mask | (max_exp_field << mant_bits);
                }
            }
        }
        let biased_exp = (e2.saturating_add(exp_bias)) as u64;
        let mant_mask = (1u64 << mant_bits).saturating_sub(1);
        return sign_mask | (biased_exp << mant_bits) | (mant_with_imp & mant_mask);
    }

    // Subnormal IEEE 754 path: shift right further by (min_norm_e2 - e2) to align to biased_exp = 0.
    let sub_shift = (min_norm_e2.saturating_sub(e2)) as usize;
    let total_drop = drop.saturating_add(sub_shift);
    // Magnitude strictly below half the smallest subnormal rounds to signed zero.
    if total_drop > 64 {
        return sign_mask;
    }
    // Widen to u128 so shifts up to 64 bits and 1u128 << total_drop remain well-defined.
    let norm128 = u128::from(norm);
    let mut sub_mant = (norm128 >> total_drop) as u64;
    let rem_mask = (1u128 << total_drop).saturating_sub(1);
    let rem = norm128 & rem_mask;
    let half = 1u128 << total_drop.saturating_sub(1);
    // Apply round-to-nearest-ties-to-even to the subnormal significand.
    if rem > half || (rem == half && (sub_mant & 1) != 0) {
        sub_mant = sub_mant.saturating_add(1);
        // Carry out of subnormal mantissa promotes into the smallest normal (biased_exp = 1).
        if sub_mant >= (1u64 << mant_bits) {
            let mant_mask = (1u64 << mant_bits).saturating_sub(1);
            return sign_mask | (1u64 << mant_bits) | (sub_mant & mant_mask);
        }
    }
    sign_mask | sub_mant
}

/// Encodes an IEEE 754 `f32` into 32-bit IBM System/390 short hexadecimal
/// floating-point bits.
///
/// Decomposes finite normal and subnormal `f32` values into the canonical
/// `(norm63 / 2^63) * 2^e2` form and delegates HFP nibble alignment, rounding,
/// and characteristic biasing to `encode_ibm390_parts`.
///
/// # Arguments
///
/// * `val` - Finite IEEE 754 `f32` value to encode.
///
/// # Returns
///
/// `Ok(bits)` containing the 32-bit IBM390 representation in host bit order
/// (preserving `-0.0` as `0x8000_0000`).
///
/// # Errors
///
/// Returns `DFDLErrorKind::Unparse` if `val` is `NaN` or `±Infinity`, or if
/// rounding overflows the maximum IBM390 characteristic (`biased > 127`).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170)
/// - [IEEE 754](https://standards.ieee.org/ieee/754/6210/)
pub fn encode_ibm390_f32(val: f32) -> DFDLResult<u32> {
    // IBM System/390 HFP lacks encodings for NaN and Infinity.
    if val.is_nan() || val.is_infinite() {
        return Err(DFDLError::unparse_static(
            dfdl_types::UnparseKind::EncodingError,
            "Unparse Error: IBM System/390 floating point does not support NaN or Infinity",
        ));
    }
    // Extract IEEE binary32 sign, biased 8-bit exponent, and 23-bit mantissa.
    let raw = val.to_bits();
    let is_neg = (raw >> 31) != 0;
    let exp_raw = ((raw >> 23) & 0xFF) as i32;
    let mant = raw & 0x007F_FFFF;
    // Preserve signed zero directly.
    if exp_raw == 0 && mant == 0 {
        return Ok(if is_neg { 0x8000_0000 } else { 0 });
    }
    let (e2, norm63) = if exp_raw == 0 {
        // Subnormal f32 represents mant * 2^-149; shift leading 1 to bit 63 and adjust e2.
        let m64 = u64::from(mant);
        let lz = m64.leading_zeros() as i32;
        let norm = m64 << lz;
        let e2 = 63i32.saturating_sub(lz).saturating_sub(149);
        (e2, norm)
    } else {
        // Normal f32: restore implicit bit 23 and left-align to bit 63 (shift by 40).
        let e2 = exp_raw.saturating_sub(127);
        let norm = ((1u64 << 23) | u64::from(mant)) << 40;
        (e2, norm)
    };
    encode_ibm390_parts(is_neg, e2, norm63, 24).map(|v| v as u32)
}

/// Encodes an IEEE 754 `f64` into 64-bit IBM System/390 long hexadecimal
/// floating-point bits.
///
/// Decomposes finite normal and subnormal `f64` values into `(norm63 / 2^63) * 2^e2`
/// and encodes them into a 7-bit characteristic plus 56-bit hex fraction via
/// `encode_ibm390_parts`.
///
/// # Arguments
///
/// * `val` - Finite IEEE 754 `f64` value to encode.
///
/// # Returns
///
/// `Ok(bits)` containing the 64-bit IBM390 representation in host bit order
/// (preserving `-0.0` as `0x8000_0000_0000_0000`, and underflowing sub-range
/// IEEE values `< 16^-65` to signed zero).
///
/// # Errors
///
/// Returns `DFDLErrorKind::Unparse` if `val` is `NaN` or `±Infinity`, or if
/// `|val|` exceeds the IBM390 exponent range (`biased > 127`, i.e., `>= 16^63`).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170)
/// - [IEEE 754](https://standards.ieee.org/ieee/754/6210/)
pub fn encode_ibm390_f64(val: f64) -> DFDLResult<u64> {
    // Reject IEEE non-finite values unsupported by IBM HFP.
    if val.is_nan() || val.is_infinite() {
        return Err(DFDLError::unparse_static(
            dfdl_types::UnparseKind::OutputSinkError,
            "Unparse Error: IBM System/390 floating point does not support NaN or Infinity",
        ));
    }
    // Extract IEEE binary64 sign, biased 11-bit exponent, and 52-bit mantissa.
    let raw = val.to_bits();
    let is_neg = (raw >> 63) != 0;
    let exp_raw = ((raw >> 52) & 0x7FF) as i32;
    let mant = raw & 0x000F_FFFF_FFFF_FFFF;
    // Preserve signed zero directly.
    if exp_raw == 0 && mant == 0 {
        return Ok(if is_neg { 0x8000_0000_0000_0000 } else { 0 });
    }
    let (e2, norm63) = if exp_raw == 0 {
        // Subnormal f64 represents mant * 2^-1074; normalize leading 1 to bit 63.
        let lz = mant.leading_zeros() as i32;
        let norm = mant << lz;
        let e2 = 63i32.saturating_sub(lz).saturating_sub(1074);
        (e2, norm)
    } else {
        // Normal f64: restore implicit bit 52 and left-align to bit 63 (shift by 11).
        let e2 = exp_raw.saturating_sub(1023);
        let norm = ((1u64 << 52) | mant) << 11;
        (e2, norm)
    };
    encode_ibm390_parts(is_neg, e2, norm63, 56)
}

/// Shared encoder converting a normalized binary significand
/// `(norm63 / 2^63) * 2^e2` into an IBM System/390 HFP bit pattern.
///
/// Rewrites `2^e2 = 2^(k - 4) * 16^(q + 1)` with `k = e2.rem_euclid(4)` in
/// `0..=3` so that the base-16 fraction `F = (norm63 / 2^63) * 2^(k - 4)` lies
/// in the normalized IBM HFP interval `[1/16, 1)`. Rounds to `frac_bits` using
/// round-to-nearest-ties-to-even, handles carry renormalization (`frac >>= 4`),
/// flushes underflows (`biased < 0`) to signed zero, and rejects overflows
/// (`biased > 127`).
///
/// # Arguments
///
/// * `is_neg` - Sign bit (`true` for negative).
/// * `e2` - Unbiased base-2 exponent matching `1.xxxx * 2^e2`.
/// * `norm63` - Left-aligned 64-bit significand with bit 63 set.
/// * `frac_bits` - IBM HFP fraction width in bits (`24` for short, `56` for long).
///
/// # Returns
///
/// `Ok(bits)` with the assembled IBM390 pattern in the low `frac_bits + 8` bits.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Unparse` if the biased base-16 characteristic
/// exceeds `127`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170)
fn encode_ibm390_parts(is_neg: bool, e2: i32, norm63: u64, frac_bits: usize) -> DFDLResult<u64> {
    // Split e2 = 4*q + k so F = (norm63/2^63) * 2^(k-4) falls in [1/16, 1) with e16 = q + 1.
    let k = e2.rem_euclid(4) as usize;
    let mut e16 = e2.div_euclid(4).saturating_add(1);
    // Right shift aligning F * 2^frac_bits = norm63 >> (67 - k - frac_bits).
    let shift = 63usize
        .saturating_add(4)
        .saturating_sub(k)
        .saturating_sub(frac_bits);
    let norm128 = u128::from(norm63);
    let mut frac = (norm128 >> shift) as u64;
    if shift > 0 {
        // Apply round-to-nearest-ties-to-even over the discarded `shift` low bits.
        let rem_mask = (1u128 << shift).saturating_sub(1);
        let rem = norm128 & rem_mask;
        let half = 1u128 << shift.saturating_sub(1);
        if rem > half || (rem == half && (frac & 1) != 0) {
            frac = frac.saturating_add(1);
            // If rounding carried frac to 1.0 (2^frac_bits), rescale by 1/16 and bump e16.
            if frac >= (1u64 << frac_bits) {
                frac >>= 4;
                e16 = e16.saturating_add(1);
            }
        }
    }
    // Apply 7-bit characteristic bias (64) and check IBM HFP exponent bounds [0, 127].
    let biased = e16.saturating_add(64);
    if biased < 0 {
        // Underflow below 16^-65 flushes to signed zero.
        return Ok(if is_neg {
            1u64 << frac_bits.saturating_add(7)
        } else {
            0
        });
    }
    if biased > 127 {
        return Err(DFDLError::unparse_static(
            dfdl_types::UnparseKind::EncodingError,
            "Unparse Error: Exponent overflow encoding IBM System/390 floating point value",
        ));
    }
    // Assemble sign bit, 7-bit biased base-16 characteristic, and normalized fraction.
    let sign_bit = if is_neg {
        1u64 << frac_bits.saturating_add(7)
    } else {
        0
    };
    let exp_bits = (biased as u64) << frac_bits;
    Ok(sign_bit | exp_bits | frac)
}
