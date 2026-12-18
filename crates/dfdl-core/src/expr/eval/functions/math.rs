//! XPath 3.0 / DFDL math functions (`http://www.w3.org/2005/xpath-functions/math`).
//!
//! # Purpose and Architecture
//!
//! Implements the `math:` function namespace exposed to DFDL expressions, dispatched from
//! `eval_fn_call_with_resolved` after static arity validation via `arity`. Because `dfdl-core`
//! is `#![no_std]`-compatible and cannot rely on `std::f64::{powf, ln, exp}`, transcendental
//! evaluation is implemented directly over IEEE-754 `binary64` bit representations.
//!
//! # Supported Capabilities
//!
//! - `math:pow($arg1, $arg2)`: computes `$arg1` raised to `$arg2` returning `xs:double`, matching
//!   XPath 3.0 Functions and Operators / IEEE-754 `pow` edge-case semantics (`NaN`, `±0.0`,
//!   `±INF`, `-1.0^±INF`, negative base with odd vs non-integer exponent).
//!
//! # Key Invariants
//!
//! - Integer exponents with `|exp| <= 1024.0` use exact binary exponentiation by squaring so
//!   small integer powers avoid transcendental rounding drift.
//! - Real/large exponents evaluate `exp_f64(exp * ln_f64(|base|))` using range-reduced Taylor
//!   approximations and IEEE-754 exponent scaling.
//! - Every `f64` helper handles subnormals, signed zero, and overflow/underflow without `std`.
//!
//! Normative reference: [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224), [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/).

use super::FnCallCtx;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::expr::eval::helpers::value_to_f64;
use crate::infoset::value::DfdlValue;
use crate::util::get_checked;

/// Returns the inclusive `(min_args, max_args)` arity bounds for `math:*` functions.
///
/// Checked by the function dispatcher before `eval` so wrong-arity calls fail uniformly with a
/// `SchemaDefinition` error.
///
/// # Arguments
///
/// - `local`: Unprefixed local function name in the `math:` namespace.
///
/// # Returns
///
/// - `Some((2, 2))` for `"pow"`.
/// - `None` for any unrecognized `math:` function name.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
/// - [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/)
#[must_use]
pub(super) fn arity(local: &str) -> Option<(usize, usize)> {
    match local {
        // `math:pow($arg1 as xs:double?, $arg2 as xs:double)` takes strictly 2 arguments.
        "pow" => Some((2, 2)),
        // Unknown function name in `math:` namespace.
        _ => None,
    }
}

/// Checks whether a finite `f64` is an exact integer, and whether it is odd, in `#![no_std]`.
///
/// Used by `xpath_math_pow` to preserve IEEE-754 / XPath sign semantics for negative bases,
/// `-0.0`, and `-INF` raised to odd vs even integer exponents.
///
/// # Arguments
///
/// - `x`: IEEE-754 `binary64` value to classify.
///
/// # Returns
///
/// A tuple `(is_integer, is_odd)`:
/// - `(false, false)` if `x` is `NaN`, `±INF`, or has a non-zero fractional part.
/// - `(true, true)` if `x` is a finite odd integer.
/// - `(true, false)` if `x` is a finite even integer (including `±0.0` and all `|x| >= 2^53`).
#[inline]
fn classify_f64_integer(x: f64) -> (bool, bool) {
    // Non-finite values (`NaN`, `±INF`) are never finite integers.
    if !x.is_finite() {
        return (false, false);
    }
    // Work on magnitude so `u64` truncation works symmetrically for negative exponents.
    let abs_x = if x < 0.0 { -x } else { x };
    // Every IEEE-754 f64 >= 2^52 is an exact integer; >= 2^53 is always even.
    if abs_x >= 9_007_199_254_740_992.0 {
        return (true, false);
    }
    // Since `abs_x < 2^53`, casting to `u64` truncates cleanly without saturation.
    let trunc = abs_x as u64;
    if (trunc as f64) == abs_x {
        (true, (trunc & 1) == 1)
    } else {
        (false, false)
    }
}

/// Computes `ln(x)` for finite `x > 0.0` in `#![no_std]` using IEEE-754 exponent reduction
/// and an `atanh` Taylor series over `m` in `[sqrt(0.5), sqrt(2)]`.
///
/// Decomposes `x = m * 2^k` so `m` lies in `[sqrt(0.5), sqrt(2)]`, ensuring
/// `|t| = |(m - 1) / (m + 1)| <= (sqrt(2) - 1) / (sqrt(2) + 1) ~= 0.1716` where the
/// 12-term odd-power `atanh` series converges to full `f64` precision.
///
/// # Arguments
///
/// - `x`: Strictly positive, finite `f64` input (`0.0 < x < f64::INFINITY`).
///
/// # Returns
///
/// Natural logarithm `ln(x)` in `f64`.
fn ln_f64(mut x: f64) -> f64 {
    let mut k: i32 = 0;
    // Normalize IEEE-754 subnormals (`biased_exp == 0`, i.e., `bits < 2^52`) by multiplying by
    // `2^52` and compensating with `k = -52`.
    if x.to_bits() < (1u64 << 52) {
        x *= 4_503_599_627_370_496.0;
        k = -52;
    }
    // Extract biased 11-bit exponent and compute unbiased binary exponent `k`.
    let bits = x.to_bits();
    let exp_bits = ((bits >> 52) & 0x7FF) as i32;
    k = k.saturating_add(exp_bits.saturating_sub(1023));
    // Reassemble mantissa with bias `1023` (`2^0`) so `m` lies in `[1.0, 2.0)`.
    let mut m = f64::from_bits((bits & ((1u64 << 52).saturating_sub(1))) | (1023u64 << 52));
    // Shift values above `sqrt(2)` down into `[sqrt(0.5), sqrt(2)]` to halve the series bound.
    if m > core::f64::consts::SQRT_2 {
        m *= 0.5;
        k = k.saturating_add(1);
    }
    // Evaluate `ln(m) = 2 * atanh(t)` where `t = (m - 1) / (m + 1)`.
    let t = (m - 1.0) / (m + 1.0);
    let t2 = t * t;
    let mut term = t;
    let mut sum = t;
    // Sum odd powers `t^(2n+1) / (2n+1)` for `n = 1..=11` (up to `t^23 / 23`, error < 1e-19).
    for n in 1u32..=11u32 {
        term *= t2;
        let denom = n.saturating_mul(2).saturating_add(1) as f64;
        sum += term / denom;
    }
    // Reconstruct `ln(x) = ln(m) + k * ln(2)`.
    2.0 * sum + (k as f64) * core::f64::consts::LN_2
}

/// Computes `e^y` in `#![no_std]` via Cody-Waite range reduction (`|r| <= ln(2)/2`)
/// and degree-16 Taylor polynomial + binary exponent scaling.
///
/// Splits `y = k * ln(2) + r` using a high/low `ln(2)` representation to preserve accuracy
/// during subtraction, evaluates `e^r` on `[-ln(2)/2, ln(2)/2]`, and scales by `2^k` across
/// normal, near-overflow, and subnormal IEEE-754 exponent regimes.
///
/// # Arguments
///
/// - `y`: Finite or infinite `f64` exponent.
///
/// # Returns
///
/// `e^y`, clamping to `f64::INFINITY` above the `f64::MAX` log threshold and `0.0` below the
/// smallest subnormal log threshold.
fn exp_f64(y: f64) -> f64 {
    // Fast overflow guard: `ln(f64::MAX) ~= 709.782712893384`.
    if y > 709.782_712_893_384 {
        return f64::INFINITY;
    }
    // Fast underflow guard: `ln(2^-1074) ~= -745.1332191019412`.
    if y < -745.133_219_101_941_2 {
        return 0.0;
    }
    // High/low Cody-Waite split of `ln(2)` so `y - k * LN2_HI` cancels exact leading bits.
    const LN2_HI: f64 = 6.931_471_803_691_238e-01;
    const LN2_LO: f64 = 1.908_214_929_270_587_7e-10;
    // Round `y / ln(2)` to the nearest integer `k` so `|r| <= ln(2)/2 ~= 0.3466`.
    let k_f = y / core::f64::consts::LN_2;
    let k = if k_f >= 0.0 {
        (k_f + 0.5) as i32
    } else {
        (k_f - 0.5) as i32
    };
    let r = (y - (k as f64) * LN2_HI) - (k as f64) * LN2_LO;
    // Evaluate `e^r` via degree-16 Taylor polynomial `sum_{i=0}^{16} r^i / i!`.
    let mut term = 1.0;
    let mut sum = 1.0;
    for i in 1u32..=16u32 {
        term *= r / (i as f64);
        sum += term;
    }
    // Scale `sum` by `2^k` via IEEE-754 exponent construction across three exponent regimes.
    if k >= 1024 {
        // `k == 1024` cannot encode `k + 1023 == 2047` (reserved for `Inf`/`NaN`); scale by `2^(k-1) * 2.0`.
        let scale = f64::from_bits(((k.saturating_add(1022)) as u64) << 52);
        sum * scale * 2.0
    } else if k >= -1022 {
        // Normal output range: directly construct `2^k` with biased exponent `k + 1023`.
        let scale = f64::from_bits(((k.saturating_add(1023)) as u64) << 52);
        sum * scale
    } else {
        // Subnormal output range: shift up by 2^54 then divide by 2^54.
        let scale = f64::from_bits(((k.saturating_add(1077)) as u64) << 52);
        (sum * scale) * (1.0 / 18_014_398_509_481_984.0)
    }
}

/// Evaluates XPath 3.0 `math:pow($base, $exp)` in `#![no_std]`.
///
/// Implements full IEEE-754 `pow` / XPath 3.0 `math:pow` special-value rules before computing
/// either exact binary exponentiation (for integer exponents with `|exp| <= 1024`) or
/// `exp_f64(exp * ln_f64(|base|))` for general real exponents.
///
/// # Arguments
///
/// - `base`: Base operand converted to `f64`.
/// - `exp`: Exponent operand converted to `f64`.
///
/// # Returns
///
/// `base^exp` as an IEEE-754 `f64` following XPath 3.0 `math:pow` semantics.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
/// - [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/)
fn xpath_math_pow(base: f64, exp: f64) -> f64 {
    // IEEE-754 / XPath rule: `x^0 = 1` (including `NaN^0` and `INF^0`) and `1^y = 1` (even `1^NaN`).
    if exp == 0.0 || base == 1.0 {
        return 1.0;
    }
    // Propagate `NaN` for all remaining combinations.
    if base.is_nan() || exp.is_nan() {
        return f64::NAN;
    }
    let abs_base = if base < 0.0 { -base } else { base };
    // `(-1)^±INF = 1.0` per IEEE-754 / XPath `math:pow`.
    if base == -1.0 && exp.is_infinite() {
        return 1.0;
    }
    // Handle infinite exponent for `|base| != 1.0`: diverges to `INF` or decays to `0.0`.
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
    // Classify `exp` once for zero/infinite/negative-base parity rules.
    let (is_int, is_odd) = classify_f64_integer(exp);
    // Zero base (`+0.0` or `-0.0`): negative exp yields `±INF`, positive exp yields `±0.0`,
    // preserving the negative sign only when `base` is `-0.0` and `exp` is an odd integer.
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
    // Infinite base (`+INF` or `-INF`): positive exp yields `±INF`, negative exp yields `±0.0`,
    // preserving the negative sign only when `base` is `-INF` and `exp` is an odd integer.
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
    // Finite negative base raised to a non-integer exponent has no real value -> `NaN`.
    if base < 0.0 && !is_int {
        return f64::NAN;
    }
    let abs_exp = if exp < 0.0 { -exp } else { exp };
    // Compute magnitude: use exact exponentiation by squaring for small integer exponents
    // (`|exp| <= 1024`) to avoid `ln`/`exp` rounding noise, otherwise fall back to `e^(exp * ln|base|)`.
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
        // Invert magnitude for negative integer exponents.
        if exp < 0.0 {
            1.0 / acc
        } else {
            acc
        }
    } else {
        exp_f64(exp * ln_f64(abs_base))
    };
    // Negate the magnitude when a negative finite base is raised to an odd integer exponent.
    if base < 0.0 && is_odd {
        -mag
    } else {
        mag
    }
}

/// Evaluates a function in the `math:` namespace.
///
/// Supports `math:pow($base, $exp)` by validating that both arguments are numeric, coercing them
/// to IEEE-754 `f64`, and returning `DfdlValue::Double`.
///
/// # Arguments
///
/// - `call`: Call metadata carrying the resolved `QName` in the `math:` namespace.
/// - `args`: Pre-evaluated argument slice (expected length `2` for `math:pow`).
///
/// # Returns
///
/// - `None` if `call.name.local_name` is not a supported `math:` function.
/// - `Some(Ok(DfdlValue::Double(_)))` on valid `math:pow` evaluation.
/// - `Some(Err(err))` if arity or numeric type checks fail.
///
/// # Errors
///
/// - Returns `DFDLErrorKind::SchemaDefinition` when `math:pow` is called with `args.len() != 2`
///   or with any non-numeric argument.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
/// - [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/)
pub(super) fn eval(call: &FnCallCtx<'_>, args: &[DfdlValue]) -> Option<DFDLResult<DfdlValue>> {
    match call.name.local_name.as_str() {
        "pow" => Some((|| {
            // Defensive arity check in case `eval` is invoked directly without dispatcher pre-check.
            if args.len() != 2 {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: math:pow requires 2 arguments",
                ));
            }
            let a0 = get_checked(args, 0)?;
            let a1 = get_checked(args, 1)?;
            // Reject non-numeric types (strings, booleans, hexBinary, etc.) per XPath `math:pow`.
            if !a0.simple_type().is_numeric() || !a1.simple_type().is_numeric() {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: math:pow arguments must be numeric",
                ));
            }
            // Coerce numeric operands to `f64` and compute `base^exp` in `#![no_std]`.
            Ok(DfdlValue::Double(xpath_math_pow(
                value_to_f64(a0),
                value_to_f64(a1),
            )))
        })()),
        // Unrecognized `math:` local name.
        _ => None,
    }
}
