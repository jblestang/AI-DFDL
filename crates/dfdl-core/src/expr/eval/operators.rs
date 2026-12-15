//! Evaluation of unary, binary, and relational operators.
//!
//! Normative reference: [DFDL 1.0 §18.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570216), [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222), [XPath 2.0](https://www.w3.org/TR/xpath20/), [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/).

extern crate alloc;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::expr::ast::{BinaryOp, UnaryOp};
use crate::infoset::value::{DfdlSimpleType, DfdlValue};
use crate::kernel::shared::iso_calendar::calendar_to_utc_instant;
use crate::util::cmp_decimal_str_arbitrary;
use super::helpers::{value_to_f64, value_to_i128};

pub(crate) fn eval_unary(op: UnaryOp, val: DfdlValue) -> DFDLResult<DfdlValue> {
    match op {
        UnaryOp::Plus => match val {
            DfdlValue::Int(_)
            | DfdlValue::Long(_)
            | DfdlValue::Short(_)
            | DfdlValue::Byte(_)
            | DfdlValue::UnsignedLong(_)
            | DfdlValue::UnsignedInt(_)
            | DfdlValue::UnsignedShort(_)
            | DfdlValue::UnsignedByte(_)
            | DfdlValue::Float(_)
            | DfdlValue::Double(_)
            | DfdlValue::Decimal(_) => Ok(val),
            _ => Err(DFDLError::new_static(
                DFDLErrorKind::TypeError,
                "Invalid numeric type for unary plus",
            )),
        },
        UnaryOp::Negate => match val {
            DfdlValue::Int(n) => Ok(n
                .checked_neg()
                .map(DfdlValue::Int)
                .unwrap_or_else(|| DfdlValue::Long(i64::from(n).wrapping_neg()))),
            DfdlValue::Long(n) => Ok(n
                .checked_neg()
                .map(DfdlValue::Long)
                .unwrap_or_else(|| DfdlValue::Decimal(alloc::string::String::from("9223372036854775808")))),
            DfdlValue::Short(n) => Ok(n
                .checked_neg()
                .map(DfdlValue::Short)
                .unwrap_or_else(|| DfdlValue::Int(i32::from(n).wrapping_neg()))),
            DfdlValue::Byte(n) => Ok(n
                .checked_neg()
                .map(DfdlValue::Byte)
                .unwrap_or_else(|| DfdlValue::Short(i16::from(n).wrapping_neg()))),
            DfdlValue::UnsignedLong(n) => {
                if n == 9_223_372_036_854_775_808 {
                    Ok(DfdlValue::Long(i64::MIN))
                } else if n <= i64::MAX as u64 {
                    Ok(DfdlValue::Long((n as i64).wrapping_neg()))
                } else {
                    Ok(DfdlValue::Decimal(alloc::format!("-{}", n)))
                }
            }
            DfdlValue::UnsignedInt(n) => Ok(DfdlValue::Long(i64::from(n).wrapping_neg())),
            DfdlValue::UnsignedShort(n) => Ok(DfdlValue::Int(i32::from(n).wrapping_neg())),
            DfdlValue::UnsignedByte(n) => Ok(DfdlValue::Int(i32::from(n).wrapping_neg())),
            DfdlValue::Decimal(s) => {
                if let Some(stripped) = s.strip_prefix('-') {
                    Ok(DfdlValue::Decimal(alloc::string::ToString::to_string(
                        stripped,
                    )))
                } else {
                    let clean = s.strip_prefix('+').unwrap_or(s.as_str());
                    Ok(DfdlValue::Decimal(alloc::format!("-{}", clean)))
                }
            }
            DfdlValue::Float(f) => Ok(DfdlValue::Float(-f)),
            DfdlValue::Double(f) => Ok(DfdlValue::Double(-f)),
            _ => Err(DFDLError::new_static(
                DFDLErrorKind::TypeError,
                "Invalid numeric type for negation",
            )),
        },
        UnaryOp::Not => match val {
            DfdlValue::Boolean(b) => Ok(DfdlValue::Boolean(!b)),
            _ => Err(DFDLError::new_static(
                DFDLErrorKind::TypeError,
                "Expected boolean for 'not' operator",
            )),
        },
    }
}

/// Fixed-point exact base-10 decimal (`mantissa * 10^-scale`) supporting up to 38 digits
/// for XPath 2.0 `xs:decimal` arithmetic and `integer div integer` without binary `f64` loss.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ExactDecimal {
    mantissa: i128,
    scale: u32,
}

impl ExactDecimal {
    const MAX_DIV_FRAC_DIGITS: usize = 18;

    #[inline]
    const fn from_i128(v: i128) -> Self {
        Self {
            mantissa: v,
            scale: 0,
        }
    }

    fn normalize(mut mantissa: i128, mut scale: u32) -> Self {
        if mantissa == 0 {
            return Self {
                mantissa: 0,
                scale: 0,
            };
        }
        while scale > 0 {
            if mantissa.checked_rem(10) != Some(0) {
                break;
            }
            let Some(q) = mantissa.checked_div(10) else {
                break;
            };
            mantissa = q;
            scale = scale.saturating_sub(1);
        }
        Self { mantissa, scale }
    }

    fn parse(s: &str) -> Option<Self> {
        let trimmed = s.trim();
        let (neg, unsigned) = if let Some(rest) = trimmed.strip_prefix('-') {
            (true, rest)
        } else if let Some(rest) = trimmed.strip_prefix('+') {
            (false, rest)
        } else {
            (false, trimmed)
        };
        if unsigned.is_empty() {
            return None;
        }
        let (int_part, frac_part) = match unsigned.split_once('.') {
            Some((i, f)) => (i, f),
            None => (unsigned, ""),
        };
        if int_part.is_empty() && frac_part.is_empty() {
            return None;
        }
        if !int_part.bytes().all(|b| b.is_ascii_digit())
            || !frac_part.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let trimmed_frac = frac_part.trim_end_matches('0');
        let scale = u32::try_from(trimmed_frac.len()).ok()?;
        let mut mag: i128 = 0;
        for b in int_part.bytes().chain(trimmed_frac.bytes()) {
            let d = i128::from(b.saturating_sub(b'0'));
            mag = mag.checked_mul(10)?.checked_add(d)?;
        }
        let signed = if neg { mag.checked_neg()? } else { mag };
        Some(Self::normalize(signed, scale))
    }

    fn align(self, other: Self) -> Option<(i128, i128, u32)> {
        if self.scale == other.scale {
            return Some((self.mantissa, other.mantissa, self.scale));
        }
        if self.scale < other.scale {
            let diff = other.scale.saturating_sub(self.scale);
            let factor = 10i128.checked_pow(diff)?;
            let a = self.mantissa.checked_mul(factor)?;
            Some((a, other.mantissa, other.scale))
        } else {
            let diff = self.scale.saturating_sub(other.scale);
            let factor = 10i128.checked_pow(diff)?;
            let b = other.mantissa.checked_mul(factor)?;
            Some((self.mantissa, b, self.scale))
        }
    }

    fn checked_add(self, rhs: Self) -> Option<Self> {
        let (a, b, scale) = self.align(rhs)?;
        Some(Self::normalize(a.checked_add(b)?, scale))
    }

    fn checked_sub(self, rhs: Self) -> Option<Self> {
        let (a, b, scale) = self.align(rhs)?;
        Some(Self::normalize(a.checked_sub(b)?, scale))
    }

    fn checked_mul(self, rhs: Self) -> Option<Self> {
        let scale = self.scale.checked_add(rhs.scale)?;
        let prod = self.mantissa.checked_mul(rhs.mantissa)?;
        Some(Self::normalize(prod, scale))
    }

    fn checked_div(self, rhs: Self) -> Option<Self> {
        if rhs.mantissa == 0 {
            return None;
        }
        let (a, b, _) = self.align(rhs)?;
        let neg = (a < 0) ^ (b < 0);
        let a_abs = a.unsigned_abs();
        let b_abs = b.unsigned_abs();
        let int_part = a_abs.checked_div(b_abs)?;
        let mut rem = a_abs.checked_rem(b_abs)?;
        if rem == 0 {
            let mag = i128::try_from(int_part).ok()?;
            let signed = if neg { mag.checked_neg()? } else { mag };
            return Some(Self::normalize(signed, 0));
        }
        /// Computes `((rem * 10) / divisor, (rem * 10) % divisor)` for `0 <= rem < divisor`
        /// without overflowing `u128` on 38-digit operands.
        #[inline]
        fn mul10_divmod_u128(rem: u128, divisor: u128) -> (u128, u128) {
            #[inline]
            fn mul2_mod(q: u128, r: u128, d: u128) -> (u128, u128) {
                let gap = d.saturating_sub(r);
                if r >= gap {
                    (q.saturating_mul(2).saturating_add(1), r.saturating_sub(gap))
                } else {
                    (q.saturating_mul(2), r.saturating_mul(2))
                }
            }
            let (q2, r2) = mul2_mod(0, rem, divisor);
            let (q4, r4) = mul2_mod(q2, r2, divisor);
            let (q8, r8) = mul2_mod(q4, r4, divisor);
            let gap = divisor.saturating_sub(r2);
            if r8 >= gap {
                (q2.saturating_add(q8).saturating_add(1), r8.saturating_sub(gap))
            } else {
                (q2.saturating_add(q8), r8.saturating_add(r2))
            }
        }
        let mut frac_acc: u128 = 0;
        let mut frac_digits: u32 = 0;
        for _ in 0..Self::MAX_DIV_FRAC_DIGITS {
            if rem == 0 {
                break;
            }
            let (digit, next_rem) = mul10_divmod_u128(rem, b_abs);
            rem = next_rem;
            frac_acc = frac_acc.checked_mul(10)?.checked_add(digit)?;
            frac_digits = frac_digits.saturating_add(1);
        }
        if rem != 0 {
            // Round half-to-even at the 18th fractional digit without overflowing `rem * 2`.
            let is_odd = frac_acc.checked_rem(2) == Some(1);
            let round_up = match rem.cmp(&(b_abs.saturating_sub(rem))) {
                core::cmp::Ordering::Greater => true,
                core::cmp::Ordering::Equal => is_odd,
                core::cmp::Ordering::Less => false,
            };
            if round_up {
                frac_acc = frac_acc.checked_add(1)?;
            }
        }
        let scale_factor = 10u128.checked_pow(frac_digits)?;
        let combined = int_part
            .checked_mul(scale_factor)?
            .checked_add(frac_acc)?;
        let mag = i128::try_from(combined).ok()?;
        let signed = if neg { mag.checked_neg()? } else { mag };
        Some(Self::normalize(signed, frac_digits))
    }

    fn checked_rem(self, rhs: Self) -> Option<Self> {
        if rhs.mantissa == 0 {
            return None;
        }
        let (a, b, scale) = self.align(rhs)?;
        Some(Self::normalize(a.checked_rem(b)?, scale))
    }

    fn cmp_exact(self, rhs: Self) -> Option<core::cmp::Ordering> {
        let (a, b, _) = self.align(rhs)?;
        Some(a.cmp(&b))
    }

    fn format_canonical(self) -> alloc::string::String {
        if self.mantissa == 0 {
            return alloc::string::String::from("0");
        }
        if self.scale == 0 {
            return alloc::format!("{}", self.mantissa);
        }
        let sign = if self.mantissa < 0 { "-" } else { "" };
        let digits = alloc::format!("{}", self.mantissa.unsigned_abs());
        let scale = self.scale as usize;
        if digits.len() <= scale {
            let frac_trimmed = digits.trim_end_matches('0');
            if frac_trimmed.is_empty() {
                return alloc::string::String::from("0");
            }
            let zeros = "0".repeat(scale.saturating_sub(digits.len()));
            return alloc::format!("{}0.{}{}", sign, zeros, frac_trimmed);
        }
        let split = digits.len().saturating_sub(scale);
        let whole = digits.get(..split).unwrap_or("0");
        let frac = digits.get(split..).unwrap_or("").trim_end_matches('0');
        if frac.is_empty() {
            alloc::format!("{}{}", sign, whole)
        } else {
            alloc::format!("{}{}.{}", sign, whole, frac)
        }
    }
}

fn value_to_decimal_str<'a>(val: &'a DfdlValue, buf: &'a mut alloc::string::String) -> Option<&'a str> {
    match val {
        DfdlValue::Decimal(s) => Some(s.as_str()),
        _ => value_to_i128(val).map(|v| {
            use core::fmt::Write;
            let _ = write!(buf, "{}", v);
            buf.as_str()
        }),
    }
}

fn value_to_exact_decimal(val: &DfdlValue) -> Option<ExactDecimal> {
    match val {
        DfdlValue::Decimal(s) => ExactDecimal::parse(s),
        _ => value_to_i128(val).map(ExactDecimal::from_i128),
    }
}

fn i128_to_int_result(val: i128, op_label: &'static str) -> DFDLResult<DfdlValue> {
    if let Ok(v) = i64::try_from(val) {
        Ok(DfdlValue::Long(v))
    } else if let Ok(v) = u64::try_from(val) {
        Ok(DfdlValue::UnsignedLong(v))
    } else {
        Err(DFDLError::arithmetic_overflow(op_label))
    }
}

/// Widens fixed-width signed/unsigned integers (except `UnsignedLong`) to `Long`
/// while preserving `Float`, `Double`, `Decimal`, and non-numeric types per XPath 2.0.
pub(crate) fn coerce_numeric(val: DfdlValue) -> DfdlValue {
    match val {
        DfdlValue::Int(n) => DfdlValue::Long(n as i64),
        DfdlValue::Short(n) => DfdlValue::Long(n as i64),
        DfdlValue::Byte(n) => DfdlValue::Long(n as i64),
        DfdlValue::UnsignedInt(n) => DfdlValue::Long(n as i64),
        DfdlValue::UnsignedShort(n) => DfdlValue::Long(n as i64),
        DfdlValue::UnsignedByte(n) => DfdlValue::Long(n as i64),
        DfdlValue::UnsignedLong(n) => DfdlValue::UnsignedLong(n),
        DfdlValue::Float(f) => DfdlValue::Float(f),
        _ => val,
    }
}

#[inline]
fn proc_err(kind: DFDLErrorKind, detail: &str) -> DFDLError {
    let prefix = if kind == DFDLErrorKind::Unparse {
        "Unparse Error"
    } else {
        "Parse Error"
    };
    let msg = alloc::format!("{}: {}", prefix, detail);
    DFDLError::new(kind, &msg)
}

#[cfg(test)]
pub(crate) fn eval_binary(op: BinaryOp, left: DfdlValue, right: DfdlValue) -> DFDLResult<DfdlValue> {
    eval_binary_with_kind(op, left, right, DFDLErrorKind::Parse)
}

pub(crate) fn eval_binary_with_kind(
    op: BinaryOp,
    left: DfdlValue,
    right: DfdlValue,
    err_kind: DFDLErrorKind,
) -> DFDLResult<DfdlValue> {
    let is_arith = matches!(
        op,
        BinaryOp::Add
            | BinaryOp::Sub
            | BinaryOp::Mul
            | BinaryOp::Div
            | BinaryOp::IDiv
            | BinaryOp::Mod
    );
    if is_arith {
        let op_sym = match op {
            BinaryOp::Add => "+",
            BinaryOp::Sub => "-",
            BinaryOp::Mul => "*",
            BinaryOp::Div => "div",
            BinaryOp::IDiv => "idiv",
            BinaryOp::Mod => "mod",
            _ => "",
        };
        if !left.simple_type().is_numeric() || !right.simple_type().is_numeric() {
            let bad = if !left.simple_type().is_numeric() {
                left.simple_type().display_name()
            } else {
                right.simple_type().display_name()
            };
            let msg = alloc::format!(
                "Schema Definition Error: operator '{}' requires numeric operands, but received {}",
                op_sym,
                bad
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    }
    let (left, right) = if matches!((&left, &right), (DfdlValue::String(_), DfdlValue::String(_))) {
        (left, right)
    } else {
        (coerce_numeric(left), coerce_numeric(right))
    };
    match op {
        BinaryOp::Add => eval_add(left, right),
        BinaryOp::Sub => eval_sub(left, right),
        BinaryOp::Mul => eval_mul(left, right),
        BinaryOp::Div => eval_div_with_kind(left, right, err_kind),
        BinaryOp::IDiv => eval_idiv_with_kind(left, right, err_kind),
        BinaryOp::Mod => eval_mod_with_kind(left, right, err_kind),
        BinaryOp::Eq => eval_eq(&left, &right).map(DfdlValue::Boolean),
        BinaryOp::Ne => eval_eq(&left, &right).map(|b| DfdlValue::Boolean(!b)),
        BinaryOp::Lt => eval_cmp("lt", left, right, |ord| ord.is_lt()),
        BinaryOp::Le => eval_cmp("le", left, right, |ord| ord.is_le()),
        BinaryOp::Gt => eval_cmp("gt", left, right, |ord| ord.is_gt()),
        BinaryOp::Ge => eval_cmp("ge", left, right, |ord| ord.is_ge()),
        BinaryOp::And => match (left, right) {
            (DfdlValue::Boolean(a), DfdlValue::Boolean(b)) => Ok(DfdlValue::Boolean(a && b)),
            _ => Err(DFDLError::new_static(
                DFDLErrorKind::TypeError,
                "Logical AND requires boolean operands",
            )),
        },
        BinaryOp::Or => match (left, right) {
            (DfdlValue::Boolean(a), DfdlValue::Boolean(b)) => Ok(DfdlValue::Boolean(a || b)),
            _ => Err(DFDLError::new_static(
                DFDLErrorKind::TypeError,
                "Logical OR requires boolean operands",
            )),
        },
    }
}

pub(crate) fn eval_add(left: DfdlValue, right: DfdlValue) -> DFDLResult<DfdlValue> {
    match (left, right) {
        (DfdlValue::Decimal(ref s), ref other) | (ref other, DfdlValue::Decimal(ref s)) => {
            if let DfdlValue::Double(d) = other {
                let a = s.trim().parse::<f64>().unwrap_or(0.0);
                Ok(DfdlValue::Double(a + d))
            } else if let DfdlValue::Float(f) = other {
                let a = s.trim().parse::<f32>().unwrap_or(0.0);
                Ok(DfdlValue::Float(a + f))
            } else if let (Some(da), Some(db)) = (
                ExactDecimal::parse(s),
                value_to_exact_decimal(other),
            ) {
                if let Some(sum) = da.checked_add(db) {
                    Ok(DfdlValue::Decimal(sum.format_canonical()))
                } else {
                    Err(DFDLError::arithmetic_overflow("Decimal addition overflow"))
                }
            } else {
                Err(DFDLError::arithmetic_overflow(
                    "Decimal addition overflow (exceeds 38 significant digits)",
                ))
            }
        }
        (DfdlValue::Long(a), DfdlValue::Long(b)) => a
            .checked_add(b)
            .map(DfdlValue::Long)
            .ok_or_else(|| DFDLError::arithmetic_overflow("Long addition overflow")),
        (DfdlValue::Int(a), DfdlValue::Int(b)) => a
            .checked_add(b)
            .map(DfdlValue::Int)
            .ok_or_else(|| DFDLError::arithmetic_overflow("Int addition overflow")),
        (DfdlValue::Int(a), DfdlValue::Long(b)) | (DfdlValue::Long(b), DfdlValue::Int(a)) => (a
            as i64)
            .checked_add(b)
            .map(DfdlValue::Long)
            .ok_or_else(|| DFDLError::arithmetic_overflow("Addition overflow")),
        (DfdlValue::UnsignedLong(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(a as f64 + b)),
        (DfdlValue::Double(a), DfdlValue::UnsignedLong(b)) => Ok(DfdlValue::Double(a + b as f64)),
        (DfdlValue::UnsignedLong(a), DfdlValue::Float(b)) => Ok(DfdlValue::Float(a as f32 + b)),
        (DfdlValue::Float(a), DfdlValue::UnsignedLong(b)) => Ok(DfdlValue::Float(a + b as f32)),
        (DfdlValue::UnsignedLong(a), other) | (other, DfdlValue::UnsignedLong(a)) => {
            if let Some(b) = value_to_i128(&other) {
                let sum = i128::from(a)
                    .checked_add(b)
                    .ok_or_else(|| DFDLError::arithmetic_overflow("UnsignedLong addition overflow"))?;
                i128_to_int_result(sum, "UnsignedLong addition overflow")
            } else {
                Err(DFDLError::new_static(
                    DFDLErrorKind::TypeError,
                    "Type mismatch in addition",
                ))
            }
        }
        (DfdlValue::Double(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(a + b)),
        (DfdlValue::Float(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(f64::from(a) + b)),
        (DfdlValue::Double(a), DfdlValue::Float(b)) => Ok(DfdlValue::Double(a + f64::from(b))),
        (DfdlValue::Long(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(a as f64 + b)),
        (DfdlValue::Double(a), DfdlValue::Long(b)) => Ok(DfdlValue::Double(a + b as f64)),
        (DfdlValue::Float(a), DfdlValue::Float(b)) => Ok(DfdlValue::Float(a + b)),
        (DfdlValue::Long(a), DfdlValue::Float(b)) => Ok(DfdlValue::Float(a as f32 + b)),
        (DfdlValue::Float(a), DfdlValue::Long(b)) => Ok(DfdlValue::Float(a + b as f32)),
        _ => Err(DFDLError::new_static(
            DFDLErrorKind::TypeError,
            "Type mismatch in addition",
        )),
    }
}

pub(crate) fn eval_sub(left: DfdlValue, right: DfdlValue) -> DFDLResult<DfdlValue> {
    match (left, right) {
        (DfdlValue::Decimal(ref s), ref other) => {
            if let DfdlValue::Double(d) = other {
                let a = s.trim().parse::<f64>().unwrap_or(0.0);
                Ok(DfdlValue::Double(a - d))
            } else if let DfdlValue::Float(f) = other {
                let a = s.trim().parse::<f32>().unwrap_or(0.0);
                Ok(DfdlValue::Float(a - f))
            } else if let (Some(da), Some(db)) = (
                ExactDecimal::parse(s),
                value_to_exact_decimal(other),
            ) {
                if let Some(diff) = da.checked_sub(db) {
                    Ok(DfdlValue::Decimal(diff.format_canonical()))
                } else {
                    Err(DFDLError::arithmetic_overflow("Decimal subtraction overflow"))
                }
            } else {
                Err(DFDLError::arithmetic_overflow(
                    "Decimal subtraction overflow (exceeds 38 significant digits)",
                ))
            }
        }
        (ref other, DfdlValue::Decimal(ref s)) => {
            if let DfdlValue::Double(d) = other {
                let b = s.trim().parse::<f64>().unwrap_or(0.0);
                Ok(DfdlValue::Double(d - b))
            } else if let DfdlValue::Float(f) = other {
                let b = s.trim().parse::<f32>().unwrap_or(0.0);
                Ok(DfdlValue::Float(f - b))
            } else if let (Some(da), Some(db)) = (
                value_to_exact_decimal(other),
                ExactDecimal::parse(s),
            ) {
                if let Some(diff) = da.checked_sub(db) {
                    Ok(DfdlValue::Decimal(diff.format_canonical()))
                } else {
                    Err(DFDLError::arithmetic_overflow("Decimal subtraction overflow"))
                }
            } else {
                Err(DFDLError::arithmetic_overflow(
                    "Decimal subtraction overflow (exceeds 38 significant digits)",
                ))
            }
        }
        (DfdlValue::Long(a), DfdlValue::Long(b)) => a
            .checked_sub(b)
            .map(DfdlValue::Long)
            .ok_or_else(|| DFDLError::arithmetic_overflow("Long subtraction overflow")),
        (DfdlValue::Int(a), DfdlValue::Int(b)) => a
            .checked_sub(b)
            .map(DfdlValue::Int)
            .ok_or_else(|| DFDLError::arithmetic_overflow("Int subtraction overflow")),
        (DfdlValue::Int(a), DfdlValue::Long(b)) => (a as i64)
            .checked_sub(b)
            .map(DfdlValue::Long)
            .ok_or_else(|| DFDLError::arithmetic_overflow("Subtraction overflow")),
        (DfdlValue::Long(a), DfdlValue::Int(b)) => a
            .checked_sub(b as i64)
            .map(DfdlValue::Long)
            .ok_or_else(|| DFDLError::arithmetic_overflow("Subtraction overflow")),
        (DfdlValue::UnsignedLong(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(a as f64 - b)),
        (DfdlValue::Double(a), DfdlValue::UnsignedLong(b)) => Ok(DfdlValue::Double(a - b as f64)),
        (DfdlValue::UnsignedLong(a), DfdlValue::Float(b)) => Ok(DfdlValue::Float(a as f32 - b)),
        (DfdlValue::Float(a), DfdlValue::UnsignedLong(b)) => Ok(DfdlValue::Float(a - b as f32)),
        (DfdlValue::UnsignedLong(a), ref other) => {
            if let Some(b) = value_to_i128(other) {
                let diff = i128::from(a)
                    .checked_sub(b)
                    .ok_or_else(|| DFDLError::arithmetic_overflow("UnsignedLong subtraction overflow"))?;
                i128_to_int_result(diff, "UnsignedLong subtraction overflow")
            } else {
                Err(DFDLError::new_static(
                    DFDLErrorKind::TypeError,
                    "Type mismatch in subtraction",
                ))
            }
        }
        (ref other, DfdlValue::UnsignedLong(b)) => {
            if let Some(a) = value_to_i128(other) {
                let diff = a
                    .checked_sub(i128::from(b))
                    .ok_or_else(|| DFDLError::arithmetic_overflow("UnsignedLong subtraction overflow"))?;
                i128_to_int_result(diff, "UnsignedLong subtraction overflow")
            } else {
                Err(DFDLError::new_static(
                    DFDLErrorKind::TypeError,
                    "Type mismatch in subtraction",
                ))
            }
        }
        (DfdlValue::Double(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(a - b)),
        (DfdlValue::Float(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(f64::from(a) - b)),
        (DfdlValue::Double(a), DfdlValue::Float(b)) => Ok(DfdlValue::Double(a - f64::from(b))),
        (DfdlValue::Long(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(a as f64 - b)),
        (DfdlValue::Double(a), DfdlValue::Long(b)) => Ok(DfdlValue::Double(a - b as f64)),
        (DfdlValue::Float(a), DfdlValue::Float(b)) => Ok(DfdlValue::Float(a - b)),
        (DfdlValue::Long(a), DfdlValue::Float(b)) => Ok(DfdlValue::Float(a as f32 - b)),
        (DfdlValue::Float(a), DfdlValue::Long(b)) => Ok(DfdlValue::Float(a - b as f32)),
        _ => Err(DFDLError::new_static(
            DFDLErrorKind::TypeError,
            "Type mismatch in subtraction",
        )),
    }
}

pub(crate) fn eval_mul(left: DfdlValue, right: DfdlValue) -> DFDLResult<DfdlValue> {
    match (left, right) {
        (DfdlValue::Decimal(ref s), ref other) | (ref other, DfdlValue::Decimal(ref s)) => {
            if let DfdlValue::Double(d) = other {
                let a = s.trim().parse::<f64>().unwrap_or(0.0);
                Ok(DfdlValue::Double(a * d))
            } else if let DfdlValue::Float(f) = other {
                let a = s.trim().parse::<f32>().unwrap_or(0.0);
                Ok(DfdlValue::Float(a * f))
            } else if let (Some(da), Some(db)) = (
                ExactDecimal::parse(s),
                value_to_exact_decimal(other),
            ) {
                if let Some(prod) = da.checked_mul(db) {
                    Ok(DfdlValue::Decimal(prod.format_canonical()))
                } else {
                    Err(DFDLError::arithmetic_overflow("Decimal multiplication overflow"))
                }
            } else {
                Err(DFDLError::arithmetic_overflow(
                    "Decimal multiplication overflow (exceeds 38 significant digits)",
                ))
            }
        }
        (DfdlValue::Long(a), DfdlValue::Long(b)) => a
            .checked_mul(b)
            .map(DfdlValue::Long)
            .ok_or_else(|| DFDLError::arithmetic_overflow("Long multiplication overflow")),
        (DfdlValue::Int(a), DfdlValue::Int(b)) => a
            .checked_mul(b)
            .map(DfdlValue::Int)
            .ok_or_else(|| DFDLError::arithmetic_overflow("Int multiplication overflow")),
        (DfdlValue::Int(a), DfdlValue::Long(b)) | (DfdlValue::Long(b), DfdlValue::Int(a)) => (a
            as i64)
            .checked_mul(b)
            .map(DfdlValue::Long)
            .ok_or_else(|| DFDLError::arithmetic_overflow("Multiplication overflow")),
        (DfdlValue::UnsignedLong(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(a as f64 * b)),
        (DfdlValue::Double(a), DfdlValue::UnsignedLong(b)) => Ok(DfdlValue::Double(a * b as f64)),
        (DfdlValue::UnsignedLong(a), DfdlValue::Float(b)) => Ok(DfdlValue::Float(a as f32 * b)),
        (DfdlValue::Float(a), DfdlValue::UnsignedLong(b)) => Ok(DfdlValue::Float(a * b as f32)),
        (DfdlValue::UnsignedLong(a), ref other) | (ref other, DfdlValue::UnsignedLong(a)) => {
            if let Some(b) = value_to_i128(other) {
                let prod = i128::from(a)
                    .checked_mul(b)
                    .ok_or_else(|| DFDLError::arithmetic_overflow("UnsignedLong multiplication overflow"))?;
                i128_to_int_result(prod, "UnsignedLong multiplication overflow")
            } else {
                Err(DFDLError::new_static(
                    DFDLErrorKind::TypeError,
                    "Type mismatch in multiplication",
                ))
            }
        }
        (DfdlValue::Double(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(a * b)),
        (DfdlValue::Float(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(f64::from(a) * b)),
        (DfdlValue::Double(a), DfdlValue::Float(b)) => Ok(DfdlValue::Double(a * f64::from(b))),
        (DfdlValue::Long(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(a as f64 * b)),
        (DfdlValue::Double(a), DfdlValue::Long(b)) => Ok(DfdlValue::Double(a * b as f64)),
        (DfdlValue::Float(a), DfdlValue::Float(b)) => Ok(DfdlValue::Float(a * b)),
        (DfdlValue::Long(a), DfdlValue::Float(b)) => Ok(DfdlValue::Float(a as f32 * b)),
        (DfdlValue::Float(a), DfdlValue::Long(b)) => Ok(DfdlValue::Float(a * b as f32)),
        _ => Err(DFDLError::new_static(
            DFDLErrorKind::TypeError,
            "Type mismatch in multiplication",
        )),
    }
}

#[cfg(test)]
pub(crate) fn eval_div(left: DfdlValue, right: DfdlValue) -> DFDLResult<DfdlValue> {
    eval_div_with_kind(left, right, DFDLErrorKind::Parse)
}

pub(crate) fn eval_div_with_kind(
    left: DfdlValue,
    right: DfdlValue,
    err_kind: DFDLErrorKind,
) -> DFDLResult<DfdlValue> {
    match (left, right) {
        // Floating point operations return IEEE 754 results (INF, -INF, NaN) on div by zero
        (DfdlValue::Double(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(a / b)),
        (DfdlValue::Float(a), DfdlValue::Float(b)) => Ok(DfdlValue::Float(a / b)),
        (DfdlValue::Double(a), DfdlValue::Float(b)) => Ok(DfdlValue::Double(a / b as f64)),
        (DfdlValue::Float(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(a as f64 / b)),
        (DfdlValue::Long(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(a as f64 / b)),
        (DfdlValue::Double(a), DfdlValue::Long(b)) => Ok(DfdlValue::Double(a / b as f64)),
        (DfdlValue::Int(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(a as f64 / b)),
        (DfdlValue::Double(a), DfdlValue::Int(b)) => Ok(DfdlValue::Double(a / b as f64)),
        (DfdlValue::UnsignedLong(a), DfdlValue::Double(b)) => Ok(DfdlValue::Double(a as f64 / b)),
        (DfdlValue::Double(a), DfdlValue::UnsignedLong(b)) => Ok(DfdlValue::Double(a / b as f64)),
        (DfdlValue::Long(a), DfdlValue::Float(b)) => Ok(DfdlValue::Float(a as f32 / b)),
        (DfdlValue::Float(a), DfdlValue::Long(b)) => Ok(DfdlValue::Float(a / b as f32)),
        (DfdlValue::Int(a), DfdlValue::Float(b)) => Ok(DfdlValue::Float(a as f32 / b)),
        (DfdlValue::Float(a), DfdlValue::Int(b)) => Ok(DfdlValue::Float(a / b as f32)),
        (DfdlValue::UnsignedLong(a), DfdlValue::Float(b)) => Ok(DfdlValue::Float(a as f32 / b)),
        (DfdlValue::Float(a), DfdlValue::UnsignedLong(b)) => Ok(DfdlValue::Float(a / b as f32)),

        // Decimal operations (and mixed integer/decimal)
        (DfdlValue::Decimal(ref s), ref other) => {
            if let DfdlValue::Double(_) = other {
                let a = s.trim().parse::<f64>().unwrap_or(0.0);
                let b = value_to_f64(other);
                Ok(DfdlValue::Double(a / b))
            } else if let DfdlValue::Float(_) = other {
                let a = s.trim().parse::<f32>().unwrap_or(0.0);
                let b = value_to_f64(other) as f32;
                Ok(DfdlValue::Float(a / b))
            } else if let (Some(da), Some(db)) = (
                ExactDecimal::parse(s),
                value_to_exact_decimal(other),
            ) {
                if db.mantissa == 0 {
                    Err(proc_err(
                        err_kind,
                        "integer division by zero (/ by zero): divide by zero: NaN",
                    )
                    .with_code(crate::error::DFDLErrorCode::IntegerDivByZero))
                } else if let Some(q) = da.checked_div(db) {
                    Ok(DfdlValue::Decimal(q.format_canonical()))
                } else {
                    Err(DFDLError::arithmetic_overflow(
                        "Decimal division overflow (exceeds 38 significant digits)",
                    ))
                }
            } else if value_to_exact_decimal(other).is_some_and(|d| d.mantissa == 0) {
                Err(proc_err(
                    err_kind,
                    "integer division by zero (/ by zero): divide by zero: NaN",
                )
                .with_code(crate::error::DFDLErrorCode::IntegerDivByZero))
            } else {
                Err(DFDLError::arithmetic_overflow(
                    "Decimal division overflow (exceeds 38 significant digits)",
                ))
            }
        }
        (ref other, DfdlValue::Decimal(ref s)) => {
            if let DfdlValue::Double(d) = other {
                let b = s.trim().parse::<f64>().unwrap_or(0.0);
                Ok(DfdlValue::Double(d / b))
            } else if let DfdlValue::Float(f) = other {
                let b = s.trim().parse::<f32>().unwrap_or(0.0);
                Ok(DfdlValue::Float(f / b))
            } else if let (Some(da), Some(db)) = (
                value_to_exact_decimal(other),
                ExactDecimal::parse(s),
            ) {
                if db.mantissa == 0 {
                    Err(proc_err(
                        err_kind,
                        "integer division by zero (/ by zero): divide by zero: NaN",
                    )
                    .with_code(crate::error::DFDLErrorCode::IntegerDivByZero))
                } else if let Some(q) = da.checked_div(db) {
                    Ok(DfdlValue::Decimal(q.format_canonical()))
                } else {
                    Err(DFDLError::arithmetic_overflow(
                        "Decimal division overflow (exceeds 38 significant digits)",
                    ))
                }
            } else if ExactDecimal::parse(s).is_some_and(|d| d.mantissa == 0) {
                Err(proc_err(
                    err_kind,
                    "integer division by zero (/ by zero): divide by zero: NaN",
                )
                .with_code(crate::error::DFDLErrorCode::IntegerDivByZero))
            } else {
                Err(DFDLError::arithmetic_overflow(
                    "Decimal division overflow (exceeds 38 significant digits)",
                ))
            }
        }

        // Integer division per XPath 2.0 §6.2.4: `xs:integer div xs:integer` yields `xs:decimal`.
        (ref a_val, ref b_val) if a_val.simple_type().is_numeric() && b_val.simple_type().is_numeric() => {
            let Some(a) = value_to_i128(a_val) else {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::TypeError,
                    "Type mismatch in division",
                ));
            };
            let Some(b) = value_to_i128(b_val) else {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::TypeError,
                    "Type mismatch in division",
                ));
            };
            if b == 0 {
                return Err(proc_err(
                    err_kind,
                    "integer division by zero (/ by zero): divide by zero: NaN",
                )
                .with_code(crate::error::DFDLErrorCode::IntegerDivByZero));
            }
            if let Some(q) = ExactDecimal::from_i128(a).checked_div(ExactDecimal::from_i128(b)) {
                Ok(DfdlValue::Decimal(q.format_canonical()))
            } else {
                Err(DFDLError::arithmetic_overflow(
                    "Decimal division overflow (exceeds 38 significant digits)",
                ))
            }
        }
        _ => Err(DFDLError::new_static(
            DFDLErrorKind::TypeError,
            "Type mismatch in division",
        )),
    }
}

#[cfg(test)]
pub(crate) fn eval_idiv(left: DfdlValue, right: DfdlValue) -> DFDLResult<DfdlValue> {
    eval_idiv_with_kind(left, right, DFDLErrorKind::Parse)
}

pub(crate) fn eval_idiv_with_kind(
    left: DfdlValue,
    right: DfdlValue,
    err_kind: DFDLErrorKind,
) -> DFDLResult<DfdlValue> {
    if !left.simple_type().is_numeric() || !right.simple_type().is_numeric() {
        return Err(DFDLError::new_static(
            DFDLErrorKind::TypeError,
            "Type mismatch in idiv",
        ));
    }

    let is_float = matches!(left, DfdlValue::Double(_) | DfdlValue::Float(_))
        || matches!(right, DfdlValue::Double(_) | DfdlValue::Float(_));

    if is_float {
        let a = value_to_f64(&left);
        let b = value_to_f64(&right);
        if a.is_nan() || b.is_nan() {
            return Err(proc_err(
                err_kind,
                "integer division (idiv) operand is NaN",
            ));
        }
        if a.is_infinite() {
            return Err(proc_err(
                err_kind,
                "integer division (idiv) operand is Infinity",
            ));
        }
        if b == 0.0 || b == -0.0 {
            return Err(proc_err(err_kind, "integer division by zero (/ by zero)")
                .with_code(crate::error::DFDLErrorCode::IntegerDivByZero));
        }
        if b.is_infinite() {
            return Ok(DfdlValue::Long(0));
        }
        let q = a / b;
        if q >= (i64::MAX as f64) || q < (i64::MIN as f64) {
            return Err(DFDLError::arithmetic_overflow("Float idiv overflow"));
        }
        return Ok(DfdlValue::Long(q as i64));
    }

    let is_decimal =
        matches!(left, DfdlValue::Decimal(_)) || matches!(right, DfdlValue::Decimal(_));
    if is_decimal {
        if let (Some(da), Some(db)) = (
            value_to_exact_decimal(&left),
            value_to_exact_decimal(&right),
        ) {
            if db.mantissa == 0 {
                return Err(proc_err(err_kind, "integer division by zero (/ by zero)")
                    .with_code(crate::error::DFDLErrorCode::IntegerDivByZero));
            }
            if let Some((a_aligned, b_aligned, _)) = da.align(db) {
                let q = a_aligned
                    .checked_div(b_aligned)
                    .ok_or_else(|| DFDLError::arithmetic_overflow("Decimal idiv overflow"))?;
                return i128_to_int_result(q, "Decimal idiv overflow");
            }
        }
        let a = value_to_f64(&left);
        let b = value_to_f64(&right);
        if b == 0.0 || b == -0.0 {
            return Err(proc_err(err_kind, "integer division by zero (/ by zero)")
                .with_code(crate::error::DFDLErrorCode::IntegerDivByZero));
        }
        let q = a / b;
        if q >= (i64::MAX as f64) || q < (i64::MIN as f64) {
            return Err(DFDLError::arithmetic_overflow("Decimal idiv overflow"));
        }
        return Ok(DfdlValue::Long(q as i64));
    }

    let b = value_to_i128(&right).unwrap_or(0);
    if b == 0 {
        return Err(proc_err(err_kind, "integer division by zero")
            .with_code(crate::error::DFDLErrorCode::IntegerDivByZero));
    }
    let a = value_to_i128(&left).unwrap_or(0);
    let res = a
        .checked_div(b)
        .ok_or_else(|| DFDLError::arithmetic_overflow("Long idiv overflow"))?;
    if matches!(left, DfdlValue::Int(_)) && matches!(right, DfdlValue::Int(_)) {
        if let Ok(res_i32) = i32::try_from(res) {
            return Ok(DfdlValue::Int(res_i32));
        }
    }
    if matches!(left, DfdlValue::Long(_)) && matches!(right, DfdlValue::Long(_)) {
        return i64::try_from(res)
            .map(DfdlValue::Long)
            .map_err(|_| DFDLError::arithmetic_overflow("Long idiv overflow"));
    }
    i128_to_int_result(res, "Integer idiv overflow")
}

#[cfg(test)]
pub(crate) fn eval_mod(left: DfdlValue, right: DfdlValue) -> DFDLResult<DfdlValue> {
    eval_mod_with_kind(left, right, DFDLErrorKind::Parse)
}

pub(crate) fn eval_mod_with_kind(
    left: DfdlValue,
    right: DfdlValue,
    err_kind: DFDLErrorKind,
) -> DFDLResult<DfdlValue> {
    if !left.simple_type().is_numeric() || !right.simple_type().is_numeric() {
        return Err(DFDLError::new_static(
            DFDLErrorKind::TypeError,
            "Type mismatch in modulo",
        ));
    }

    if matches!(left, DfdlValue::Double(_)) || matches!(right, DfdlValue::Double(_)) {
        let a = value_to_f64(&left);
        let b = value_to_f64(&right);
        if b == 0.0 || b == -0.0 {
            return Ok(DfdlValue::Double(f64::NAN));
        }
        return Ok(DfdlValue::Double(a % b));
    }

    if matches!(left, DfdlValue::Float(_)) || matches!(right, DfdlValue::Float(_)) {
        let a = value_to_f64(&left) as f32;
        let b = value_to_f64(&right) as f32;
        if b == 0.0 || b == -0.0 {
            return Ok(DfdlValue::Float(f32::NAN));
        }
        return Ok(DfdlValue::Float(a % b));
    }

    if matches!(left, DfdlValue::Decimal(_)) || matches!(right, DfdlValue::Decimal(_)) {
        if let (Some(da), Some(db)) = (
            value_to_exact_decimal(&left),
            value_to_exact_decimal(&right),
        ) {
            if db.mantissa == 0 {
                return Err(proc_err(
                    err_kind,
                    "integer division by zero (/ by zero): modulo zero NaN",
                )
                .with_code(crate::error::DFDLErrorCode::IntegerDivByZero));
            }
            if let Some(rem) = da.checked_rem(db) {
                return Ok(DfdlValue::Decimal(rem.format_canonical()));
            }
        } else if value_to_exact_decimal(&right).is_some_and(|d| d.mantissa == 0) {
            return Err(proc_err(
                err_kind,
                "integer division by zero (/ by zero): modulo zero NaN",
            )
            .with_code(crate::error::DFDLErrorCode::IntegerDivByZero));
        }
        return Err(DFDLError::arithmetic_overflow(
            "Decimal modulo overflow (exceeds 38 significant digits)",
        ));
    }

    let b = value_to_i128(&right).unwrap_or(0);
    if b == 0 {
        return Err(proc_err(
            err_kind,
            "integer division by zero: modulo zero NaN",
        )
        .with_code(crate::error::DFDLErrorCode::IntegerDivByZero));
    }
    let a = value_to_i128(&left).unwrap_or(0);
    let rem = a.checked_rem(b).unwrap_or(0);
    if matches!(left, DfdlValue::Int(_)) && matches!(right, DfdlValue::Int(_)) {
        return Ok(DfdlValue::Int(rem as i32));
    }
    i128_to_int_result(rem, "Modulo overflow")
}

pub(crate) fn eval_cmp<F: Fn(core::cmp::Ordering) -> bool>(
    op_name: &str,
    left: DfdlValue,
    right: DfdlValue,
    pred: F,
) -> DFDLResult<DfdlValue> {
    if matches!(left, DfdlValue::HexBinary(_)) || matches!(right, DfdlValue::HexBinary(_)) {
        let msg = alloc::format!(
            "Schema Definition Error: Unsupported operation '{}' on type hexBinary",
            op_name
        );
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
    }
    match (&left, &right) {
        (DfdlValue::Boolean(a), DfdlValue::Boolean(b)) => Ok(DfdlValue::Boolean(pred(a.cmp(b)))),
        (DfdlValue::Boolean(_), _) | (_, DfdlValue::Boolean(_)) => Err(DFDLError::new_static(
            DFDLErrorKind::TypeError,
            "Cannot compare boolean with non-boolean value",
        )),
        (DfdlValue::String(a), DfdlValue::String(b)) => Ok(DfdlValue::Boolean(pred(a.cmp(b)))),
        (DfdlValue::Date(a), DfdlValue::Date(b)) => {
            let ord = match (
                calendar_to_utc_instant(a, DfdlSimpleType::Date),
                calendar_to_utc_instant(b, DfdlSimpleType::Date),
            ) {
                (Some(ia), Some(ib)) => ia.cmp(&ib),
                _ => a.cmp(b),
            };
            Ok(DfdlValue::Boolean(pred(ord)))
        }
        (DfdlValue::Time(a), DfdlValue::Time(b)) => {
            let ord = match (
                calendar_to_utc_instant(a, DfdlSimpleType::Time),
                calendar_to_utc_instant(b, DfdlSimpleType::Time),
            ) {
                (Some(ia), Some(ib)) => ia.cmp(&ib),
                _ => a.cmp(b),
            };
            Ok(DfdlValue::Boolean(pred(ord)))
        }
        (DfdlValue::DateTime(a), DfdlValue::DateTime(b)) => {
            let ord = match (
                calendar_to_utc_instant(a, DfdlSimpleType::DateTime),
                calendar_to_utc_instant(b, DfdlSimpleType::DateTime),
            ) {
                (Some(ia), Some(ib)) => ia.cmp(&ib),
                _ => a.cmp(b),
            };
            Ok(DfdlValue::Boolean(pred(ord)))
        }
        (DfdlValue::Float(a), DfdlValue::Float(b)) => match a.partial_cmp(b) {
            Some(ord) => Ok(DfdlValue::Boolean(pred(ord))),
            None => Ok(DfdlValue::Boolean(false)),
        },
        _ if left.simple_type().is_numeric() && right.simple_type().is_numeric() => {
            if let (Some(a), Some(b)) = (value_to_i128(&left), value_to_i128(&right)) {
                return Ok(DfdlValue::Boolean(pred(a.cmp(&b))));
            }
            if !matches!(left, DfdlValue::Float(_) | DfdlValue::Double(_))
                && !matches!(right, DfdlValue::Float(_) | DfdlValue::Double(_))
            {
                if let (Some(da), Some(db)) =
                    (value_to_exact_decimal(&left), value_to_exact_decimal(&right))
                {
                    if let Some(ord) = da.cmp_exact(db) {
                        return Ok(DfdlValue::Boolean(pred(ord)));
                    }
                }
                let (mut lbuf, mut rbuf) = (alloc::string::String::new(), alloc::string::String::new());
                if let (Some(ls), Some(rs)) = (
                    value_to_decimal_str(&left, &mut lbuf),
                    value_to_decimal_str(&right, &mut rbuf),
                ) {
                    if let Some(ord) = cmp_decimal_str_arbitrary(ls, rs) {
                        return Ok(DfdlValue::Boolean(pred(ord)));
                    }
                }
            }
            let has_float =
                matches!(left, DfdlValue::Float(_)) || matches!(right, DfdlValue::Float(_));
            let has_double =
                matches!(left, DfdlValue::Double(_)) || matches!(right, DfdlValue::Double(_));
            let ord_opt = if has_float && !has_double {
                let a = value_to_f64(&left) as f32;
                let b = value_to_f64(&right) as f32;
                a.partial_cmp(&b)
            } else {
                let a = value_to_f64(&left);
                let b = value_to_f64(&right);
                a.partial_cmp(&b)
            };
            match ord_opt {
                Some(ord) => Ok(DfdlValue::Boolean(pred(ord))),
                None => Ok(DfdlValue::Boolean(false)),
            }
        }
        _ => Err(DFDLError::new_static(
            DFDLErrorKind::TypeError,
            "Cannot compare incompatible types",
        )),
    }
}

/// Evaluates value equality (`eq`) between two DFDL values according to XPath 2.0 §10.4.
///
/// Supports cross-type numeric comparison across `Decimal`, integer types, and floating-point types.
pub(crate) fn eval_eq(left: &DfdlValue, right: &DfdlValue) -> DFDLResult<bool> {
    if matches!(left, DfdlValue::HexBinary(_)) || matches!(right, DfdlValue::HexBinary(_)) {
        if let (DfdlValue::HexBinary(a), DfdlValue::HexBinary(b)) = (left, right) {
            return Ok(a == b);
        }
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: Cannot compare hexBinary with non-hexBinary value",
        ));
    }

    match (left, right) {
        (DfdlValue::Boolean(a), DfdlValue::Boolean(b)) => Ok(a == b),
        (DfdlValue::Boolean(_), _) | (_, DfdlValue::Boolean(_)) => Err(DFDLError::new_static(
            DFDLErrorKind::TypeError,
            "Cannot compare boolean with non-boolean value",
        )),
        (DfdlValue::String(a), DfdlValue::String(b)) => Ok(a == b),
        (DfdlValue::Date(a), DfdlValue::Date(b)) => Ok(match (
            calendar_to_utc_instant(a, DfdlSimpleType::Date),
            calendar_to_utc_instant(b, DfdlSimpleType::Date),
        ) {
            (Some(ia), Some(ib)) => ia == ib,
            _ => a == b,
        }),
        (DfdlValue::Time(a), DfdlValue::Time(b)) => Ok(match (
            calendar_to_utc_instant(a, DfdlSimpleType::Time),
            calendar_to_utc_instant(b, DfdlSimpleType::Time),
        ) {
            (Some(ia), Some(ib)) => ia == ib,
            _ => a == b,
        }),
        (DfdlValue::DateTime(a), DfdlValue::DateTime(b)) => Ok(match (
            calendar_to_utc_instant(a, DfdlSimpleType::DateTime),
            calendar_to_utc_instant(b, DfdlSimpleType::DateTime),
        ) {
            (Some(ia), Some(ib)) => ia == ib,
            _ => a == b,
        }),
        _ if left.simple_type().is_numeric() && right.simple_type().is_numeric() => {
            if let (Some(a), Some(b)) = (value_to_i128(left), value_to_i128(right)) {
                return Ok(a == b);
            }
            if !matches!(left, DfdlValue::Float(_) | DfdlValue::Double(_))
                && !matches!(right, DfdlValue::Float(_) | DfdlValue::Double(_))
            {
                if let (Some(da), Some(db)) =
                    (value_to_exact_decimal(left), value_to_exact_decimal(right))
                {
                    if let Some(ord) = da.cmp_exact(db) {
                        return Ok(ord == core::cmp::Ordering::Equal);
                    }
                }
                let (mut lbuf, mut rbuf) = (alloc::string::String::new(), alloc::string::String::new());
                if let (Some(ls), Some(rs)) = (
                    value_to_decimal_str(left, &mut lbuf),
                    value_to_decimal_str(right, &mut rbuf),
                ) {
                    if let Some(ord) = cmp_decimal_str_arbitrary(ls, rs) {
                        return Ok(ord == core::cmp::Ordering::Equal);
                    }
                }
            }
            let has_float =
                matches!(left, DfdlValue::Float(_)) || matches!(right, DfdlValue::Float(_));
            let has_double =
                matches!(left, DfdlValue::Double(_)) || matches!(right, DfdlValue::Double(_));
            if has_float && !has_double {
                let a = value_to_f64(left) as f32;
                let b = value_to_f64(right) as f32;
                if a.is_nan() || b.is_nan() {
                    Ok(false)
                } else {
                    Ok(a == b)
                }
            } else {
                let a = value_to_f64(left);
                let b = value_to_f64(right);
                if a.is_nan() || b.is_nan() {
                    Ok(false)
                } else {
                    Ok(a == b)
                }
            }
        }
        _ => Err(DFDLError::new_static(
            DFDLErrorKind::TypeError,
            "Cannot compare incompatible types",
        )),
    }
}
