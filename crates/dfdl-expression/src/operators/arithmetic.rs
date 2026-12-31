//! Binary arithmetic expression operators (`+`, `-`, `*`, `div`, `idiv`, `mod`).

use dfdl_infoset::DfdlValue;
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};

use super::exact_decimal::{
    i128_to_int_result, signed_i128_to_int_result, value_to_exact_decimal, ExactDecimal,
};
use super::{f64_trunc_to_decimal_int, proc_err, value_to_f32};
use crate::helpers::{value_to_f64, value_to_i128};


/// Evaluates binary addition (`left + right`) following XPath 2.0 numeric promotion rules.
///
/// Promotion order: `integer -> Decimal -> Float -> Double`. Integer additions use checked
/// arithmetic and `ExactDecimal` handles exact base-10 addition up to 38 significant digits.
///
/// # Arguments
/// - `left`: Left-hand numeric operand (normally pre-widened via `coerce_numeric`).
/// - `right`: Right-hand numeric operand.
///
/// # Returns
/// Sum in the promoted numeric type (`Int`, `Long`, `UnsignedLong`, `Decimal`, `Float`, or
/// `Double`).
///
/// # Errors
/// Returns arithmetic overflow when integer or 38-digit decimal capacity is exceeded, or
/// `DFDLErrorKind::TypeError` for unsupported operand types.
///
/// # Normative References
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
pub(crate) fn eval_add(left: DfdlValue, right: DfdlValue) -> DFDLResult<DfdlValue> {
    match (left, right) {
        // Decimal combined with another numeric type promotes to Double/Float or exact Decimal.
        (DfdlValue::Decimal(ref s), ref other) | (ref other, DfdlValue::Decimal(ref s)) => {
            // `Decimal + Double` promotes the decimal literal to `f64` per XPath 2.0.
            if let DfdlValue::Double(d) = other {
                // Trim surrounding XML whitespace before IEEE float parsing; fallback `0.0` on invalid text.
                let a = s.trim().parse::<f64>().unwrap_or(0.0);
                Ok(DfdlValue::Double(a + d))
            // `Decimal + Float` promotes the decimal literal to `f32` per XPath 2.0.
            } else if let DfdlValue::Float(f) = other {
                // Trim surrounding XML whitespace before IEEE single-precision parsing.
                let a = s.trim().parse::<f32>().unwrap_or(0.0);
                Ok(DfdlValue::Float(a + f))
            // `Decimal + Decimal/Integer` evaluates in exact base-10 fixed point.
            } else if let (Some(da), Some(db)) =
                (ExactDecimal::parse(s), value_to_exact_decimal(other))
            {
                if let Some(sum) = da.checked_add(db) {
                    // Format sum without trailing fractional zeros per XSD canonical decimal form.
                    Ok(DfdlValue::Decimal(sum.format_canonical()))
                } else {
                    // Scale alignment or `i128` addition overflowed.
                    Err(DFDLError::arithmetic_overflow("Decimal addition overflow"))
                }
            // Input literal or operand could not fit inside 38-digit `ExactDecimal`.
            } else {
                Err(DFDLError::arithmetic_overflow(
                    "Decimal addition overflow (exceeds 38 significant digits)",
                ))
            }
        }
        // Exact signed integer addition widening to `Decimal` on 64-bit overflow (`AUD-014`).
        (DfdlValue::Long(a), DfdlValue::Long(b)) => {
            signed_i128_to_int_result(i128::from(a).saturating_add(i128::from(b)), false)
        }
        // Direct `Int + Int` path (widens to `Long` when exceeding `i32`).
        (DfdlValue::Int(a), DfdlValue::Int(b)) => {
            signed_i128_to_int_result(i128::from(a).saturating_add(i128::from(b)), true)
        }
        // Mixed `Int + Long` widens the `i32` operand to `i128` and promotes to `Decimal` on overflow.
        (DfdlValue::Int(a), DfdlValue::Long(b)) | (DfdlValue::Long(b), DfdlValue::Int(a)) => {
            signed_i128_to_int_result(i128::from(a).saturating_add(i128::from(b)), false)
        }
        // `UnsignedLong` promotes to `Double` when paired with `Double` (both operand orders).
        (DfdlValue::UnsignedLong(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(a as f64 + b)),
        (DfdlValue::Double(a), DfdlValue::UnsignedLong(b)) => Ok(DfdlValue::Double(a + b as f64)),
        // `UnsignedLong` promotes to `Float` when paired with `Float` (both operand orders).
        (DfdlValue::UnsignedLong(a), DfdlValue::Float(b)) => Ok(DfdlValue::Float(a as f32 + b)),
        (DfdlValue::Float(a), DfdlValue::UnsignedLong(b)) => Ok(DfdlValue::Float(a + b as f32)),
        // `UnsignedLong` paired with any integer evaluates in exact `i128` before range check.
        (DfdlValue::UnsignedLong(a), other) | (other, DfdlValue::UnsignedLong(a)) => {
            if let Some(b) = value_to_i128(&other) {
                // Addition in `i128` prevents wrap-around for `UnsignedLong + negative Long`.
                let sum = i128::from(a).checked_add(b).ok_or_else(|| {
                    DFDLError::arithmetic_overflow("UnsignedLong addition overflow")
                })?;
                // Downcast back to `Long` or `UnsignedLong`, failing if outside `i64::MIN..=u64::MAX`.
                i128_to_int_result(sum, "UnsignedLong addition overflow")
            } else {
                // Non-integer operand (`other` is neither integer nor integral decimal).
                Err(DFDLError::type_error_static(
                    dfdl_types::TypeErrorKind::InvalidCast,
                    "Type mismatch in addition",
                ))
            }
        }
        // IEEE 754 `Double` + `Double`: exact double-precision floating-point sum.
        (DfdlValue::Double(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(a + b)),
        // `Float` + `Double` promotes `Float` losslessly to `f64` (both operand orders).
        (DfdlValue::Float(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(f64::from(a) + b)),
        (DfdlValue::Double(a), DfdlValue::Float(b)) => Ok(DfdlValue::Double(a + f64::from(b))),
        // `Long` + `Double` promotes `Long` to `f64` (both operand orders).
        (DfdlValue::Long(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(a as f64 + b)),
        (DfdlValue::Double(a), DfdlValue::Long(b)) => Ok(DfdlValue::Double(a + b as f64)),
        // `Float` + `Float`: single-precision IEEE 754 sum.
        (DfdlValue::Float(a), DfdlValue::Float(b)) => Ok(DfdlValue::Float(a + b)),
        // `Long` + `Float` promotes `Long` to `f32` (both operand orders).
        (DfdlValue::Long(a), DfdlValue::Float(b)) => Ok(DfdlValue::Float(a as f32 + b)),
        (DfdlValue::Float(a), DfdlValue::Long(b)) => Ok(DfdlValue::Float(a + b as f32)),
        // Fallback for non-numeric or uncoerced operand combinations.
        _ => Err(DFDLError::type_error_static(
            dfdl_types::TypeErrorKind::IncompatibleOperands,
            "Type mismatch in addition",
        )),
    }
}


/// Evaluates binary subtraction (`left - right`) following XPath 2.0 numeric promotion rules.
///
/// Preserves operand order for asymmetric `Decimal` and `UnsignedLong` combinations.
///
/// # Arguments
/// - `left`: Minuend operand.
/// - `right`: Subtrahend operand.
///
/// # Returns
/// Difference in the promoted numeric type (`Int`, `Long`, `UnsignedLong`, `Decimal`, `Float`,
/// or `Double`).
///
/// # Errors
/// Returns arithmetic overflow when integer or 38-digit decimal capacity is exceeded, or
/// `DFDLErrorKind::TypeError` on non-numeric operand mismatch.
///
/// # Normative References
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
pub(crate) fn eval_sub(left: DfdlValue, right: DfdlValue) -> DFDLResult<DfdlValue> {
    match (left, right) {
        // Left operand is `Decimal`: promote to `Double`/`Float` or compute `da - db`.
        (DfdlValue::Decimal(ref s), ref other) => {
            // `Decimal - Double` promotes `Decimal` to `f64`.
            if let DfdlValue::Double(d) = other {
                let a = s.trim().parse::<f64>().unwrap_or(0.0);
                Ok(DfdlValue::Double(a - d))
            // `Decimal - Float` promotes `Decimal` to `f32`.
            } else if let DfdlValue::Float(f) = other {
                let a = s.trim().parse::<f32>().unwrap_or(0.0);
                Ok(DfdlValue::Float(a - f))
            // Exact base-10 subtraction for `Decimal - Decimal/Integer`.
            } else if let (Some(da), Some(db)) =
                (ExactDecimal::parse(s), value_to_exact_decimal(other))
            {
                if let Some(diff) = da.checked_sub(db) {
                    Ok(DfdlValue::Decimal(diff.format_canonical()))
                } else {
                    // Aligned subtraction exceeded `i128` bounds.
                    Err(DFDLError::arithmetic_overflow(
                        "Decimal subtraction overflow",
                    ))
                }
            } else {
                // One or both operands exceeded 38 significant digits or failed decimal parsing.
                Err(DFDLError::arithmetic_overflow(
                    "Decimal subtraction overflow (exceeds 38 significant digits)",
                ))
            }
        }
        // Right operand is `Decimal`: promote to `Double`/`Float` or compute `da - db`.
        (ref other, DfdlValue::Decimal(ref s)) => {
            // `Double - Decimal` promotes `Decimal` to `f64`.
            if let DfdlValue::Double(d) = other {
                let b = s.trim().parse::<f64>().unwrap_or(0.0);
                Ok(DfdlValue::Double(d - b))
            // `Float - Decimal` promotes `Decimal` to `f32`.
            } else if let DfdlValue::Float(f) = other {
                let b = s.trim().parse::<f32>().unwrap_or(0.0);
                Ok(DfdlValue::Float(f - b))
            // Exact base-10 subtraction for `Integer - Decimal`.
            } else if let (Some(da), Some(db)) =
                (value_to_exact_decimal(other), ExactDecimal::parse(s))
            {
                if let Some(diff) = da.checked_sub(db) {
                    Ok(DfdlValue::Decimal(diff.format_canonical()))
                } else {
                    // Aligned subtraction exceeded `i128` bounds.
                    Err(DFDLError::arithmetic_overflow(
                        "Decimal subtraction overflow",
                    ))
                }
            } else {
                // One or both operands exceeded 38 significant digits or failed decimal parsing.
                Err(DFDLError::arithmetic_overflow(
                    "Decimal subtraction overflow (exceeds 38 significant digits)",
                ))
            }
        }
        // Exact signed integer subtraction widening to `Decimal` on 64-bit overflow (`AUD-014`).
        (DfdlValue::Long(a), DfdlValue::Long(b)) => {
            signed_i128_to_int_result(i128::from(a).saturating_sub(i128::from(b)), false)
        }
        // Direct `Int - Int` path (widens to `Long` when exceeding `i32`).
        (DfdlValue::Int(a), DfdlValue::Int(b)) => {
            signed_i128_to_int_result(i128::from(a).saturating_sub(i128::from(b)), true)
        }
        // Asymmetric `Int - Long` and `Long - Int` widen to `i128` and promote to `Decimal` on overflow.
        (DfdlValue::Int(a), DfdlValue::Long(b)) => {
            signed_i128_to_int_result(i128::from(a).saturating_sub(i128::from(b)), false)
        }
        (DfdlValue::Long(a), DfdlValue::Int(b)) => {
            signed_i128_to_int_result(i128::from(a).saturating_sub(i128::from(b)), false)
        }
        // `UnsignedLong` promotes to `Double` when paired with `Double` (both operand orders).
        (DfdlValue::UnsignedLong(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(a as f64 - b)),
        (DfdlValue::Double(a), DfdlValue::UnsignedLong(b)) => Ok(DfdlValue::Double(a - b as f64)),
        // `UnsignedLong` promotes to `Float` when paired with `Float` (both operand orders).
        (DfdlValue::UnsignedLong(a), DfdlValue::Float(b)) => Ok(DfdlValue::Float(a as f32 - b)),
        (DfdlValue::Float(a), DfdlValue::UnsignedLong(b)) => Ok(DfdlValue::Float(a - b as f32)),
        // `UnsignedLong` minus integer evaluated in exact `i128` (allows negative results).
        (DfdlValue::UnsignedLong(a), ref other) => {
            if let Some(b) = value_to_i128(other) {
                // Subtract in `i128` so `u64 - i64` and negative differences stay exact.
                let diff = i128::from(a).checked_sub(b).ok_or_else(|| {
                    DFDLError::arithmetic_overflow("UnsignedLong subtraction overflow")
                })?;
                // Return `Long` if within `i64` bounds, else `UnsignedLong`, else overflow.
                i128_to_int_result(diff, "UnsignedLong subtraction overflow")
            } else {
                // Reject non-integer RHS (`other`).
                Err(DFDLError::type_error_static(
                    dfdl_types::TypeErrorKind::IncompatibleOperands,
                    "Type mismatch in subtraction",
                ))
            }
        }
        // Integer minus `UnsignedLong` evaluated in exact `i128`.
        (ref other, DfdlValue::UnsignedLong(b)) => {
            if let Some(a) = value_to_i128(other) {
                // Subtract in `i128` so `i64 - u64` handles full signed/unsigned dynamic range.
                let diff = a.checked_sub(i128::from(b)).ok_or_else(|| {
                    DFDLError::arithmetic_overflow("UnsignedLong subtraction overflow")
                })?;
                // Return `Long` if within `i64` bounds, else `UnsignedLong`, else overflow.
                i128_to_int_result(diff, "UnsignedLong subtraction overflow")
            } else {
                // Reject non-integer LHS (`other`).
                Err(DFDLError::type_error_static(
                    dfdl_types::TypeErrorKind::IncompatibleOperands,
                    "Type mismatch in subtraction",
                ))
            }
        }
        // IEEE 754 `Double` and `Float` combinations (`Double` dominates `Float` and `Long`).
        (DfdlValue::Double(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(a - b)),
        // `Float` mixed with `Double` widens the `f32` operand losslessly to `f64`.
        (DfdlValue::Float(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(f64::from(a) - b)),
        (DfdlValue::Double(a), DfdlValue::Float(b)) => Ok(DfdlValue::Double(a - f64::from(b))),
        // `Long` mixed with `Double` promotes the 64-bit integer to `f64`.
        (DfdlValue::Long(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(a as f64 - b)),
        (DfdlValue::Double(a), DfdlValue::Long(b)) => Ok(DfdlValue::Double(a - b as f64)),
        // `Float` - `Float` stays in single precision (`f32`).
        (DfdlValue::Float(a), DfdlValue::Float(b)) => Ok(DfdlValue::Float(a - b)),
        // `Long` mixed with `Float` promotes the integer operand to `f32`.
        (DfdlValue::Long(a), DfdlValue::Float(b)) => Ok(DfdlValue::Float(a as f32 - b)),
        (DfdlValue::Float(a), DfdlValue::Long(b)) => Ok(DfdlValue::Float(a - b as f32)),
        // Fallback for non-numeric or uncoerced operand combinations.
        _ => Err(DFDLError::type_error_static(
            dfdl_types::TypeErrorKind::IncompatibleOperands,
            "Type mismatch in subtraction",
        )),
    }
}


/// Evaluates binary multiplication (`left * right`) following XPath 2.0 numeric promotion rules.
///
/// # Arguments
/// - `left`: Left-hand factor.
/// - `right`: Right-hand factor.
///
/// # Returns
/// Product in the promoted numeric type (`Int`, `Long`, `UnsignedLong`, `Decimal`, `Float`, or
/// `Double`).
///
/// # Errors
/// Returns arithmetic overflow when integer or 38-digit decimal capacity is exceeded, or
/// `DFDLErrorKind::TypeError` on non-numeric operand mismatch.
///
/// # Normative References
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
pub(crate) fn eval_mul(left: DfdlValue, right: DfdlValue) -> DFDLResult<DfdlValue> {
    match (left, right) {
        // Decimal multiplication promotes to Float/Double when paired with IEEE floats, else exact.
        (DfdlValue::Decimal(ref s), ref other) | (ref other, DfdlValue::Decimal(ref s)) => {
            // `Decimal * Double` promotes `Decimal` to `f64`.
            if let DfdlValue::Double(d) = other {
                let a = s.trim().parse::<f64>().unwrap_or(0.0);
                Ok(DfdlValue::Double(a * d))
            // `Decimal * Float` promotes `Decimal` to `f32`.
            } else if let DfdlValue::Float(f) = other {
                let a = s.trim().parse::<f32>().unwrap_or(0.0);
                Ok(DfdlValue::Float(a * f))
            // Exact base-10 multiplication for `Decimal * Decimal/Integer`.
            } else if let (Some(da), Some(db)) =
                (ExactDecimal::parse(s), value_to_exact_decimal(other))
            {
                if let Some(prod) = da.checked_mul(db) {
                    // Format exact product canonically without trailing fractional zeros.
                    Ok(DfdlValue::Decimal(prod.format_canonical()))
                } else {
                    // Scale sum or `i128` mantissa product overflowed.
                    Err(DFDLError::arithmetic_overflow(
                        "Decimal multiplication overflow",
                    ))
                }
            } else {
                // One or both operands exceeded 38 significant digits.
                Err(DFDLError::arithmetic_overflow(
                    "Decimal multiplication overflow (exceeds 38 significant digits)",
                ))
            }
        }
        // Exact signed integer multiplication widening to `Decimal` on 64-bit overflow (`AUD-014`).
        (DfdlValue::Long(a), DfdlValue::Long(b)) => {
            match i128::from(a).checked_mul(i128::from(b)) {
                Some(prod) => signed_i128_to_int_result(prod, false),
                None => Err(DFDLError::arithmetic_overflow(
                    "Long multiplication overflow",
                )),
            }
        }
        // Direct `Int * Int` path (widens to `Long` when exceeding `i32`).
        (DfdlValue::Int(a), DfdlValue::Int(b)) => {
            signed_i128_to_int_result(i128::from(a).saturating_mul(i128::from(b)), true)
        }
        // Mixed `Int * Long` widens to `i128` and promotes to `Decimal` on overflow.
        (DfdlValue::Int(a), DfdlValue::Long(b)) | (DfdlValue::Long(b), DfdlValue::Int(a)) => {
            match i128::from(a).checked_mul(i128::from(b)) {
                Some(prod) => signed_i128_to_int_result(prod, false),
                None => Err(DFDLError::arithmetic_overflow("Multiplication overflow")),
            }
        }
        // `UnsignedLong` promotes to `Double` when paired with `Double` (both operand orders).
        (DfdlValue::UnsignedLong(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(a as f64 * b)),
        (DfdlValue::Double(a), DfdlValue::UnsignedLong(b)) => Ok(DfdlValue::Double(a * b as f64)),
        // `UnsignedLong` promotes to `Float` when paired with `Float` (both operand orders).
        (DfdlValue::UnsignedLong(a), DfdlValue::Float(b)) => Ok(DfdlValue::Float(a as f32 * b)),
        (DfdlValue::Float(a), DfdlValue::UnsignedLong(b)) => Ok(DfdlValue::Float(a * b as f32)),
        // Exact `UnsignedLong * UnsignedLong` evaluated in `u128` so `u64::MAX * u64::MAX` promotes cleanly.
        (DfdlValue::UnsignedLong(a), DfdlValue::UnsignedLong(b)) => {
            let prod = u128::from(a).saturating_mul(u128::from(b));
            if let Ok(v) = u64::try_from(prod) {
                Ok(DfdlValue::UnsignedLong(v))
            } else {
                Ok(DfdlValue::Decimal(alloc::format!("{prod}")))
            }
        }
        // `UnsignedLong` with integer operands evaluated in `i128` before promotion.
        (DfdlValue::UnsignedLong(a), ref other) | (ref other, DfdlValue::UnsignedLong(a)) => {
            if let Some(b) = value_to_i128(other) {
                // Multiply in `i128` so `u64 * negative i64` or `u64 * 0` preserves exact range.
                let prod = i128::from(a).checked_mul(b).ok_or_else(|| {
                    DFDLError::arithmetic_overflow("UnsignedLong multiplication overflow")
                })?;
                // Promote outside 64-bit bounds to exact `Decimal` (`xs:integer`).
                i128_to_int_result(prod, "UnsignedLong multiplication overflow")
            } else {
                // Reject non-integer `other` operand.
                Err(DFDLError::type_error_static(
                    dfdl_types::TypeErrorKind::IncompatibleOperands,
                    "Type mismatch in multiplication",
                ))
            }
        }
        // IEEE 754 `Double` and `Float` combinations (`Double` dominates `Float` and `Long`).
        (DfdlValue::Double(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(a * b)),
        // `Float` mixed with `Double` widens the `f32` operand losslessly to `f64`.
        (DfdlValue::Float(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(f64::from(a) * b)),
        (DfdlValue::Double(a), DfdlValue::Float(b)) => Ok(DfdlValue::Double(a * f64::from(b))),
        // `Long` mixed with `Double` promotes the 64-bit integer to `f64`.
        (DfdlValue::Long(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(a as f64 * b)),
        (DfdlValue::Double(a), DfdlValue::Long(b)) => Ok(DfdlValue::Double(a * b as f64)),
        // `Float` * `Float` stays in single precision (`f32`).
        (DfdlValue::Float(a), DfdlValue::Float(b)) => Ok(DfdlValue::Float(a * b)),
        // `Long` mixed with `Float` promotes the integer operand to `f32`.
        (DfdlValue::Long(a), DfdlValue::Float(b)) => Ok(DfdlValue::Float(a as f32 * b)),
        (DfdlValue::Float(a), DfdlValue::Long(b)) => Ok(DfdlValue::Float(a * b as f32)),
        // Fallback for non-numeric or uncoerced operand combinations.
        _ => Err(DFDLError::type_error_static(
            dfdl_types::TypeErrorKind::IncompatibleOperands,
            "Type mismatch in multiplication",
        )),
    }
}


/// Test-only wrapper for `eval_div_with_kind` defaulting `err_kind` to `DFDLErrorKind::Parse`.
///
/// # Arguments
/// - `left`: Dividend operand.
/// - `right`: Divisor operand.
///
/// # Returns
/// Same `DFDLResult<DfdlValue>` as `eval_div_with_kind` with parse-phase error attribution.
#[cfg(test)]
pub(crate) fn eval_div(left: DfdlValue, right: DfdlValue) -> DFDLResult<DfdlValue> {
    eval_div_with_kind(left, right, DFDLErrorKind::Parse)
}


/// Evaluates XPath `div` (`left div right`) with phase-aware division-by-zero error reporting.
///
/// Per XPath 2.0:
/// - Dividing with at least one `Float` or `Double` operand follows IEEE 754 (`+-INF` / `NaN` on
///   division by zero, `Double` taking precedence over `Float`).
/// - Dividing `Decimal` or two integer operands produces a `DfdlValue::Decimal` via
///   `ExactDecimal` with up to 18 fractional digits rounded half-to-even.
///
/// # Arguments
/// - `left`: Dividend operand.
/// - `right`: Divisor operand.
/// - `err_kind`: Error phase (`Parse` or `Unparse`) for zero-divisor errors.
///
/// # Errors
/// - `DFDLErrorCode::IntegerDivByZero` (`err_kind`) when dividing an integer or `Decimal` by `0`.
/// - Arithmetic overflow if decimal operands or result exceed 38 significant digits.
/// - `DFDLErrorKind::TypeError` for non-numeric operands.
///
/// # Normative References
/// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
pub(crate) fn eval_div_with_kind(
    left: DfdlValue,
    right: DfdlValue,
    err_kind: DFDLErrorKind,
) -> DFDLResult<DfdlValue> {
    match (left, right) {
        // Floating point operations return IEEE 754 results (INF, -INF, NaN) on div by zero
        (DfdlValue::Double(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(a / b)),
        (DfdlValue::Float(a), DfdlValue::Float(b)) => Ok(DfdlValue::Float(a / b)),
        // `Double` mixed with `Float` promotes the `Float` operand to `f64`.
        (DfdlValue::Double(a), DfdlValue::Float(b)) => Ok(DfdlValue::Double(a / b as f64)),
        (DfdlValue::Float(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(a as f64 / b)),
        // `Double` mixed with `Long` promotes `i64` to `f64` regardless of operand position.
        (DfdlValue::Long(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(a as f64 / b)),
        (DfdlValue::Double(a), DfdlValue::Long(b)) => Ok(DfdlValue::Double(a / b as f64)),
        // `Double` mixed with `Int` (for direct calls bypassing `coerce_numeric`).
        (DfdlValue::Int(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(a as f64 / b)),
        (DfdlValue::Double(a), DfdlValue::Int(b)) => Ok(DfdlValue::Double(a / b as f64)),
        // `Double` mixed with `UnsignedLong` promotes `u64` to `f64`.
        (DfdlValue::UnsignedLong(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(a as f64 / b)),
        (DfdlValue::Double(a), DfdlValue::UnsignedLong(b)) => Ok(DfdlValue::Double(a / b as f64)),
        // `Float` mixed with `Long` promotes `i64` to `f32` regardless of operand position.
        (DfdlValue::Long(a), DfdlValue::Float(b)) => Ok(DfdlValue::Float(a as f32 / b)),
        (DfdlValue::Float(a), DfdlValue::Long(b)) => Ok(DfdlValue::Float(a / b as f32)),
        // `Float` mixed with `Int` (for direct calls bypassing `coerce_numeric`).
        (DfdlValue::Int(a), DfdlValue::Float(b)) => Ok(DfdlValue::Float(a as f32 / b)),
        (DfdlValue::Float(a), DfdlValue::Int(b)) => Ok(DfdlValue::Float(a / b as f32)),
        // `Float` mixed with `UnsignedLong` promotes `u64` to `f32`.
        (DfdlValue::UnsignedLong(a), DfdlValue::Float(b)) => Ok(DfdlValue::Float(a as f32 / b)),
        (DfdlValue::Float(a), DfdlValue::UnsignedLong(b)) => Ok(DfdlValue::Float(a / b as f32)),

        // Decimal operations (and mixed integer/decimal)
        (DfdlValue::Decimal(ref s), ref other) => {
            // Promote `Decimal div Double` to `f64` (division by zero yields IEEE `INF`/`NaN`).
            if let DfdlValue::Double(_) = other {
                // Unparseable decimal strings fall back to `0.0` before IEEE division.
                let a = s.trim().parse::<f64>().unwrap_or(0.0);
                let b = value_to_f64(other);
                Ok(DfdlValue::Double(a / b))
            // Promote `Decimal div Float` to `f32` (division by zero yields IEEE `INF`/`NaN`).
            } else if let DfdlValue::Float(_) = other {
                // Unparseable decimal strings fall back to `0.0` before IEEE division.
                let a = s.trim().parse::<f32>().unwrap_or(0.0);
                let b = value_to_f64(other) as f32;
                Ok(DfdlValue::Float(a / b))
            // Exact base-10 division for `Decimal div Decimal/Integer`.
            } else if let (Some(da), Some(db)) =
                (ExactDecimal::parse(s), value_to_exact_decimal(other))
            {
                // Report zero divisor prior to `checked_div` so `0` always surfaces `IntegerDivByZero`.
                if db.mantissa == 0 {
                    Err(proc_err(
                        err_kind,
                        "integer division by zero (/ by zero): divide by zero: NaN",
                    )
                    .with_code(dfdl_types::error::DFDLErrorCode::IntegerDivByZero))
                // Return canonical XSD `xs:decimal` string when quotient fits within 38 digits.
                } else if let Some(q) = da.checked_div(db) {
                    Ok(DfdlValue::Decimal(q.format_canonical()))
                // Quotient or intermediate scale exceeded 128-bit fixed-point bounds.
                } else {
                    Err(DFDLError::arithmetic_overflow(
                        "Decimal division overflow (exceeds 38 significant digits)",
                    ))
                }
            // Even if the dividend overflows 38 digits, dividing by zero must still raise div-by-zero.
            } else if value_to_exact_decimal(other).is_some_and(|d| d.mantissa == 0) {
                Err(proc_err(
                    err_kind,
                    "integer division by zero (/ by zero): divide by zero: NaN",
                )
                .with_code(dfdl_types::error::DFDLErrorCode::IntegerDivByZero))
            // Dividend or non-zero divisor exceeded 38-digit `ExactDecimal` capacity.
            } else {
                Err(DFDLError::arithmetic_overflow(
                    "Decimal division overflow (exceeds 38 significant digits)",
                ))
            }
        }
        // Right operand is `Decimal`: promote to IEEE float or perform exact `da / db`.
        (ref other, DfdlValue::Decimal(ref s)) => {
            // Promote `Double div Decimal` to `f64`.
            if let DfdlValue::Double(d) = other {
                let b = s.trim().parse::<f64>().unwrap_or(0.0);
                Ok(DfdlValue::Double(d / b))
            // Promote `Float div Decimal` to `f32`.
            } else if let DfdlValue::Float(f) = other {
                let b = s.trim().parse::<f32>().unwrap_or(0.0);
                Ok(DfdlValue::Float(f / b))
            // Exact base-10 division for `Integer div Decimal`.
            } else if let (Some(da), Some(db)) =
                (value_to_exact_decimal(other), ExactDecimal::parse(s))
            {
                // Report zero divisor prior to `checked_div` so `0` always surfaces `IntegerDivByZero`.
                if db.mantissa == 0 {
                    Err(proc_err(
                        err_kind,
                        "integer division by zero (/ by zero): divide by zero: NaN",
                    )
                    .with_code(dfdl_types::error::DFDLErrorCode::IntegerDivByZero))
                // Return canonical XSD `xs:decimal` string when quotient fits within 38 digits.
                } else if let Some(q) = da.checked_div(db) {
                    Ok(DfdlValue::Decimal(q.format_canonical()))
                // Quotient or intermediate scale exceeded 128-bit fixed-point bounds.
                } else {
                    Err(DFDLError::arithmetic_overflow(
                        "Decimal division overflow (exceeds 38 significant digits)",
                    ))
                }
            // Check zero divisor independently when dividend `other` exceeds `ExactDecimal` range.
            } else if ExactDecimal::parse(s).is_some_and(|d| d.mantissa == 0) {
                Err(proc_err(
                    err_kind,
                    "integer division by zero (/ by zero): divide by zero: NaN",
                )
                .with_code(dfdl_types::error::DFDLErrorCode::IntegerDivByZero))
            // Dividend or non-zero divisor exceeded 38-digit `ExactDecimal` capacity.
            } else {
                Err(DFDLError::arithmetic_overflow(
                    "Decimal division overflow (exceeds 38 significant digits)",
                ))
            }
        }

        // Integer division per XPath 2.0 §6.2.4: `xs:integer div xs:integer` yields `xs:decimal`.
        (ref a_val, ref b_val)
            if a_val.simple_type().is_numeric() && b_val.simple_type().is_numeric() =>
        {
            // Extract exact 128-bit integer representations for both operands.
            let Some(a) = value_to_i128(a_val) else {
                // Guards against unexpected numeric variants not representable as `i128`.
                return Err(DFDLError::type_error_static(
                    dfdl_types::TypeErrorKind::IncompatibleOperands,
                    "Type mismatch in division",
                ));
            };
            let Some(b) = value_to_i128(b_val) else {
                // Guards against unexpected numeric variants not representable as `i128`.
                return Err(DFDLError::type_error_static(
                    dfdl_types::TypeErrorKind::IncompatibleOperands,
                    "Type mismatch in division",
                ));
            };
            // Integer division by zero raises a processing error with `IntegerDivByZero`.
            if b == 0 {
                return Err(proc_err(
                    err_kind,
                    "integer division by zero (/ by zero): divide by zero: NaN",
                )
                .with_code(dfdl_types::error::DFDLErrorCode::IntegerDivByZero));
            }
            // Compute exact decimal quotient (`a / b`) with up to 18 fractional digits.
            if let Some(q) = ExactDecimal::from_i128(a).checked_div(ExactDecimal::from_i128(b)) {
                Ok(DfdlValue::Decimal(q.format_canonical()))
            } else {
                // Quotient or intermediate scaling exceeded 38-digit fixed-point capacity.
                Err(DFDLError::arithmetic_overflow(
                    "Decimal division overflow (exceeds 38 significant digits)",
                ))
            }
        }
        // Reject non-numeric operands.
        _ => Err(DFDLError::type_error_static(
            dfdl_types::TypeErrorKind::IncompatibleOperands,
            "Type mismatch in division",
        )),
    }
}


/// Test-only wrapper for `eval_idiv_with_kind` defaulting `err_kind` to `DFDLErrorKind::Parse`.
///
/// # Arguments
/// - `left`: Dividend operand.
/// - `right`: Divisor operand.
///
/// # Returns
/// Same `DFDLResult<DfdlValue>` as `eval_idiv_with_kind` with parse-phase error attribution.
#[cfg(test)]
pub(crate) fn eval_idiv(left: DfdlValue, right: DfdlValue) -> DFDLResult<DfdlValue> {
    eval_idiv_with_kind(left, right, DFDLErrorKind::Parse)
}


/// Evaluates XPath truncating integer division (`left idiv right`).
///
/// Returns an integer quotient truncated toward zero (`Int`, `Long`, or `UnsignedLong`).
/// Rejects `NaN`, infinite dividends, and zero divisors for all numeric types (including floats).
///
/// # Arguments
/// - `left`: Dividend operand.
/// - `right`: Divisor operand.
/// - `err_kind`: Error phase (`Parse` or `Unparse`) attached to runtime division-by-zero,
///   `NaN`, or infinity errors.
///
/// # Errors
/// - `DFDLErrorKind::TypeError`: non-numeric operands.
/// - `DFDLErrorCode::IntegerDivByZero` (`err_kind`): zero divisor (including `0.0` and `-0.0`).
/// - Processing error (`err_kind`): `NaN` operand or infinite dividend.
/// - Arithmetic overflow: quotient outside `i64::MIN..=i64::MAX` (floats/decimals) or
///   `i64::MIN..=u64::MAX` (integers), or `i64::MIN idiv -1`.
///
/// # Normative References
/// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
pub(crate) fn eval_idiv_with_kind(
    left: DfdlValue,
    right: DfdlValue,
    err_kind: DFDLErrorKind,
) -> DFDLResult<DfdlValue> {
    // Reject non-numeric operands immediately.
    if !left.simple_type().is_numeric() || !right.simple_type().is_numeric() {
        return Err(DFDLError::type_error_static(
            dfdl_types::TypeErrorKind::IncompatibleOperands,
            "Type mismatch in idiv",
        ));
    }

    let is_float = matches!(left, DfdlValue::Double(_) | DfdlValue::Float(_))
        || matches!(right, DfdlValue::Double(_) | DfdlValue::Float(_));

    // Floating-point `idiv` converts operands to `f64` and enforces XPath 2.0 FOAR0001/FOAR0002 rules.
    if is_float {
        // Widen `Float` or `Double` and any partner operand to `f64` for range checks.
        let a = value_to_f64(&left);
        let b = value_to_f64(&right);
        // `NaN` in either operand cannot yield an integer quotient.
        if a.is_nan() || b.is_nan() {
            return Err(proc_err(err_kind, "integer division (idiv) operand is NaN"));
        }
        // Infinite dividend has no finite integer quotient regardless of divisor.
        if a.is_infinite() {
            return Err(proc_err(
                err_kind,
                "integer division (idiv) operand is Infinity",
            ));
        }
        // Both `+0.0` and `-0.0` are zero divisors and raise `IntegerDivByZero`.
        if b == 0.0 || b == -0.0 {
            return Err(proc_err(err_kind, "integer division by zero (/ by zero)")
                .with_code(dfdl_types::error::DFDLErrorCode::IntegerDivByZero));
        }
        // Finite dividend divided by `+-INF` truncates to `0`.
        if b.is_infinite() {
            return Ok(DfdlValue::Long(0));
        }
        let q = a / b;
        // When `q` fits in signed 64-bit integer range, return `Long` directly.
        // Note: `i64::MAX as f64` rounds up to `2^63` (`9223372036854775808.0`), so `<` is exact.
        if q < (i64::MAX as f64) && q >= (i64::MIN as f64) {
            // Rust `as i64` truncates toward zero, matching XPath 2.0 `op:numeric-integer-divide`.
            return Ok(DfdlValue::Long(q as i64));
        }
        // For finite quotients beyond `i64` range, convert the exact IEEE-754 integer value
        // to `DfdlValue::Decimal` instead of capping artificially at `i64::MAX` (`AUD-M12`).
        if let Some(dec_str) = f64_trunc_to_decimal_int(q) {
            return Ok(DfdlValue::Decimal(dec_str));
        }
        return Err(DFDLError::arithmetic_overflow("Float idiv overflow"));
    }

    let is_decimal =
        matches!(left, DfdlValue::Decimal(_)) || matches!(right, DfdlValue::Decimal(_));
    // Decimal `idiv` aligns scales exactly via `ExactDecimal`, falling back to `f64` above 38 digits.
    if is_decimal {
        if let (Some(da), Some(db)) = (
            value_to_exact_decimal(&left),
            value_to_exact_decimal(&right),
        ) {
            // Check zero divisor before alignment/division.
            if db.mantissa == 0 {
                return Err(proc_err(err_kind, "integer division by zero (/ by zero)")
                    .with_code(dfdl_types::error::DFDLErrorCode::IntegerDivByZero));
            }
            // Truncating `a_aligned / b_aligned` equals `trunc(da / db)` since common scale cancels.
            if let Some((a_aligned, b_aligned, _)) = da.align(db) {
                // `checked_div` guards `i128::MIN / -1` overflow before downcasting to 64 bits.
                let q = a_aligned
                    .checked_div(b_aligned)
                    .ok_or_else(|| DFDLError::arithmetic_overflow("Decimal idiv overflow"))?;
                return i128_to_int_result(q, "Decimal idiv overflow");
            }
        }
        // Beyond 38-digit `i128` precision, preserve `IntegerDivByZero` for zero divisors and
        // fail explicitly with `ArithmeticOverflow` rather than silent lossy `f64` truncation (`AUD-F17`).
        let is_zero_rhs = match &right {
            DfdlValue::Decimal(s) => {
                let t = s.trim();
                let body = t
                    .strip_prefix('+')
                    .or_else(|| t.strip_prefix('-'))
                    .unwrap_or(t);
                !body.is_empty() && body.bytes().all(|b| b == b'0' || b == b'.')
            }
            _ => value_to_i128(&right) == Some(0),
        };
        if is_zero_rhs {
            return Err(proc_err(err_kind, "integer division by zero (/ by zero)")
                .with_code(dfdl_types::error::DFDLErrorCode::IntegerDivByZero));
        }
        return Err(DFDLError::arithmetic_overflow(
            "Decimal idiv exceeds 38-digit exact precision",
        ));
    }

    // Pure integer `idiv`: check zero divisor first and perform checked `i128` truncation.
    let b = value_to_i128(&right).unwrap_or(0);
    // Integer division by zero raises a processing error tagged with `IntegerDivByZero`.
    if b == 0 {
        return Err(proc_err(err_kind, "integer division by zero")
            .with_code(dfdl_types::error::DFDLErrorCode::IntegerDivByZero));
    }
    // Evaluate in `i128` so `i64::MIN / -1` does not panic in Rust integer division.
    let a = value_to_i128(&left).unwrap_or(0);
    let res = a
        .checked_div(b)
        .ok_or_else(|| DFDLError::arithmetic_overflow("Long idiv overflow"))?;
    // Preserve `Int` when both operands are `Int` and the quotient fits in `i32`.
    // Note: `i32::MIN idiv -1` yields `2^31`, which falls through and promotes to `Long`.
    if matches!(left, DfdlValue::Int(_)) && matches!(right, DfdlValue::Int(_)) {
        if let Ok(res_i32) = i32::try_from(res) {
            return Ok(DfdlValue::Int(res_i32));
        }
    }
    // Widen `Long(i64::MIN) idiv Long(-1)` (`2^63`) into `UnsignedLong` / exact integer (`AUD-H09`).
    // Map remaining mixed-sign or `UnsignedLong` quotients to `Long` or `UnsignedLong`.
    i128_to_int_result(res, "Integer idiv overflow")
}


/// Test-only wrapper for `eval_mod_with_kind` defaulting `err_kind` to `DFDLErrorKind::Parse`.
///
/// # Arguments
/// - `left`: Dividend operand.
/// - `right`: Divisor operand.
///
/// # Returns
/// Same `DFDLResult<DfdlValue>` as `eval_mod_with_kind` with parse-phase error attribution.
#[cfg(test)]
pub(crate) fn eval_mod(left: DfdlValue, right: DfdlValue) -> DFDLResult<DfdlValue> {
    eval_mod_with_kind(left, right, DFDLErrorKind::Parse)
}


/// Evaluates XPath remainder (`left mod right`) with phase-aware error attribution.
///
/// Sign of the remainder follows the dividend (`left`), matching XPath 2.0 `op:numeric-mod`.
/// Floating-point `mod` by zero yields `NaN`, whereas integer and `Decimal` `mod` by zero raise
/// `DFDLErrorCode::IntegerDivByZero`.
///
/// # Arguments
/// - `left`: Dividend operand.
/// - `right`: Divisor operand.
/// - `err_kind`: Error phase (`Parse` or `Unparse`) attached to integer/decimal zero-divisor errors.
///
/// # Errors
/// - `DFDLErrorKind::TypeError`: non-numeric operands.
/// - `DFDLErrorCode::IntegerDivByZero` (`err_kind`): zero divisor on integer or `Decimal` operands.
/// - Arithmetic overflow if `Decimal` operands exceed 38 significant digits or `Long` remainder
///   overflows 64-bit bounds.
///
/// # Normative References
/// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
pub(crate) fn eval_mod_with_kind(
    left: DfdlValue,
    right: DfdlValue,
    err_kind: DFDLErrorKind,
) -> DFDLResult<DfdlValue> {
    // Reject non-numeric operands immediately.
    if !left.simple_type().is_numeric() || !right.simple_type().is_numeric() {
        return Err(DFDLError::type_error_static(
            dfdl_types::TypeErrorKind::IncompatibleOperands,
            "Type mismatch in modulo",
        ));
    }

    // `Double` dominates `Float`, `Decimal`, and integers; `mod 0.0` returns `Double(NaN)`.
    if matches!(left, DfdlValue::Double(_)) || matches!(right, DfdlValue::Double(_)) {
        let a = value_to_f64(&left);
        let b = value_to_f64(&right);
        // IEEE 754 remainder by `+0.0` or `-0.0` is `NaN`.
        if b == 0.0 || b == -0.0 {
            return Ok(DfdlValue::Double(f64::NAN));
        }
        return Ok(DfdlValue::Double(a % b));
    }

    // `Float` dominates `Decimal` and integers; `mod 0.0` returns `Float(NaN)`.
    if matches!(left, DfdlValue::Float(_)) || matches!(right, DfdlValue::Float(_)) {
        let a = value_to_f32(&left);
        let b = value_to_f32(&right);
        // IEEE 754 single-precision remainder by zero is `NaN`.
        if b == 0.0 || b == -0.0 {
            return Ok(DfdlValue::Float(f32::NAN));
        }
        return Ok(DfdlValue::Float(a % b));
    }

    // `Decimal` modulo evaluates via `ExactDecimal::checked_rem` and errors on zero divisor.
    if matches!(left, DfdlValue::Decimal(_)) || matches!(right, DfdlValue::Decimal(_)) {
        if let (Some(da), Some(db)) = (
            value_to_exact_decimal(&left),
            value_to_exact_decimal(&right),
        ) {
            // Decimal modulo by zero raises `IntegerDivByZero` (unlike float `NaN`).
            if db.mantissa == 0 {
                return Err(proc_err(
                    err_kind,
                    "integer division by zero (/ by zero): modulo zero NaN",
                )
                .with_code(dfdl_types::error::DFDLErrorCode::IntegerDivByZero));
            }
            // Emit canonical XSD decimal remainder when aligned modulo fits in 38 digits.
            if let Some(rem) = da.checked_rem(db) {
                return Ok(DfdlValue::Decimal(rem.format_canonical()));
            }
        // Surface zero divisor even if `left` overflows 38-digit `ExactDecimal`.
        } else if value_to_exact_decimal(&right).is_some_and(|d| d.mantissa == 0) {
            return Err(proc_err(
                err_kind,
                "integer division by zero (/ by zero): modulo zero NaN",
            )
            .with_code(dfdl_types::error::DFDLErrorCode::IntegerDivByZero));
        }
        // Alignment or parsing exceeded 38-digit fixed-point capacity.
        return Err(DFDLError::arithmetic_overflow(
            "Decimal modulo overflow (exceeds 38 significant digits)",
        ));
    }

    // Pure integer modulo using `i128` (`i64::MIN % -1` safely yields `0`).
    let b = value_to_i128(&right).unwrap_or(0);
    // Modulo by integer `0` raises a processing error tagged with `IntegerDivByZero`.
    if b == 0 {
        return Err(
            proc_err(err_kind, "integer division by zero: modulo zero NaN")
                .with_code(dfdl_types::error::DFDLErrorCode::IntegerDivByZero),
        );
    }
    let a = value_to_i128(&left).unwrap_or(0);
    // `checked_rem` in `i128` avoids signed overflow panic across all 64-bit integer combinations.
    let rem = a.checked_rem(b).unwrap_or(0);
    // Preserve `Int` when both operands are `Int`.
    if matches!(left, DfdlValue::Int(_)) && matches!(right, DfdlValue::Int(_)) {
        return Ok(DfdlValue::Int(rem as i32));
    }
    // Map remaining integer remainder to `Long` or `UnsignedLong`.
    i128_to_int_result(rem, "Modulo overflow")
}
