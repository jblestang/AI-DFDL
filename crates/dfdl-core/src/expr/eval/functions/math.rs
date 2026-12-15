//! XPath 3.0 / DFDL math functions (`http://www.w3.org/2005/xpath-functions/math`).
//!
//! Normative reference: [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224), [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/).

use super::FnCallCtx;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::expr::eval::helpers::value_to_f64;
use crate::infoset::value::DfdlValue;
use crate::util::get_checked;

/// Returns the inclusive `(min_args, max_args)` arity bounds for `math:*` functions.
#[must_use]
pub(super) fn arity(local: &str) -> Option<(usize, usize)> {
    match local {
        "pow" => Some((2, 2)),
        _ => None,
    }
}

/// Checks whether a finite `f64` is an exact integer, and whether it is odd, in `#![no_std]`.
#[inline]
fn classify_f64_integer(x: f64) -> (bool, bool) {
    if !x.is_finite() {
        return (false, false);
    }
    let abs_x = if x < 0.0 { -x } else { x };
    // Every IEEE-754 f64 >= 2^52 is an exact integer; >= 2^53 is always even.
    if abs_x >= 9_007_199_254_740_992.0 {
        return (true, false);
    }
    let trunc = abs_x as u64;
    if (trunc as f64) == abs_x {
        (true, (trunc & 1) == 1)
    } else {
        (false, false)
    }
}

/// Computes `ln(x)` for finite `x > 0.0` in `#![no_std]` using IEEE-754 exponent reduction
/// and an atanh Taylor series over `m in [sqrt(0.5), sqrt(2)]`.
fn ln_f64(mut x: f64) -> f64 {
    let mut k: i32 = 0;
    if x.to_bits() < (1u64 << 52) {
        x *= 4_503_599_627_370_496.0;
        k = -52;
    }
    let bits = x.to_bits();
    let exp_bits = ((bits >> 52) & 0x7FF) as i32;
    k = k.saturating_add(exp_bits.saturating_sub(1023));
    let mut m = f64::from_bits((bits & ((1u64 << 52).saturating_sub(1))) | (1023u64 << 52));
    if m > core::f64::consts::SQRT_2 {
        m *= 0.5;
        k = k.saturating_add(1);
    }
    let t = (m - 1.0) / (m + 1.0);
    let t2 = t * t;
    let mut term = t;
    let mut sum = t;
    for n in 1u32..=11u32 {
        term *= t2;
        let denom = n.saturating_mul(2).saturating_add(1) as f64;
        sum += term / denom;
    }
    2.0 * sum + (k as f64) * core::f64::consts::LN_2
}

/// Computes `e^y` in `#![no_std]` via Cody-Waite range reduction (`|r| <= ln(2)/2`)
/// and degree-16 Taylor polynomial + binary exponent scaling.
fn exp_f64(y: f64) -> f64 {
    if y > 709.782_712_893_384 {
        return f64::INFINITY;
    }
    if y < -745.133_219_101_941_2 {
        return 0.0;
    }
    const LN2_HI: f64 = 6.931_471_803_691_238e-01;
    const LN2_LO: f64 = 1.908_214_929_270_587_7e-10;
    let k_f = y / core::f64::consts::LN_2;
    let k = if k_f >= 0.0 {
        (k_f + 0.5) as i32
    } else {
        (k_f - 0.5) as i32
    };
    let r = (y - (k as f64) * LN2_HI) - (k as f64) * LN2_LO;
    let mut term = 1.0;
    let mut sum = 1.0;
    for i in 1u32..=16u32 {
        term *= r / (i as f64);
        sum += term;
    }
    if k >= 1024 {
        let scale = f64::from_bits(((k.saturating_add(1022)) as u64) << 52);
        sum * scale * 2.0
    } else if k >= -1022 {
        let scale = f64::from_bits(((k.saturating_add(1023)) as u64) << 52);
        sum * scale
    } else {
        // Subnormal output range: shift up by 2^54 then divide by 2^54.
        let scale = f64::from_bits(((k.saturating_add(1077)) as u64) << 52);
        (sum * scale) * (1.0 / 18_014_398_509_481_984.0)
    }
}

/// Evaluates XPath 3.0 `math:pow($base, $exp)` in `#![no_std]`.
fn xpath_math_pow(base: f64, exp: f64) -> f64 {
    if exp == 0.0 || base == 1.0 {
        return 1.0;
    }
    if base.is_nan() || exp.is_nan() {
        return f64::NAN;
    }
    let abs_base = if base < 0.0 { -base } else { base };
    if base == -1.0 && exp.is_infinite() {
        return 1.0;
    }
    if exp.is_infinite() {
        return if abs_base > 1.0 {
            if exp > 0.0 {
                f64::INFINITY
            } else {
                0.0
            }
        } else if exp > 0.0 {
            0.0
        } else {
            f64::INFINITY
        };
    }
    let (is_int, is_odd) = classify_f64_integer(exp);
    if base == 0.0 {
        let neg_zero = base.is_sign_negative();
        return if exp < 0.0 {
            if neg_zero && is_odd {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            }
        } else if neg_zero && is_odd {
            -0.0
        } else {
            0.0
        };
    }
    if base.is_infinite() {
        let neg_inf = base.is_sign_negative();
        return if exp > 0.0 {
            if neg_inf && is_odd {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            }
        } else if neg_inf && is_odd {
            -0.0
        } else {
            0.0
        };
    }
    if base < 0.0 && !is_int {
        return f64::NAN;
    }
    let abs_exp = if exp < 0.0 { -exp } else { exp };
    let mag = if is_int && abs_exp <= 1024.0 {
        let mut p = abs_exp as u64;
        let mut acc = 1.0_f64;
        let mut cur = abs_base;
        while p > 0 {
            if (p & 1) == 1 {
                acc *= cur;
            }
            p >>= 1;
            if p > 0 {
                cur *= cur;
            }
        }
        if exp < 0.0 {
            1.0 / acc
        } else {
            acc
        }
    } else {
        exp_f64(exp * ln_f64(abs_base))
    };
    if base < 0.0 && is_odd {
        -mag
    } else {
        mag
    }
}

/// Evaluates a function in the `math:` namespace.
pub(super) fn eval(call: &FnCallCtx<'_>, args: &[DfdlValue]) -> Option<DFDLResult<DfdlValue>> {
    match call.name.local_name.as_str() {
        "pow" => Some((|| {
            if args.len() != 2 {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: math:pow requires 2 arguments",
                ));
            }
            let a0 = get_checked(args, 0)?;
            let a1 = get_checked(args, 1)?;
            if !a0.simple_type().is_numeric() || !a1.simple_type().is_numeric() {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: math:pow arguments must be numeric",
                ));
            }
            Ok(DfdlValue::Double(xpath_math_pow(
                value_to_f64(a0),
                value_to_f64(a1),
            )))
        })()),
        _ => None,
    }
}
