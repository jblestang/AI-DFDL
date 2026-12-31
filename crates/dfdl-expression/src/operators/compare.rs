//! Comparison and equality expression operators (`<`, `<=`, `>`, `>=`, `=`, `!=`).

use dfdl_core::util::cmp_decimal_str_arbitrary;
use dfdl_infoset::value::{DfdlSimpleType, DfdlValue};
use dfdl_kernel::shared::iso_calendar::calendar_to_utc_instant;
use dfdl_types::error::{DFDLError, DFDLResult};

use super::exact_decimal::{value_to_decimal_str, value_to_exact_decimal};
use super::value_to_f32;
use crate::helpers::{value_to_f64, value_to_i128};


/// Evaluates ordering comparisons (`lt`, `le`, `gt`, `ge`) between two `DfdlValue` operands.
///
/// Supports `Boolean`, `String` (code-point order), `Date`/`Time`/`DateTime` (normalized to UTC
/// instants via `calendar_to_utc_instant`, falling back to lexical comparison), and cross-type
/// numeric ordering (`exact i128 -> ExactDecimal -> arbitrary-precision decimal strings -> f32/f64`).
/// IEEE `NaN` comparisons always return `Ok(DfdlValue::Boolean(false))`.
///
/// # Arguments
/// - `op_name`: Operator keyword (`"lt"`, `"le"`, `"gt"`, or `"ge"`) used in diagnostics.
/// - `left`: Left-hand operand.
/// - `right`: Right-hand operand.
/// - `pred`: Predicate mapping `core::cmp::Ordering` to the boolean result.
///
/// # Returns
/// `Ok(DfdlValue::Boolean(true/false))`; always `false` when either numeric operand is `NaN`.
///
/// # Errors
/// - `DFDLErrorKind::SchemaDefinition`: if either operand is `DfdlValue::HexBinary` (ordering is
///   undefined for `xs:hexBinary`).
/// - `DFDLErrorKind::TypeError`: if operands are incompatible (e.g., `Boolean` vs non-`Boolean`, or
///   `String` vs numeric).
///
/// # Normative References
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Calendar Simple Types)
/// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
pub(crate) fn eval_cmp<F: Fn(core::cmp::Ordering) -> bool>(
    op_name: &str,
    left: DfdlValue,
    right: DfdlValue,
    pred: F,
) -> DFDLResult<DfdlValue> {
    // `xs:hexBinary` only supports equality (`eq`/`ne`), not relative ordering.
    if matches!(left, DfdlValue::HexBinary(_)) || matches!(right, DfdlValue::HexBinary(_)) {
        // Report the attempted relational operator keyword in the schema definition error.
        let msg = alloc::format!(
            "Schema Definition Error: Unsupported operation '{}' on type hexBinary",
            op_name
        );
        return Err(DFDLError::sde(dfdl_types::SdeKind::ExpressionSyntax, &msg));
    }
    match (&left, &right) {
        // Booleans compare `false < true` and cannot be mixed with non-boolean types.
        (DfdlValue::Boolean(a), DfdlValue::Boolean(b)) => Ok(DfdlValue::Boolean(pred(a.cmp(b)))),
        // Reject ordering between `xs:boolean` and any non-boolean simple type.
        (DfdlValue::Boolean(_), _) | (_, DfdlValue::Boolean(_)) => {
            Err(DFDLError::type_error_static(
                dfdl_types::TypeErrorKind::IncompatibleOperands,
                "Cannot compare boolean with non-boolean value",
            ))
        }
        // Strings compare by Unicode scalar code point (`str::cmp`).
        (DfdlValue::String(a), DfdlValue::String(b)) => Ok(DfdlValue::Boolean(pred(a.cmp(b)))),
        // Calendar types normalize timezones to UTC instants before ordering, with lexical fallback.
        (DfdlValue::Date(a), DfdlValue::Date(b)) => {
            // Format calendar values into stack buffers to avoid heap allocation during comparison.
            let mut ba = dfdl_infoset::IsoStackBuf::new();
            let mut bb = dfdl_infoset::IsoStackBuf::new();
            let sa = a.as_str_in(&mut ba);
            let sb = b.as_str_in(&mut bb);
            // Convert both `xs:date` values to UTC epoch instants when timezone-aware parsing succeeds.
            let ord = match (
                calendar_to_utc_instant(sa, DfdlSimpleType::Date),
                calendar_to_utc_instant(sb, DfdlSimpleType::Date),
            ) {
                (Some(ia), Some(ib)) => ia.cmp(&ib),
                // Fall back to ISO lexical comparison if either value lacks parseable calendar fields.
                _ => sa.cmp(sb),
            };
            Ok(DfdlValue::Boolean(pred(ord)))
        }
        (DfdlValue::Time(a), DfdlValue::Time(b)) => {
            // Stack-allocate ISO lexical text for both `xs:time` operands.
            let mut ba = dfdl_infoset::IsoStackBuf::new();
            let mut bb = dfdl_infoset::IsoStackBuf::new();
            let sa = a.as_str_in(&mut ba);
            let sb = b.as_str_in(&mut bb);
            // Normalize `xs:time` values to UTC instants on a common reference day.
            let ord = match (
                calendar_to_utc_instant(sa, DfdlSimpleType::Time),
                calendar_to_utc_instant(sb, DfdlSimpleType::Time),
            ) {
                (Some(ia), Some(ib)) => ia.cmp(&ib),
                // Fall back to ISO lexical comparison if either value lacks parseable time fields.
                _ => sa.cmp(sb),
            };
            Ok(DfdlValue::Boolean(pred(ord)))
        }
        (DfdlValue::DateTime(a), DfdlValue::DateTime(b)) => {
            // Stack-allocate ISO lexical text for both `xs:dateTime` operands.
            let mut ba = dfdl_infoset::IsoStackBuf::new();
            let mut bb = dfdl_infoset::IsoStackBuf::new();
            let sa = a.as_str_in(&mut ba);
            let sb = b.as_str_in(&mut bb);
            // Normalize `xs:dateTime` values to UTC instants, falling back to ISO lexical order.
            let ord = match (
                calendar_to_utc_instant(sa, DfdlSimpleType::DateTime),
                calendar_to_utc_instant(sb, DfdlSimpleType::DateTime),
            ) {
                (Some(ia), Some(ib)) => ia.cmp(&ib),
                // Fall back to ISO lexical comparison if either value lacks parseable dateTime fields.
                _ => sa.cmp(sb),
            };
            Ok(DfdlValue::Boolean(pred(ord)))
        }
        // `Float` vs `Float` fast path (`NaN` produces `None` -> `false`).
        (DfdlValue::Float(a), DfdlValue::Float(b)) => match a.partial_cmp(b) {
            Some(ord) => Ok(DfdlValue::Boolean(pred(ord))),
            // Any ordering comparison involving `NaN` evaluates to `false` per IEEE 754 / XPath 2.0.
            None => Ok(DfdlValue::Boolean(false)),
        },
        // Cross-type numeric ordering.
        _ if left.simple_type().is_numeric() && right.simple_type().is_numeric() => {
            // Exact `i128` path for integer and integral-decimal pairs.
            if let (Some(a), Some(b)) = (value_to_i128(&left), value_to_i128(&right)) {
                return Ok(DfdlValue::Boolean(pred(a.cmp(&b))));
            }
            // Exact base-10 comparison when neither operand is `Float` or `Double`.
            if !matches!(left, DfdlValue::Float(_) | DfdlValue::Double(_))
                && !matches!(right, DfdlValue::Float(_) | DfdlValue::Double(_))
            {
                // First try fast 38-digit fixed-point comparison via `ExactDecimal`.
                if let (Some(da), Some(db)) = (
                    value_to_exact_decimal(&left),
                    value_to_exact_decimal(&right),
                ) {
                    if let Some(ord) = da.cmp_exact(db) {
                        return Ok(DfdlValue::Boolean(pred(ord)));
                    }
                }
                // Arbitrary-precision lexical decimal fallback when values exceed 38 digits.
                let (mut lbuf, mut rbuf) =
                    (alloc::string::String::new(), alloc::string::String::new());
                if let (Some(ls), Some(rs)) = (
                    value_to_decimal_str(&left, &mut lbuf),
                    value_to_decimal_str(&right, &mut rbuf),
                ) {
                    // Compare normalized digit strings without binary floating-point precision loss.
                    if let Some(ord) = cmp_decimal_str_arbitrary(ls, rs) {
                        return Ok(DfdlValue::Boolean(pred(ord)));
                    }
                }
            }
            // Floating-point comparison: use `f32` only when `Float` is present without `Double`.
            let has_float =
                matches!(left, DfdlValue::Float(_)) || matches!(right, DfdlValue::Float(_));
            let has_double =
                matches!(left, DfdlValue::Double(_)) || matches!(right, DfdlValue::Double(_));
            // Cast to `f32` if `Float` is paired with integer/`Decimal`; otherwise compare in `f64`.
            let ord_opt = if has_float && !has_double {
                // Promote integer/`Decimal` partner directly to `f32` to avoid `f64 -> f32` double-rounding.
                let a = value_to_f32(&left);
                let b = value_to_f32(&right);
                a.partial_cmp(&b)
            } else {
                // Promote both operands to `f64` when `Double` is present (or fallback).
                let a = value_to_f64(&left);
                let b = value_to_f64(&right);
                a.partial_cmp(&b)
            };
            // Return `false` whenever IEEE `partial_cmp` is `None` (`NaN` involved).
            match ord_opt {
                Some(ord) => Ok(DfdlValue::Boolean(pred(ord))),
                None => Ok(DfdlValue::Boolean(false)),
            }
        }
        // Reject incompatible types such as `String` vs `Long` or `Date` vs `DateTime`.
        _ => Err(DFDLError::type_error_static(
            dfdl_types::TypeErrorKind::IncompatibleOperands,
            "Cannot compare incompatible types",
        )),
    }
}


/// Evaluates value equality (`eq`) between two DFDL values according to XPath 2.0 §10.4.
///
/// Supports cross-type numeric comparison across `Decimal`, integer types, and floating-point types.
/// Also handles `HexBinary` byte-slice equality, `Boolean`, `String`, and UTC-normalized
/// `Date`/`Time`/`DateTime` comparisons.
///
/// # Arguments
/// - `left`: Reference to the left-hand `DfdlValue`.
/// - `right`: Reference to the right-hand `DfdlValue`.
///
/// # Returns
/// `Ok(true)` if the two values are equal under XPath 2.0 value-equality semantics (`NaN eq NaN`
/// is `false`, `+0.0 eq -0.0` is `true`).
///
/// # Errors
/// - `DFDLErrorKind::SchemaDefinition`: comparing `HexBinary` with a non-`HexBinary` operand.
/// - `DFDLErrorKind::TypeError`: comparing incompatible types (e.g., `Boolean` vs non-`Boolean`,
///   or `String` vs numeric).
///
/// # Normative References
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059)
/// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
pub(crate) fn eval_eq(left: &DfdlValue, right: &DfdlValue) -> DFDLResult<bool> {
    // `xs:hexBinary` may only be compared with another `xs:hexBinary`.
    if matches!(left, DfdlValue::HexBinary(_)) || matches!(right, DfdlValue::HexBinary(_)) {
        // Compare underlying byte vectors when both operands are `HexBinary`.
        if let (DfdlValue::HexBinary(a), DfdlValue::HexBinary(b)) = (left, right) {
            return Ok(a == b);
        }
        // Mixing `xs:hexBinary` with any other type is a static Schema Definition Error.
        return Err(DFDLError::sde_static(
            dfdl_types::SdeKind::ExpressionSyntax,
            "Schema Definition Error: Cannot compare hexBinary with non-hexBinary value",
        ));
    }

    match (left, right) {
        // Booleans compare strictly with booleans.
        (DfdlValue::Boolean(a), DfdlValue::Boolean(b)) => Ok(a == b),
        // Reject equality checks mixing `xs:boolean` with integers, strings, or other types.
        (DfdlValue::Boolean(_), _) | (_, DfdlValue::Boolean(_)) => {
            Err(DFDLError::type_error_static(
                dfdl_types::TypeErrorKind::IncompatibleOperands,
                "Cannot compare boolean with non-boolean value",
            ))
        }
        // Strings compare by exact UTF-8 / code-point sequence equality.
        (DfdlValue::String(a), DfdlValue::String(b)) => Ok(a == b),
        // Calendar equality compares UTC instants so equivalent timezone offsets match.
        (DfdlValue::Date(a), DfdlValue::Date(b)) => {
            let mut ba = dfdl_infoset::IsoStackBuf::new();
            let mut bb = dfdl_infoset::IsoStackBuf::new();
            let sa = a.as_str_in(&mut ba);
            let sb = b.as_str_in(&mut bb);
            Ok(
                match (
                    calendar_to_utc_instant(sa, DfdlSimpleType::Date),
                    calendar_to_utc_instant(sb, DfdlSimpleType::Date),
                ) {
                    // Compare normalized UTC epoch instants when both dates parse cleanly.
                    (Some(ia), Some(ib)) => ia == ib,
                    // Fall back to exact lexical string equality for unparsed edge forms.
                    _ => sa == sb,
                },
            )
        }
        (DfdlValue::Time(a), DfdlValue::Time(b)) => {
            // Stack-allocate ISO lexical text for both `xs:time` operands.
            let mut ba = dfdl_infoset::IsoStackBuf::new();
            let mut bb = dfdl_infoset::IsoStackBuf::new();
            let sa = a.as_str_in(&mut ba);
            let sb = b.as_str_in(&mut bb);
            Ok(
                match (
                    calendar_to_utc_instant(sa, DfdlSimpleType::Time),
                    calendar_to_utc_instant(sb, DfdlSimpleType::Time),
                ) {
                    // Compare normalized UTC time instants across timezone offsets.
                    (Some(ia), Some(ib)) => ia == ib,
                    // Fall back to exact lexical string equality for unparsed edge forms.
                    _ => sa == sb,
                },
            )
        }
        (DfdlValue::DateTime(a), DfdlValue::DateTime(b)) => {
            // Stack-allocate ISO lexical text for both `xs:dateTime` operands.
            let mut ba = dfdl_infoset::IsoStackBuf::new();
            let mut bb = dfdl_infoset::IsoStackBuf::new();
            let sa = a.as_str_in(&mut ba);
            let sb = b.as_str_in(&mut bb);
            Ok(
                match (
                    calendar_to_utc_instant(sa, DfdlSimpleType::DateTime),
                    calendar_to_utc_instant(sb, DfdlSimpleType::DateTime),
                ) {
                    // Compare normalized UTC dateTime instants across timezone offsets.
                    (Some(ia), Some(ib)) => ia == ib,
                    // Fall back to exact lexical string equality for unparsed edge forms.
                    _ => sa == sb,
                },
            )
        }
        // Cross-type numeric equality.
        _ if left.simple_type().is_numeric() && right.simple_type().is_numeric() => {
            // Fast exact `i128` path for integer and integral-decimal pairs.
            if let (Some(a), Some(b)) = (value_to_i128(left), value_to_i128(right)) {
                return Ok(a == b);
            }
            // Exact base-10 comparison when neither operand is `Float` or `Double`.
            if !matches!(left, DfdlValue::Float(_) | DfdlValue::Double(_))
                && !matches!(right, DfdlValue::Float(_) | DfdlValue::Double(_))
            {
                // First try fast 38-digit fixed-point comparison via `ExactDecimal`.
                if let (Some(da), Some(db)) =
                    (value_to_exact_decimal(left), value_to_exact_decimal(right))
                {
                    if let Some(ord) = da.cmp_exact(db) {
                        return Ok(ord == core::cmp::Ordering::Equal);
                    }
                }
                // Arbitrary-precision lexical decimal fallback above 38 significant digits.
                let (mut lbuf, mut rbuf) =
                    (alloc::string::String::new(), alloc::string::String::new());
                if let (Some(ls), Some(rs)) = (
                    value_to_decimal_str(left, &mut lbuf),
                    value_to_decimal_str(right, &mut rbuf),
                ) {
                    // Compare normalized lexical representations without `f64` precision loss.
                    if let Some(ord) = cmp_decimal_str_arbitrary(ls, rs) {
                        return Ok(ord == core::cmp::Ordering::Equal);
                    }
                }
            }
            // Floating-point equality (`f32` if `Float` without `Double`, otherwise `f64`), rejecting `NaN`.
            let has_float =
                matches!(left, DfdlValue::Float(_)) || matches!(right, DfdlValue::Float(_));
            let has_double =
                matches!(left, DfdlValue::Double(_)) || matches!(right, DfdlValue::Double(_));
            if has_float && !has_double {
                // Promote integer/`Decimal` partner directly to `f32` to avoid `f64 -> f32` double-rounding.
                let a = value_to_f32(left);
                let b = value_to_f32(right);
                // Per IEEE 754 / XPath 2.0, `NaN eq x` is always `false`.
                if a.is_nan() || b.is_nan() {
                    Ok(false)
                } else {
                    Ok(a == b)
                }
            } else {
                // Promote both operands to `f64` when `Double` is present (or fallback).
                let a = value_to_f64(left);
                let b = value_to_f64(right);
                // Per IEEE 754 / XPath 2.0, `NaN eq x` is always `false` while `+0.0 == -0.0`.
                if a.is_nan() || b.is_nan() {
                    Ok(false)
                } else {
                    Ok(a == b)
                }
            }
        }
        // Reject incompatible types (e.g., `String` vs `Long` or `Date` vs `Time`).
        _ => Err(DFDLError::type_error_static(
            dfdl_types::TypeErrorKind::IncompatibleOperands,
            "Cannot compare incompatible types",
        )),
    }
}
