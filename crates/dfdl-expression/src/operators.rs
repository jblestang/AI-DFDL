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

use super::helpers::{value_to_f64, value_to_i128};
use dfdl_core::expr::ast::{BinaryOp, UnaryOp};
use dfdl_core::util::cmp_decimal_str_arbitrary;
use dfdl_infoset::value::{DfdlSimpleType, DfdlValue};
use dfdl_kernel::shared::iso_calendar::calendar_to_utc_instant;
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};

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

/// Fixed-point exact base-10 decimal (`mantissa * 10^-scale`) supporting up to 38 digits
/// for XPath 2.0 `xs:decimal` arithmetic and `integer div integer` without binary `f64` loss.
///
/// # Representation Invariants
/// - Zero is canonically stored as `mantissa == 0` and `scale == 0`.
/// - Non-zero values have no trailing base-10 zeros when `scale > 0` (`mantissa % 10 != 0`).
/// - Because `i128::MAX` is `~1.7e38`, any 38-digit decimal magnitude fits without overflow.
///
/// # Normative References
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:decimal`)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ExactDecimal {
    /// Signed unscaled decimal digits (`value = mantissa * 10^-scale`).
    mantissa: i128,
    /// Number of fractional digits after the decimal point (`>= 0`).
    scale: u32,
}

impl ExactDecimal {
    /// Maximum fractional digits retained by `checked_div` before half-to-even rounding.
    ///
    /// Matches standard XPath 2.0 / Daffodil `xs:decimal` division precision (18 fractional digits).
    const MAX_DIV_FRAC_DIGITS: usize = 18;

    /// Constructs an exact integer-valued `ExactDecimal` with `scale = 0`.
    ///
    /// # Arguments
    /// - `v`: Signed 128-bit integer value.
    #[inline]
    const fn from_i128(v: i128) -> Self {
        Self {
            mantissa: v,
            scale: 0,
        }
    }

    /// Normalizes a `(mantissa, scale)` pair to canonical minimal scale.
    ///
    /// Canonicalization ensures that equivalent decimal values (such as `1.50` and `1.5`, or
    /// `-0.00` and `0`) share identical `(mantissa, scale)` fields and formatting output.
    ///
    /// # Arguments
    /// - `mantissa`: Unscaled signed base-10 significand.
    /// - `scale`: Initial fractional digit count (`0` means integer).
    ///
    /// # Returns
    /// A canonical `ExactDecimal` where `0` always has `scale = 0` and non-zero fractional
    /// values have all trailing decimal zeros stripped.
    fn normalize(mut mantissa: i128, mut scale: u32) -> Self {
        // Canonicalize all representations of zero to `(0, 0)`.
        if mantissa == 0 {
            return Self {
                mantissa: 0,
                scale: 0,
            };
        }
        // Strip trailing base-10 zeros from the fractional part so equal decimals share scale.
        while scale > 0 {
            // Stop once the least-significant decimal digit is non-zero.
            if mantissa.checked_rem(10) != Some(0) {
                break;
            }
            // Divide by 10 to drop one trailing fractional zero and decrement `scale`.
            let Some(q) = mantissa.checked_div(10) else {
                break;
            };
            mantissa = q;
            scale = scale.saturating_sub(1);
        }
        Self { mantissa, scale }
    }

    /// Parses a lexical `xs:decimal` string into a normalized `ExactDecimal`.
    ///
    /// # Arguments
    /// - `s`: Lexical decimal string (optional leading `+`/`-`, ASCII digits, optional `.`).
    ///
    /// # Returns
    /// - `Some(ExactDecimal)` when `s` is a valid non-exponential decimal whose significant
    ///   digits fit in `i128`.
    /// - `None` if `s` is empty, contains non-digit characters (such as `e`/`E`), or overflows
    ///   `i128` (exceeds 38 significant digits).
    fn parse(s: &str) -> Option<Self> {
        // Trim leading and trailing XML whitespace around the lexical literal.
        let trimmed = s.trim();
        // Extract optional leading sign.
        let (neg, unsigned) = if let Some(rest) = trimmed.strip_prefix('-') {
            (true, rest)
        } else if let Some(rest) = trimmed.strip_prefix('+') {
            (false, rest)
        } else {
            (false, trimmed)
        };
        // Reject empty strings or bare sign characters (`"+"` / `"-"`).
        if unsigned.is_empty() {
            return None;
        }
        // Split into integer and fractional digit slices around at most one `.`.
        let (int_part, frac_part) = match unsigned.split_once('.') {
            Some((i, f)) => (i, f),
            None => (unsigned, ""),
        };
        // Reject lone `.` with neither integer nor fractional digits.
        if int_part.is_empty() && frac_part.is_empty() {
            return None;
        }
        // Validate ASCII-only digits (rejects scientific notation and extra dots).
        if !int_part.bytes().all(|b| b.is_ascii_digit())
            || !frac_part.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        // Drop trailing fractional zeros early so unnecessary zeros do not inflate scale/overflow.
        let trimmed_frac = frac_part.trim_end_matches('0');
        let scale = u32::try_from(trimmed_frac.len()).ok()?;
        let mut mag: i128 = 0;
        // Accumulate integer followed by fractional digits in base 10 with overflow checking.
        for b in int_part.bytes().chain(trimmed_frac.bytes()) {
            let d = i128::from(b.saturating_sub(b'0'));
            mag = mag.checked_mul(10)?.checked_add(d)?;
        }
        // Apply sign and normalize (notably ensures `"-0.00"` canonicalizes to `(0, 0)`).
        let signed = if neg { mag.checked_neg()? } else { mag };
        Some(Self::normalize(signed, scale))
    }

    /// Aligns `self` and `other` to a common base-10 scale (`max(self.scale, other.scale)`).
    ///
    /// # Arguments
    /// - `other`: Right-hand `ExactDecimal` operand to align with `self`.
    ///
    /// # Returns
    /// `Some((a_mantissa, b_mantissa, common_scale))` if scaling the smaller-scale operand by
    /// `10^|diff|` fits in `i128`, or `None` on power-of-10 or multiplication overflow.
    fn align(self, other: Self) -> Option<(i128, i128, u32)> {
        // Fast path when both operands already share the same scale.
        if self.scale == other.scale {
            return Some((self.mantissa, other.mantissa, self.scale));
        }
        if self.scale < other.scale {
            // Scale `self` up by `10^(other.scale - self.scale)` to match `other.scale`.
            let diff = other.scale.saturating_sub(self.scale);
            // Fails cleanly if `diff >= 39` (`10^39` exceeds `i128::MAX`).
            let factor = 10i128.checked_pow(diff)?;
            let a = self.mantissa.checked_mul(factor)?;
            Some((a, other.mantissa, other.scale))
        } else {
            // Scale `other` up by `10^(self.scale - other.scale)` to match `self.scale`.
            let diff = self.scale.saturating_sub(other.scale);
            // Fails cleanly if `diff >= 39` or the scaled mantissa overflows `i128`.
            let factor = 10i128.checked_pow(diff)?;
            let b = other.mantissa.checked_mul(factor)?;
            Some((self.mantissa, b, self.scale))
        }
    }

    /// Performs checked exact decimal addition (`self + rhs`).
    ///
    /// # Arguments
    /// - `rhs`: Right-hand `ExactDecimal` addend.
    ///
    /// # Returns
    /// Normalized sum, or `None` if alignment or `i128` addition overflows.
    fn checked_add(self, rhs: Self) -> Option<Self> {
        // Align scales before adding mantissas; normalize drops newly formed trailing zeros.
        let (a, b, scale) = self.align(rhs)?;
        Some(Self::normalize(a.checked_add(b)?, scale))
    }

    /// Performs checked exact decimal subtraction (`self - rhs`).
    ///
    /// # Arguments
    /// - `rhs`: Right-hand `ExactDecimal` subtrahend.
    ///
    /// # Returns
    /// Normalized difference, or `None` if alignment or `i128` subtraction overflows.
    fn checked_sub(self, rhs: Self) -> Option<Self> {
        // Align scales before subtracting mantissas; normalize canonicalizes zero/trailing zeros.
        let (a, b, scale) = self.align(rhs)?;
        Some(Self::normalize(a.checked_sub(b)?, scale))
    }

    /// Performs checked exact decimal multiplication (`self * rhs`).
    ///
    /// # Arguments
    /// - `rhs`: Right-hand `ExactDecimal` factor.
    ///
    /// # Returns
    /// Normalized product with combined scale (`self.scale + rhs.scale`), or `None` on overflow.
    fn checked_mul(self, rhs: Self) -> Option<Self> {
        // Product scale is the sum of operand scales; normalize strips trailing zeros.
        let scale = self.scale.checked_add(rhs.scale)?;
        let prod = self.mantissa.checked_mul(rhs.mantissa)?;
        Some(Self::normalize(prod, scale))
    }

    /// Performs checked exact decimal division (`self / rhs`) up to 18 fractional digits.
    ///
    /// Uses overflow-safe long division over aligned `u128` magnitudes and rounds half-to-even
    /// when the quotient does not terminate within `MAX_DIV_FRAC_DIGITS` (18) fractional digits.
    ///
    /// # Arguments
    /// - `rhs`: Divisor operand (`rhs.mantissa != 0`).
    ///
    /// # Returns
    /// `Some(ExactDecimal)` with the normalized quotient, or `None` if `rhs` is zero or if
    /// alignment/assembly overflows `i128`.
    fn checked_div(self, rhs: Self) -> Option<Self> {
        // Division by zero is rejected here and reported with `IntegerDivByZero` by callers.
        if rhs.mantissa == 0 {
            return None;
        }
        // Align both operands to a common scale so `a / b` has identical value to `self / rhs`.
        let (a, b, _) = self.align(rhs)?;
        // Quotient sign is negative iff dividend and divisor have opposite signs.
        let neg = (a < 0) ^ (b < 0);
        // Perform unsigned division in `u128` so `i128::MIN` magnitude never overflows.
        let a_abs = a.unsigned_abs();
        let b_abs = b.unsigned_abs();
        // Compute integer part and initial remainder (`0 <= rem < b_abs`).
        let int_part = a_abs.checked_div(b_abs)?;
        let mut rem = a_abs.checked_rem(b_abs)?;
        // Fast path for exact integer quotients with zero remainder.
        if rem == 0 {
            let mag = i128::try_from(int_part).ok()?;
            let signed = if neg { mag.checked_neg()? } else { mag };
            return Some(Self::normalize(signed, 0));
        }
        /// Computes `((rem * 10) / divisor, (rem * 10) % divisor)` for `0 <= rem < divisor`
        /// without overflowing `u128` on 38-digit operands.
        ///
        /// # Arguments
        /// - `rem`: Current long-division remainder (`0 <= rem < divisor`).
        /// - `divisor`: Positive unsigned divisor magnitude.
        ///
        /// # Returns
        /// `(digit, next_rem)` where `digit` is in `0..=9` and `next_rem < divisor`.
        #[inline]
        fn mul10_divmod_u128(rem: u128, divisor: u128) -> (u128, u128) {
            /// Computes `(2 * q + carry, (2 * r) % d)` without overflowing `r + r` on large `u128`.
            ///
            /// # Arguments
            /// - `q`: Partial quotient accumulated from prior doublings.
            /// - `r`: Current remainder strictly less than `d`.
            /// - `d`: Positive unsigned modulus.
            #[inline]
            fn mul2_mod(q: u128, r: u128, d: u128) -> (u128, u128) {
                // Compare `r` against `d - r` instead of `2 * r >= d` to avoid `u128` overflow.
                let gap = d.saturating_sub(r);
                if r >= gap {
                    // `2 * r >= d`: increment quotient bit and reduce remainder by `d`.
                    (q.saturating_mul(2).saturating_add(1), r.saturating_sub(gap))
                } else {
                    // `2 * r < d`: shift quotient left by 1 and double remainder directly.
                    (q.saturating_mul(2), r.saturating_mul(2))
                }
            }
            // Decompose `10 * rem = 2 * rem + 8 * rem` via three modular doublings.
            let (q2, r2) = mul2_mod(0, rem, divisor);
            let (q4, r4) = mul2_mod(q2, r2, divisor);
            let (q8, r8) = mul2_mod(q4, r4, divisor);
            // Combine `(2 * rem) + (8 * rem) mod divisor` without overflowing `r8 + r2`.
            let gap = divisor.saturating_sub(r2);
            if r8 >= gap {
                // Sum of remainders wraps past `divisor`: carry 1 into the decimal digit.
                (
                    q2.saturating_add(q8).saturating_add(1),
                    r8.saturating_sub(gap),
                )
            } else {
                // Sum of remainders stays strictly below `divisor`: no extra carry.
                (q2.saturating_add(q8), r8.saturating_add(r2))
            }
        }
        let mut frac_acc: u128 = 0;
        let mut frac_digits: u32 = 0;
        let mut sig_digits: u32 = 0;
        let max_div_digits = u32::try_from(Self::MAX_DIV_FRAC_DIGITS).unwrap_or(18);
        // Extract up to 18 fractional digits — and when `int_part == 0`, keep stepping past
        // leading zeros until 18 *significant* digits are captured (capped dynamically so
        // `int_part * 10^frac_digits` stays inside 38 decimal digits / `i128`, `AUD-H09`).
        let int_digits = {
            let mut n = int_part;
            let mut d = 0u32;
            while n > 0 {
                d = d.saturating_add(1);
                n /= 10;
            }
            d
        };
        let max_total_frac = 38u32.saturating_sub(int_digits).min(34);
        while frac_digits < max_total_frac {
            // Stop early when the decimal expansion terminates cleanly.
            if rem == 0 {
                break;
            }
            if int_part != 0 && frac_digits >= max_div_digits {
                break;
            }
            if int_part == 0 && sig_digits >= max_div_digits {
                break;
            }
            // Advance one decimal place: `digit` is in `0..=9` and `next_rem < b_abs`.
            let (digit, next_rem) = mul10_divmod_u128(rem, b_abs);
            rem = next_rem;
            frac_acc = frac_acc.checked_mul(10)?.checked_add(digit)?;
            frac_digits = frac_digits.saturating_add(1);
            if sig_digits > 0 || digit != 0 {
                sig_digits = sig_digits.saturating_add(1);
            }
        }
        if rem != 0 {
            // Round half-to-even at the 18th fractional digit without overflowing `rem * 2`.
            let is_odd = frac_acc.checked_rem(2) == Some(1);
            // Compare `rem` with `divisor - rem`, which equals comparing `2 * rem` with `divisor`.
            let round_up = match rem.cmp(&(b_abs.saturating_sub(rem))) {
                core::cmp::Ordering::Greater => true,
                core::cmp::Ordering::Equal => is_odd,
                core::cmp::Ordering::Less => false,
            };
            // Note: if `frac_acc` carries into `10^18` (e.g. `0.999...` rounding to `1.0`), adding
            // `1` here naturally carries into `int_part * 10^18 + frac_acc` below and normalizes.
            if round_up {
                frac_acc = frac_acc.checked_add(1)?;
            }
        }
        // Recombine integer and fractional digits into a single scaled `i128` mantissa.
        let scale_factor = 10u128.checked_pow(frac_digits)?;
        let combined = int_part.checked_mul(scale_factor)?.checked_add(frac_acc)?;
        // Convert unsigned magnitude back to signed `i128` and strip any trailing fractional zeros.
        let mag = i128::try_from(combined).ok()?;
        let signed = if neg { mag.checked_neg()? } else { mag };
        Some(Self::normalize(signed, frac_digits))
    }

    /// Performs checked exact decimal remainder (`self mod rhs`).
    ///
    /// Sign of the remainder follows the dividend (`self`), matching XPath 2.0 `op:numeric-mod`.
    ///
    /// # Arguments
    /// - `rhs`: Divisor operand (`rhs.mantissa != 0`).
    ///
    /// # Returns
    /// Normalized remainder preserving the aligned scale, or `None` if `rhs` is zero or
    /// alignment overflows `i128`.
    fn checked_rem(self, rhs: Self) -> Option<Self> {
        // Guard against zero divisor before scale alignment.
        if rhs.mantissa == 0 {
            return None;
        }
        // Remainder preserves the sign of `self` and the common aligned scale.
        let (a, b, scale) = self.align(rhs)?;
        Some(Self::normalize(a.checked_rem(b)?, scale))
    }

    /// Compares `self` and `rhs` numerically after aligning their base-10 scales.
    ///
    /// # Arguments
    /// - `rhs`: Right-hand `ExactDecimal` operand to compare against `self`.
    ///
    /// # Returns
    /// `Some(Ordering)` when alignment fits in `i128`, or `None` if scaling overflows.
    fn cmp_exact(self, rhs: Self) -> Option<core::cmp::Ordering> {
        // Align both mantissas to a common scale so direct integer ordering matches numeric value.
        let (a, b, _) = self.align(rhs)?;
        Some(a.cmp(&b))
    }

    /// Formats this `ExactDecimal` into its canonical XSD `xs:decimal` lexical string.
    ///
    /// Strips trailing fractional zeros and omits the decimal point entirely when the value is
    /// integral (e.g., `"0"`, `"42"`, `"-0.05"`), matching XPath 2.0 canonical lexical mapping.
    ///
    /// # Returns
    /// Canonical base-10 `String` with no leading `+`, no trailing fractional zeros, and no
    /// trailing decimal point.
    fn format_canonical(self) -> alloc::string::String {
        // Emit `"0"` directly for zero regardless of internal state.
        if self.mantissa == 0 {
            return alloc::string::String::from("0");
        }
        // Emit plain integer digits without a decimal point when `scale == 0`.
        if self.scale == 0 {
            return alloc::format!("{}", self.mantissa);
        }
        // Extract sign and unsigned decimal digits so `i128::MIN` formats cleanly.
        let sign = if self.mantissa < 0 { "-" } else { "" };
        let digits = alloc::format!("{}", self.mantissa.unsigned_abs());
        let scale = self.scale as usize;
        // Magnitude is strictly less than 1 (`|x| < 1`): pad leading `0.00...` zeros.
        if digits.len() <= scale {
            let frac_trimmed = digits.trim_end_matches('0');
            if frac_trimmed.is_empty() {
                return alloc::string::String::from("0");
            }
            // Insert `scale - digits.len()` zeros between `"0."` and the significant digits.
            let zeros = "0".repeat(scale.saturating_sub(digits.len()));
            return alloc::format!("{}0.{}{}", sign, zeros, frac_trimmed);
        }
        // Magnitude is `>= 1`: split digits into whole and fractional parts.
        let split = digits.len().saturating_sub(scale);
        let whole = digits.get(..split).unwrap_or("0");
        let frac = digits.get(split..).unwrap_or("").trim_end_matches('0');
        // Omit the decimal point if normalization left zero fractional digits.
        if frac.is_empty() {
            alloc::format!("{}{}", sign, whole)
        } else {
            alloc::format!("{}{}.{}", sign, whole, frac)
        }
    }
}

/// Returns a decimal lexical slice for integer or `Decimal` `DfdlValue` operands.
///
/// Used as an arbitrary-precision fallback for comparison operators when `ExactDecimal` exceeds
/// 38 significant digits.
///
/// # Arguments
/// - `val`: Operand to represent as a decimal string.
/// - `buf`: Caller-owned scratch buffer populated when `val` is an integer variant.
///
/// # Returns
/// `Some(&str)` referencing either `val`'s internal decimal string or `buf`; `None` for
/// non-integer/non-decimal variants (such as floats or booleans).
fn value_to_decimal_str<'a>(
    val: &'a DfdlValue,
    buf: &'a mut alloc::string::String,
) -> Option<&'a str> {
    match val {
        // Borrow existing `xs:decimal` lexical representation directly without allocation.
        DfdlValue::Decimal(s) => Some(s.as_str()),
        // Format bounded integer variants into caller-provided `buf` as base-10 text.
        _ => value_to_i128(val).map(|v| {
            use core::fmt::Write;
            let _ = write!(buf, "{}", v);
            buf.as_str()
        }),
    }
}

/// Converts a `Decimal` or integer `DfdlValue` into a normalized `ExactDecimal`.
///
/// # Arguments
/// - `val`: Operand to convert.
///
/// # Returns
/// `Some(ExactDecimal)` for integers (`Byte`..`Long`, `UnsignedByte`..`UnsignedLong`) and
/// parseable `Decimal` strings within 38 significant digits; `None` otherwise.
fn value_to_exact_decimal(val: &DfdlValue) -> Option<ExactDecimal> {
    match val {
        // Parse lexical `xs:decimal` text into fixed-point form.
        DfdlValue::Decimal(s) => ExactDecimal::parse(s),
        // All 64-bit signed/unsigned integers fit in `i128` with `scale = 0`.
        _ => value_to_i128(val).map(ExactDecimal::from_i128),
    }
}

/// Converts an `i128` arithmetic result to `Long`, `UnsignedLong`, or exact `Decimal` (`xs:integer`).
///
/// Prefers signed `DfdlValue::Long` when `val` fits in `i64::MIN..=i64::MAX`, promoting to
/// `DfdlValue::UnsignedLong` for `(i64::MAX + 1)..=u64::MAX`, and to exact base-10
/// `DfdlValue::Decimal` outside 64-bit bounds (`AUD-014`).
fn i128_to_int_result(val: i128, _op_label: &'static str) -> DFDLResult<DfdlValue> {
    // Prefer signed `Long` whenever the result fits in `i64`.
    if let Ok(v) = i64::try_from(val) {
        Ok(DfdlValue::Long(v))
    // Preserve positive values in `(i64::MAX + 1)..=u64::MAX` as `UnsignedLong`.
    } else if let Ok(v) = u64::try_from(val) {
        Ok(DfdlValue::UnsignedLong(v))
    // Promote values outside 64-bit bounds to exact arbitrary-precision `xs:integer` (`Decimal`).
    } else {
        Ok(DfdlValue::Decimal(alloc::format!("{val}")))
    }
}

/// Converts a signed `i128` result to `Int` when `preserve_i32` and it fits in `i32`,
/// else `Long` when it fits in `i64`, else exact `DfdlValue::Decimal` (`AUD-014`).
#[inline]
fn signed_i128_to_int_result(val: i128, preserve_i32: bool) -> DFDLResult<DfdlValue> {
    if preserve_i32 {
        if let Ok(v) = i32::try_from(val) {
            return Ok(DfdlValue::Int(v));
        }
    }
    if let Ok(v) = i64::try_from(val) {
        Ok(DfdlValue::Long(v))
    } else {
        Ok(DfdlValue::Decimal(alloc::format!("{val}")))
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
fn proc_err(kind: DFDLErrorKind, detail: &str) -> DFDLError {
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
fn value_to_f32(val: &DfdlValue) -> f32 {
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
fn f64_trunc_to_decimal_int(q: f64) -> Option<String> {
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
