//! Exact fixed-scale decimal arithmetic backing `xs:decimal` and integer overflow fallbacks.

use dfdl_infoset::DfdlValue;
use dfdl_types::error::DFDLResult;

use crate::helpers::value_to_i128;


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
pub(super) struct ExactDecimal {
    /// Signed unscaled decimal digits (`value = mantissa * 10^-scale`).
    pub(super) mantissa: i128,
    /// Number of fractional digits after the decimal point (`>= 0`).
    pub(super) scale: u32,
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
    pub(super) const fn from_i128(v: i128) -> Self {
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
    pub(super) fn parse(s: &str) -> Option<Self> {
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
    pub(super) fn align(self, other: Self) -> Option<(i128, i128, u32)> {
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
    pub(super) fn checked_add(self, rhs: Self) -> Option<Self> {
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
    pub(super) fn checked_sub(self, rhs: Self) -> Option<Self> {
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
    pub(super) fn checked_mul(self, rhs: Self) -> Option<Self> {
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
    pub(super) fn checked_div(self, rhs: Self) -> Option<Self> {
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
    pub(super) fn checked_rem(self, rhs: Self) -> Option<Self> {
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
    pub(super) fn cmp_exact(self, rhs: Self) -> Option<core::cmp::Ordering> {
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
    pub(super) fn format_canonical(self) -> alloc::string::String {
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
pub(super) fn value_to_decimal_str<'a>(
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
pub(super) fn value_to_exact_decimal(val: &DfdlValue) -> Option<ExactDecimal> {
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
pub(super) fn i128_to_int_result(val: i128, _op_label: &'static str) -> DFDLResult<DfdlValue> {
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
pub(super) fn signed_i128_to_int_result(val: i128, preserve_i32: bool) -> DFDLResult<DfdlValue> {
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
