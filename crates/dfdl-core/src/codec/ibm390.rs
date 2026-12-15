//! IBM System/390 hexadecimal floating-point codecs (DFDL §13.8).
//!
//! Normative reference: [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170), [IEEE 754](https://standards.ieee.org/ieee/754/6210/).

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};

/// Decodes a 32-bit IBM System/390 hexadecimal floating-point value into IEEE 754 `f32`.
/// Returns `Parse` error when a finite IBM390 value overflows IEEE 754 binary32 range (`> f32::MAX`).
pub fn decode_ibm390_f32(bits: u32) -> DFDLResult<f32> {
    let sign = (bits >> 31) != 0;
    let exp_raw = ((bits >> 24) & 0x7F) as u8;
    let frac24 = bits & 0x00FF_FFFF;
    if frac24 == 0 {
        return Ok(if sign { -0.0 } else { 0.0 });
    }
    let exp16 = i32::from(exp_raw).saturating_sub(64);
    let frac56 = u64::from(frac24) << 32;
    let lz = frac56.leading_zeros() as i32;
    let norm = frac56 << lz;
    let e2 = exp16.saturating_mul(4).saturating_add(7).saturating_sub(lz);
    let ieee_bits = pack_ieee_bits(sign, e2, norm, 8, 23, 127) as u32;
    let f = f32::from_bits(ieee_bits);
    if !f.is_finite() {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!(
                "Parse Error: IBM System/390 short float (0x{:08X}) overflows IEEE 754 xs:float range",
                bits
            ),
        ));
    }
    Ok(f)
}

/// Decodes a 64-bit IBM System/390 hexadecimal floating-point value into IEEE 754 `f64`.
pub fn decode_ibm390_f64(bits: u64) -> f64 {
    let sign = (bits >> 63) != 0;
    let exp_raw = ((bits >> 56) & 0x7F) as u8;
    let frac56 = bits & 0x00FF_FFFF_FFFF_FFFF;
    if frac56 == 0 {
        return if sign { -0.0 } else { 0.0 };
    }
    let exp16 = i32::from(exp_raw).saturating_sub(64);
    let lz = frac56.leading_zeros() as i32;
    let norm = frac56 << lz;
    let e2 = exp16.saturating_mul(4).saturating_add(7).saturating_sub(lz);
    let ieee_bits = pack_ieee_bits(sign, e2, norm, 11, 52, 1023);
    f64::from_bits(ieee_bits)
}

/// Packs normalized IEEE significand `(norm / 2^63) * 2^e2` into IEEE 754 binary32/binary64 bit pattern.
fn pack_ieee_bits(
    sign: bool,
    mut e2: i32,
    norm: u64,
    exp_bits: usize,
    mant_bits: usize,
    exp_bias: i32,
) -> u64 {
    let sign_shift = exp_bits.saturating_add(mant_bits);
    let sign_mask = if sign { 1u64 << sign_shift } else { 0 };
    let max_e2 = exp_bias;
    let min_norm_e2 = 1i32.saturating_sub(exp_bias);
    let max_exp_field = (1u64 << exp_bits).saturating_sub(1);

    if e2 > max_e2 {
        return sign_mask | (max_exp_field << mant_bits);
    }

    let drop = 63usize.saturating_sub(mant_bits);
    if e2 >= min_norm_e2 {
        let mut mant_with_imp = norm >> drop;
        let rem_mask = (1u64 << drop).saturating_sub(1);
        let rem = norm & rem_mask;
        let half = 1u64 << drop.saturating_sub(1);
        if rem > half || (rem == half && (mant_with_imp & 1) != 0) {
            mant_with_imp = mant_with_imp.saturating_add(1);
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

    let sub_shift = (min_norm_e2.saturating_sub(e2)) as usize;
    let total_drop = drop.saturating_add(sub_shift);
    if total_drop > 64 {
        return sign_mask;
    }
    let norm128 = u128::from(norm);
    let mut sub_mant = (norm128 >> total_drop) as u64;
    let rem_mask = (1u128 << total_drop).saturating_sub(1);
    let rem = norm128 & rem_mask;
    let half = 1u128 << total_drop.saturating_sub(1);
    if rem > half || (rem == half && (sub_mant & 1) != 0) {
        sub_mant = sub_mant.saturating_add(1);
        if sub_mant >= (1u64 << mant_bits) {
            let mant_mask = (1u64 << mant_bits).saturating_sub(1);
            return sign_mask | (1u64 << mant_bits) | (sub_mant & mant_mask);
        }
    }
    sign_mask | sub_mant
}

/// Encodes an IEEE 754 `f32` into 32-bit IBM System/390 hexadecimal floating-point bits.
pub fn encode_ibm390_f32(val: f32) -> DFDLResult<u32> {
    if val.is_nan() || val.is_infinite() {
        return Err(DFDLError::new_static(
            DFDLErrorKind::Unparse,
            "Unparse Error: IBM System/390 floating point does not support NaN or Infinity",
        ));
    }
    let raw = val.to_bits();
    let is_neg = (raw >> 31) != 0;
    let exp_raw = ((raw >> 23) & 0xFF) as i32;
    let mant = raw & 0x007F_FFFF;
    if exp_raw == 0 && mant == 0 {
        return Ok(if is_neg { 0x8000_0000 } else { 0 });
    }
    let (e2, norm63) = if exp_raw == 0 {
        let m64 = u64::from(mant);
        let lz = m64.leading_zeros() as i32;
        let norm = m64 << lz;
        let e2 = 63i32.saturating_sub(lz).saturating_sub(149);
        (e2, norm)
    } else {
        let e2 = exp_raw.saturating_sub(127);
        let norm = ((1u64 << 23) | u64::from(mant)) << 40;
        (e2, norm)
    };
    encode_ibm390_parts(is_neg, e2, norm63, 24).map(|v| v as u32)
}

/// Encodes an IEEE 754 `f64` into 64-bit IBM System/390 hexadecimal floating-point bits.
pub fn encode_ibm390_f64(val: f64) -> DFDLResult<u64> {
    if val.is_nan() || val.is_infinite() {
        return Err(DFDLError::new_static(
            DFDLErrorKind::Unparse,
            "Unparse Error: IBM System/390 floating point does not support NaN or Infinity",
        ));
    }
    let raw = val.to_bits();
    let is_neg = (raw >> 63) != 0;
    let exp_raw = ((raw >> 52) & 0x7FF) as i32;
    let mant = raw & 0x000F_FFFF_FFFF_FFFF;
    if exp_raw == 0 && mant == 0 {
        return Ok(if is_neg { 0x8000_0000_0000_0000 } else { 0 });
    }
    let (e2, norm63) = if exp_raw == 0 {
        let lz = mant.leading_zeros() as i32;
        let norm = mant << lz;
        let e2 = 63i32.saturating_sub(lz).saturating_sub(1074);
        (e2, norm)
    } else {
        let e2 = exp_raw.saturating_sub(1023);
        let norm = ((1u64 << 52) | mant) << 11;
        (e2, norm)
    };
    encode_ibm390_parts(is_neg, e2, norm63, 56)
}

/// Shared encoder from normalized IEEE significand `(norm63 / 2^63) * 2^e2` to IBM390 bits.
fn encode_ibm390_parts(is_neg: bool, e2: i32, norm63: u64, frac_bits: usize) -> DFDLResult<u64> {
    let k = e2.rem_euclid(4) as usize;
    let mut e16 = e2.div_euclid(4).saturating_add(1);
    let shift = 63usize
        .saturating_add(4)
        .saturating_sub(k)
        .saturating_sub(frac_bits);
    let norm128 = u128::from(norm63);
    let mut frac = (norm128 >> shift) as u64;
    if shift > 0 {
        let rem_mask = (1u128 << shift).saturating_sub(1);
        let rem = norm128 & rem_mask;
        let half = 1u128 << shift.saturating_sub(1);
        if rem > half || (rem == half && (frac & 1) != 0) {
            frac = frac.saturating_add(1);
            if frac >= (1u64 << frac_bits) {
                frac >>= 4;
                e16 = e16.saturating_add(1);
            }
        }
    }
    let biased = e16.saturating_add(64);
    if biased < 0 {
        return Ok(if is_neg { 1u64 << frac_bits.saturating_add(7) } else { 0 });
    }
    if biased > 127 {
        return Err(DFDLError::new_static(
            DFDLErrorKind::Unparse,
            "Unparse Error: Exponent overflow encoding IBM System/390 floating point value",
        ));
    }
    let sign_bit = if is_neg { 1u64 << frac_bits.saturating_add(7) } else { 0 };
    let exp_bits = (biased as u64) << frac_bits;
    Ok(sign_bit | exp_bits | frac)
}

