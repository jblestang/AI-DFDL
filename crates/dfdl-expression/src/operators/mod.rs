//! Evaluation of unary, binary, and relational operators for DFDL expressions.
//!
//! # Purpose and Architecture
//!
//! Implements runtime evaluation of XPath 2.0 / DFDL expression operators over `DfdlValue`
//! operands in a `#![no_std]` (`alloc`) environment:
//! - **Unary operators** (`eval_unary`): unary plus (`+`), arithmetic negation (`-`) with
//!   overflow-safe widening (`i32::MIN` to `Long`, `i64::MIN` to `Decimal`, `UnsignedLong` to
//!   `Long`/`Decimal`), and logical negation (`fn:not`).
//! - **Binary arithmetic** (`eval_add`, `eval_sub`, `eval_mul`, `eval_div_with_kind`,
//!   `eval_idiv_with_kind`, `eval_mod_with_kind`): dispatches across XPath 2.0 numeric type
//!   promotion rules (`integer -> decimal -> float -> double`) with checked integer
//!   overflow and configurable parse/unparse error attribution.
//! - **Exact base-10 decimal engine** (`ExactDecimal`): fixed-point `i128` arithmetic supporting
//!   up to 38 significant digits for exact `xs:decimal` operations and XPath `integer div integer`
//!   without IEEE 754 binary rounding drift.
//! - **Relational and equality operators** (`eval_cmp`, `eval_eq`): cross-type numeric
//!   comparison, UTC-normalized `xs:date`/`xs:time`/`xs:dateTime` ordering, `xs:hexBinary`
//!   equality-only enforcement, and IEEE 754 `NaN` semantics.
//!
//! # Key Invariants
//!
//! - **Numeric type promotion and widening**: `coerce_numeric` widens narrower bounded integer
//!   types (`Byte`, `Short`, `Int`, `UnsignedByte`, `UnsignedShort`, `UnsignedInt`) to `Long`
//!   before binary evaluation, while preserving `UnsignedLong`, `Float`, `Double`, and `Decimal`.
//! - **Integer division yields decimal**: Per XPath 2.0, `eval_div_with_kind` on two integer
//!   operands produces a `DfdlValue::Decimal` via `ExactDecimal`, whereas `idiv` produces an
//!   integer result (`Int`, `Long`, or `UnsignedLong`).
//! - **Zero-divisor error attribution**: Integer and decimal division/modulo by zero emit a
//!   processing error (`Parse` or `Unparse` matching `err_kind`) tagged with
//!   `DFDLErrorCode::IntegerDivByZero`, whereas IEEE 754 floating-point `div`/`mod` by zero
//!   yields `INF`, `-INF`, or `NaN`.
//! - **Overflow-free decimal scaling**: `ExactDecimal::checked_div` uses bit-wise double-and-add
//!   modular reduction (`mul10_divmod_u128`) and half-to-even rounding at 18 fractional digits so
//!   38-digit operands never overflow `u128`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
//! - [DFDL 1.0 §18.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570216) (Expression Language General)
//! - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217) (Expression Language Syntax and Semantics)
//! - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (Expression Functions and Operators)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Arithmetic, Comparison, and Boolean Expressions)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Numeric, Decimal, and Calendar Datatypes)
//!
//! # XPath 2.0 Numeric Promotion Matrix
//!
//! ```text
//! Operand A      Operand B      +, -, * Result     div Result       idiv Result
//! -------------------------------------------------------------------------------
//! integer        integer        Long/Int/ULong     Decimal          Int/Long/ULong
//! integer        Decimal        Decimal            Decimal          Long/ULong
//! Decimal        Decimal        Decimal            Decimal          Long/ULong
//! integer/Dec    Float          Float              Float            Long
//! any numeric    Double         Double             Double           Long
//! ```
//!
//! Note: Bounded integer subtypes (`Byte`, `Short`, `Int`, `UnsignedByte`, `UnsignedShort`,
//! `UnsignedInt`) are pre-widened to `Long` by `coerce_numeric` in `eval_binary_with_kind`
//! prior to arithmetic or relational dispatch, while `UnsignedLong` is preserved so operations
//! crossing `i64::MAX` remain exact via `i128` intermediates.
//!
//! # Edge-Case Semantics
//!
//! - **Unary negation promotion**: `eval_unary` promotes `i8::MIN`, `i16::MIN`, `i32::MIN`, and
//!   `i64::MIN` so negation never wraps or panics; `-i64::MIN` yields `Decimal("9223372036854775808")`.
//! - **IEEE 754 `NaN` comparisons**: In both `eval_cmp` (`lt`/`le`/`gt`/`ge`) and `eval_eq` (`eq`),
//!   any comparison involving `NaN` returns `Ok(false)` (hence `NaN ne NaN` returns `true` via
//!   `!eval_eq`).
//! - **Calendar comparisons**: `xs:date`, `xs:time`, and `xs:dateTime` values normalize timezone
//!   offsets to UTC instants via `calendar_to_utc_instant`, falling back to ISO lexical order when
//!   either operand omits timezone or canonical instant components.
//! - **HexBinary restriction**: `xs:hexBinary` supports only `eq`/`ne`; ordering operators (`lt`,
//!   `le`, `gt`, `ge`) and mixed-type `hexBinary` equality emit `DFDLErrorKind::SchemaDefinition`.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use super::helpers::value_to_f64;
use dfdl_core::expr::ast::{BinaryOp, UnaryOp};
use dfdl_infoset::value::DfdlValue;
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};

/// Arithmetic operators (`+`, `-`, `*`, `div`, `idiv`, `mod`).
mod arithmetic;
/// Comparison and equality operators (`<`, `<=`, `>`, `>=`, `=`, `!=`).
mod compare;
/// Exact fixed-scale decimal arithmetic backing `xs:decimal` and integer overflow fallbacks.
mod exact_decimal;

#[cfg(test)]
pub(crate) use arithmetic::{eval_div, eval_idiv, eval_mod};
pub(crate) use arithmetic::{
    eval_add, eval_div_with_kind, eval_idiv_with_kind, eval_mod_with_kind, eval_mul, eval_sub,
};
pub(crate) use compare::{eval_cmp, eval_eq};


/// Evaluates a unary DFDL expression operator (`+`, `-`, or `not`) on a single `DfdlValue`.
///
/// Implements XPath 2.0 unary arithmetic promotion and overflow-safe negation semantics so
/// boundary values such as `i32::MIN`, `i64::MIN`, and large `xs:unsignedLong` values never
/// panic or wrap silently into incorrect signs.
///
/// # Arguments
/// - `op`: Unary operator variant (`UnaryOp::Plus`, `UnaryOp::Negate`, or `UnaryOp::Not`).
/// - `val`: Evaluated operand value.
///
/// # Returns
/// - For `UnaryOp::Plus`: returns `val` unchanged for any numeric `DfdlValue` variant.
/// - For `UnaryOp::Negate`: returns the negated value, widening signed minimum values to the next
///   larger signed integer or `Decimal` (`i8::MIN -> Short`, `i16::MIN -> Int`,
///   `i32::MIN -> Long`, `i64::MIN -> Decimal("9223372036854775808")`), and converting
///   `UnsignedLong` values to `Long` (when `<= 2^63`) or negative `Decimal` (when `> 2^63`).
/// - For `UnaryOp::Not`: returns `!b` for `DfdlValue::Boolean(b)`.
///
/// # Errors
/// Returns `DFDLErrorKind::TypeError` if `val` is not numeric for `Plus`/`Negate`, or not a
/// `Boolean` for `Not`.
///
/// # Normative References
/// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
pub(crate) fn eval_unary(op: UnaryOp, val: DfdlValue) -> DFDLResult<DfdlValue> {
    match op {
        // Unary `+` validates that the operand is numeric and returns it unchanged.
        UnaryOp::Plus => match val {
            // Accept all signed/unsigned integer, IEEE float, and `xs:decimal` variants as-is.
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
            // Reject booleans, strings, calendars, hexBinary, and non-numeric types.
            _ => Err(DFDLError::type_error_static(
                dfdl_types::TypeErrorKind::IncompatibleOperands,
                "Invalid numeric type for unary plus",
            )),
        },
        // Unary `-` negates numeric values with widening when a signed minimum overflows.
        UnaryOp::Negate => match val {
            // `i32::MIN` (`-2147483648`) cannot be negated in `i32`; promote to `Long`.
            DfdlValue::Int(n) => Ok(n
                .checked_neg()
                .map(DfdlValue::Int)
                .unwrap_or_else(|| DfdlValue::Long(i64::from(n).wrapping_neg()))),
            // `i64::MIN` (`-9223372036854775808`) exceeds `i64::MAX`; promote to `Decimal`.
            DfdlValue::Long(n) => Ok(n.checked_neg().map(DfdlValue::Long).unwrap_or_else(|| {
                DfdlValue::Decimal(alloc::string::String::from("9223372036854775808"))
            })),
            // `i16::MIN` (`-32768`) promotes to `Int`.
            DfdlValue::Short(n) => Ok(n
                .checked_neg()
                .map(DfdlValue::Short)
                .unwrap_or_else(|| DfdlValue::Int(i32::from(n).wrapping_neg()))),
            // `i8::MIN` (`-128`) promotes to `Short`.
            DfdlValue::Byte(n) => Ok(n
                .checked_neg()
                .map(DfdlValue::Byte)
                .unwrap_or_else(|| DfdlValue::Short(i16::from(n).wrapping_neg()))),
            // Negating `UnsignedLong` selects the narrowest signed representation that fits `-n`.
            DfdlValue::UnsignedLong(n) => {
                // `2^63` negates directly to `i64::MIN`.
                if n == 9_223_372_036_854_775_808 {
                    Ok(DfdlValue::Long(i64::MIN))
                // Values `0..=i64::MAX` negate cleanly into `i64`.
                } else if n <= i64::MAX as u64 {
                    Ok(DfdlValue::Long((n as i64).wrapping_neg()))
                // Values above `2^63` cannot fit in `i64`; emit an exact negative `Decimal`.
                } else {
                    Ok(DfdlValue::Decimal(alloc::format!("-{}", n)))
                }
            }
            // Unsigned 32-bit `u32` fits in signed `i64` (`-u32::MAX..=0`), so negate in `Long`.
            DfdlValue::UnsignedInt(n) => Ok(DfdlValue::Long(i64::from(n).wrapping_neg())),
            // Unsigned 16-bit and 8-bit values fit in signed `i32`, so negate in `Int`.
            DfdlValue::UnsignedShort(n) => Ok(DfdlValue::Int(i32::from(n).wrapping_neg())),
            DfdlValue::UnsignedByte(n) => Ok(DfdlValue::Int(i32::from(n).wrapping_neg())),
            // Toggle the lexical sign prefix on `xs:decimal` strings without rounding (`AUD-H09`: trim).
            DfdlValue::Decimal(s) => {
                let s = s.trim();
                // Canonicalize `-0` / `-0.0` to `"0"` per XSD 1.0 §3.2.3 (no negative zero in `xs:decimal`).
                if s.bytes()
                    .all(|b| b == b'0' || b == b'.' || b == b'+' || b == b'-')
                    && s.bytes().any(|b| b == b'0')
                {
                    Ok(DfdlValue::Decimal(alloc::string::String::from("0")))
                } else if let Some(stripped) = s.strip_prefix('-') {
                    Ok(DfdlValue::Decimal(alloc::string::ToString::to_string(
                        stripped,
                    )))
                } else {
                    // Strip any explicit leading `+` before prepending `-`.
                    let clean = s.strip_prefix('+').unwrap_or(s);
                    Ok(DfdlValue::Decimal(alloc::format!("-{}", clean)))
                }
            }
            // IEEE 754 floats negate sign bit directly (including `-0.0`, `INF`, and `NaN`).
            DfdlValue::Float(f) => Ok(DfdlValue::Float(-f)),
            DfdlValue::Double(f) => Ok(DfdlValue::Double(-f)),
            // Reject non-numeric types (e.g. `Boolean`, `String`, `Date`, `HexBinary`).
            _ => Err(DFDLError::type_error_static(
                dfdl_types::TypeErrorKind::IncompatibleOperands,
                "Invalid numeric type for negation",
            )),
        },
        // Logical negation requires an explicit `xs:boolean` operand.
        UnaryOp::Not => match val {
            DfdlValue::Boolean(b) => Ok(DfdlValue::Boolean(!b)),
            // Non-boolean operands cannot be implicitly EBV-coerced by unary `not` here.
            _ => Err(DFDLError::type_error_static(
                dfdl_types::TypeErrorKind::IncompatibleOperands,
                "Expected boolean for 'not' operator",
            )),
        },
    }
}


/// Widens fixed-width signed/unsigned integers (except `UnsignedLong`) to `Long`
/// while preserving `Float`, `Double`, `Decimal`, and non-numeric types per XPath 2.0.
///
/// # Arguments
/// - `val`: Evaluated `DfdlValue` operand.
///
/// # Returns
/// `DfdlValue::Long` for `Byte`, `Short`, `Int`, `UnsignedByte`, `UnsignedShort`, and
/// `UnsignedInt`; returns `UnsignedLong`, `Float`, `Double`, `Decimal`, and non-numeric variants
/// unchanged.
///
/// # Normative References
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Subtype Substitution & Type Promotion)
pub(crate) fn coerce_numeric(val: DfdlValue) -> DfdlValue {
    match val {
        // Widen all 8/16/32-bit signed and unsigned integers to 64-bit `Long`.
        DfdlValue::Int(n) => DfdlValue::Long(n as i64),
        DfdlValue::Short(n) => DfdlValue::Long(n as i64),
        DfdlValue::Byte(n) => DfdlValue::Long(n as i64),
        DfdlValue::UnsignedInt(n) => DfdlValue::Long(n as i64),
        DfdlValue::UnsignedShort(n) => DfdlValue::Long(n as i64),
        DfdlValue::UnsignedByte(n) => DfdlValue::Long(n as i64),
        // Preserve `UnsignedLong`, `Float`, `Double`, `Decimal`, and non-numeric values.
        DfdlValue::UnsignedLong(n) => DfdlValue::UnsignedLong(n),
        DfdlValue::Float(f) => DfdlValue::Float(f),
        _ => val,
    }
}


/// Constructs a Parse or Unparse processing error formatted with the phase prefix.
///
/// Used by `eval_div_with_kind`, `eval_idiv_with_kind`, and `eval_mod_with_kind` so runtime
/// arithmetic faults (such as division by zero, `NaN`, or infinite `idiv` dividends) carry the
/// caller's parse or unparse diagnostic context.
///
/// # Arguments
/// - `kind`: Error phase (`DFDLErrorKind::Unparse` emits `"Unparse Error: ..."`; all other
///   kinds emit `"Parse Error: ..."`).
/// - `detail`: Human-readable error explanation.
///
/// # Returns
/// A `DFDLError` initialized with `kind` and the prefixed message string.
#[inline]
pub(super) fn proc_err(kind: DFDLErrorKind, detail: &str) -> DFDLError {
    // Match Daffodil's error message prefix convention based on execution phase.
    let prefix = if kind == DFDLErrorKind::Unparse {
        "Unparse Error"
    } else {
        "Parse Error"
    };
    let msg = alloc::format!("{}: {}", prefix, detail);
    DFDLError::from_class(dfdl_types::ErrorClass::default_for(kind), &msg)
}


/// Test-only wrapper for `eval_binary_with_kind` defaulting `err_kind` to `DFDLErrorKind::Parse`.
///
/// # Arguments
/// - `op`: Binary operator to evaluate.
/// - `left`: Left-hand operand.
/// - `right`: Right-hand operand.
///
/// # Returns
/// Same `DFDLResult<DfdlValue>` as `eval_binary_with_kind` with parse-phase error attribution.
#[cfg(test)]
pub(crate) fn eval_binary(
    op: BinaryOp,
    left: DfdlValue,
    right: DfdlValue,
) -> DFDLResult<DfdlValue> {
    eval_binary_with_kind(op, left, right, DFDLErrorKind::Parse)
}


/// Evaluates a binary DFDL expression operator with explicit parse/unparse error attribution.
///
/// Enforces XPath 2.0 / DFDL operand type requirements, widens fixed-width integers via
/// `coerce_numeric` (except when comparing two strings), and dispatches to the operator-specific
/// evaluator.
///
/// # Arguments
/// - `op`: Binary operator (`Add`, `Sub`, `Mul`, `Div`, `IDiv`, `Mod`, `Eq`, `Ne`, `Lt`, `Le`,
///   `Gt`, `Ge`, `And`, or `Or`).
/// - `left`: Left-hand evaluated operand.
/// - `right`: Right-hand evaluated operand.
/// - `err_kind`: Error kind (`Parse` or `Unparse`) attached to runtime division-by-zero errors.
///
/// # Returns
/// Evaluated `DfdlValue` in the promoted result type (or `DfdlValue::Boolean` for relational and
/// logical operators).
///
/// # Errors
/// - `DFDLErrorKind::SchemaDefinition`: non-numeric operand on arithmetic operators, or
///   incompatible `xs:hexBinary` comparisons.
/// - `DFDLErrorKind::TypeError`: mismatched operand types on comparisons or non-boolean `And`/`Or`.
/// - Arithmetic overflow or `DFDLErrorCode::IntegerDivByZero` on division/modulo errors.
///
/// # Normative References
/// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
pub(crate) fn eval_binary_with_kind(
    op: BinaryOp,
    left: DfdlValue,
    right: DfdlValue,
    err_kind: DFDLErrorKind,
) -> DFDLResult<DfdlValue> {
    // Identify arithmetic operators that strictly require numeric operands before coercion.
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
        // Select operator symbol for diagnostic messages on invalid operand types.
        let op_sym = match op {
            BinaryOp::Add => "+",
            BinaryOp::Sub => "-",
            BinaryOp::Mul => "*",
            BinaryOp::Div => "div",
            BinaryOp::IDiv => "idiv",
            BinaryOp::Mod => "mod",
            _ => "",
        };
        // Reject non-numeric operands on arithmetic operators with a Schema Definition Error.
        if !left.simple_type().is_numeric() || !right.simple_type().is_numeric() {
            // Report the first non-numeric operand's XSD simple type name.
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
            return Err(DFDLError::sde(dfdl_types::SdeKind::ExpressionSyntax, &msg));
        }
    }
    // Widen bounded integers to `Long`; skip unnecessary matching when both operands are `String`.
    let (left, right) = if matches!(
        (&left, &right),
        (DfdlValue::String(_), DfdlValue::String(_))
    ) {
        (left, right)
    } else {
        (coerce_numeric(left), coerce_numeric(right))
    };
    // Dispatch to arithmetic, value comparison, or boolean logical evaluator.
    match op {
        // Arithmetic operators:
        BinaryOp::Add => eval_add(left, right),
        BinaryOp::Sub => eval_sub(left, right),
        BinaryOp::Mul => eval_mul(left, right),
        // Division and modulo forward `err_kind` so Parse vs Unparse errors match the caller phase.
        BinaryOp::Div => eval_div_with_kind(left, right, err_kind),
        BinaryOp::IDiv => eval_idiv_with_kind(left, right, err_kind),
        BinaryOp::Mod => eval_mod_with_kind(left, right, err_kind),
        // Value equality (`eq`) and negated value equality (`ne`):
        // Negating `eval_eq` guarantees `NaN ne NaN` evaluates to `true` per IEEE 754 / XPath 2.0.
        BinaryOp::Eq => eval_eq(&left, &right).map(DfdlValue::Boolean),
        BinaryOp::Ne => eval_eq(&left, &right).map(|b| DfdlValue::Boolean(!b)),
        // Ordering comparisons delegate to `eval_cmp` with the matching `Ordering` predicate:
        // `eval_cmp` itself handles `NaN` by returning `Ok(Boolean(false))` without invoking `pred`.
        BinaryOp::Lt => eval_cmp("lt", left, right, |ord| ord.is_lt()),
        BinaryOp::Le => eval_cmp("le", left, right, |ord| ord.is_le()),
        BinaryOp::Gt => eval_cmp("gt", left, right, |ord| ord.is_gt()),
        BinaryOp::Ge => eval_cmp("ge", left, right, |ord| ord.is_ge()),
        // Logical conjunction requires two `xs:boolean` operands (short-circuiting is handled by caller).
        BinaryOp::And => match (left, right) {
            (DfdlValue::Boolean(a), DfdlValue::Boolean(b)) => Ok(DfdlValue::Boolean(a && b)),
            // Reject non-boolean operands rather than coercing EBV inside `eval_binary_with_kind`.
            _ => Err(DFDLError::type_error_static(
                dfdl_types::TypeErrorKind::IncompatibleOperands,
                "Logical AND requires boolean operands",
            )),
        },
        // Logical disjunction requires two `xs:boolean` operands.
        BinaryOp::Or => match (left, right) {
            (DfdlValue::Boolean(a), DfdlValue::Boolean(b)) => Ok(DfdlValue::Boolean(a || b)),
            // Reject non-boolean operands with `TypeError`.
            _ => Err(DFDLError::type_error_static(
                dfdl_types::TypeErrorKind::IncompatibleOperands,
                "Logical OR requires boolean operands",
            )),
        },
    }
}


/// Converts a numeric `DfdlValue` directly to IEEE 754 `f32` without intermediate `f64`
/// double-rounding for `xs:decimal` and integer operands.
///
/// # Arguments
/// - `val`: Numeric operand value.
///
/// # Returns
/// Single-precision floating-point representation (`f32::NAN` for non-numeric inputs).
///
/// # Normative References
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Section B.1 Type Promotion)
#[inline]
pub(super) fn value_to_f32(val: &DfdlValue) -> f32 {
    match val {
        DfdlValue::Float(f) => *f,
        DfdlValue::Double(d) => *d as f32,
        DfdlValue::Byte(n) => *n as f32,
        DfdlValue::UnsignedByte(n) => *n as f32,
        DfdlValue::Short(n) => *n as f32,
        DfdlValue::UnsignedShort(n) => *n as f32,
        DfdlValue::Int(n) => *n as f32,
        DfdlValue::UnsignedInt(n) => *n as f32,
        DfdlValue::Long(n) => *n as f32,
        DfdlValue::UnsignedLong(n) => *n as f32,
        // Parse lexical decimal directly to `f32` to avoid decimal -> f64 -> f32 double-rounding.
        DfdlValue::Decimal(s) => s.trim().parse::<f32>().unwrap_or(f32::NAN),
        _ => value_to_f64(val) as f32,
    }
}


/// Formats a finite `f64` whose magnitude exceeds `i64` range (`|q| >= 2^63`) as an exact
/// base-10 integer string without `std`, supporting large float `idiv` results (`AUD-M12`).
pub(super) fn f64_trunc_to_decimal_int(q: f64) -> Option<String> {
    if !q.is_finite() {
        return None;
    }
    let bits = q.to_bits();
    let neg = (bits >> 63) != 0;
    let exp_bits = ((bits >> 52) & 0x7FF) as i32;
    let frac = bits & ((1u64 << 52) - 1);
    if exp_bits == 0 || exp_bits == 0x7FF {
        return None;
    }
    let shift = exp_bits.saturating_sub(1023).saturating_sub(52);
    if !(0..=1024).contains(&shift) {
        return None;
    }
    let mut mantissa = (1u64 << 52) | frac;
    // Build base-10 digits in little-endian order (`digits[0]` = ones place).
    let mut digits: Vec<u8> = Vec::new();
    while mantissa > 0 {
        digits.push((mantissa % 10) as u8);
        mantissa /= 10;
    }
    if digits.is_empty() {
        return Some(String::from("0"));
    }
    // Multiply by 2 `shift` times in base-10 (exact integer arithmetic).
    for _ in 0..shift {
        let mut carry: u8 = 0;
        for d in &mut digits {
            let v = (*d).saturating_mul(2).saturating_add(carry);
            *d = v % 10;
            carry = v / 10;
        }
        if carry > 0 {
            digits.push(carry);
        }
    }
    let mut out = String::with_capacity(digits.len().saturating_add(usize::from(neg)));
    if neg {
        out.push('-');
    }
    for &d in digits.iter().rev() {
        out.push(char::from(b'0'.saturating_add(d)));
    }
    Some(out)
}
