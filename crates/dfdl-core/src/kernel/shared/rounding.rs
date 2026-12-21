//! Exact decimal-string rounding and exponent expansion for DFDL text numbers.
//!
//! # Purpose
//! DFDL delegates `dfdl:textNumberPattern` formatting to ICU `DecimalFormat`
//! semantics, whose default rounding mode is `roundHalfEven` (never truncation)
//! and which supports both explicit rounding increments (`dfdl:textNumberRoundingIncrement`)
//! and pattern-implied increments formed by non-zero digits `1`-`9` (e.g., `0.02#`).
//! All arithmetic in this module operates directly on ASCII decimal digit strings
//! rather than IEEE-754 binary floats so that decimal ties (such as `.5`, `.125`,
//! or multiples of `0.02`) never suffer binary representation drift.
//!
//! # Architecture Role
//! - **Unparsing & formatting**: `format_text_number_with_compiled`,
//!   `encode_zoned_number_with_compiled`, `validate_text_number_rounding_core`, and
//!   `unparse_valued_element_content` call `expand_exponent`, `round_fraction`,
//!   `round_to_increment`, and `pattern_increment` to normalize and round values
//!   before pattern emission or rounding-loss validation.
//! - **Schema compilation**: `number_pattern.rs` calls `pattern_increment` while
//!   compiling `dfdl:textNumberPattern` subpatterns.
//! - **Parsing & XPath evaluation**: scalar/number parsers and XSD cast helpers
//!   call `expand_exponent_checked` to expand `E`-notation strings under a strict
//!   maximum-digit budget.
//!
//! # Key Invariants
//! - Magnitudes passed to `round_fraction` and `round_to_increment` are split into
//!   unsigned `(int, frac)` ASCII digit slices (`'0'..='9'`), with sign tracked
//!   separately via `negative: bool`.
//! - Exponent expansion in unparsing is bounded by `MAX_EXPANDED_EXPONENT` to
//!   avoid multi-megabyte allocations on extreme exponents, whereas parsing uses
//!   explicit caller-provided `max_digits` bounds via `expand_exponent_checked`.
//! - Increment rounding uses a `u128` fast path up to `MAX_INCREMENT_DIGITS` and
//!   falls back seamlessly to arbitrary-precision base-10 digit arithmetic in
//!   `round_to_increment_big`.
//!
//! # Normative References
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
//!   (Properties for Text Number: `textNumberRounding`, `textNumberRoundingMode`,
//!   `textNumberRoundingIncrement`).
//! - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
//!   (Text number patterns and ICU `DecimalFormat` formatting semantics).
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
//!   (Lexical representations for decimal and floating-point datatypes).

extern crate alloc;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cmp::Ordering;

use crate::schema::types::TextNumberRoundingMode as Mode;

/// Largest absolute decimal exponent expanded to plain digits by `expand_exponent`.
///
/// Caps `"0".repeat(...)` padding during unparsing so pathological inputs such as
/// `1E999999` cannot trigger unbounded heap allocations; such values are returned
/// unchanged in scientific notation.
const MAX_EXPANDED_EXPONENT: i64 = 1000;
/// Maximum total scaled digit count eligible for the `u128` fast path in `round_to_increment`.
///
/// `u128::MAX` (`~3.4e38`) holds 38 full decimal digits; clamping the fast-path
/// threshold at 36 digits reserves headroom for intermediate scaling and rounding
/// before delegating larger values to `round_to_increment_big`.
const MAX_INCREMENT_DIGITS: usize = 36;

/// Resolved rounding configuration for a single text-number formatting operation.
///
/// Wraps the DFDL text-number rounding properties extracted from a compiled
/// `TextFormatPlan`, borrowing any explicit increment string from the schema plan
/// for zero-copy evaluation.
///
/// # Normative References
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct NumberRounding<'a> {
    /// Whether `dfdl:textNumberRounding` is `"explicit"` (`false` selects `"pattern"`).
    ///
    /// When `false`, `mode` defaults to `RoundHalfEven` and `increment` is ignored
    /// in favor of pattern-derived fractional precision or `pattern_increment`.
    pub explicit: bool,
    /// Rounding mode applied to discarded digits or increment remainders.
    ///
    /// Defaults to `TextNumberRoundingMode::RoundHalfEven` via `Default`, matching
    /// ICU `DecimalFormat` and DFDL's default `roundHalfEven`.
    pub mode: Mode,
    /// Explicit rounding increment as an unparsed decimal or `E`-notation string.
    ///
    /// Derived from `dfdl:textNumberRoundingIncrement` when `explicit` is `true`
    /// and a positive increment is specified; `None` means no explicit increment.
    pub increment: Option<&'a str>,
}

impl<'a> NumberRounding<'a> {
    /// Derives the active rounding configuration from an optional pooled `TextFormatPlan`.
    ///
    /// # Arguments
    /// - `tf`: Optional reference to the element's resolved `TextFormatPlan`.
    ///
    /// # Returns
    /// A `NumberRounding` reflecting `plan.text_number_rounding_mode` and
    /// `plan.text_number_rounding_increment` only when
    /// `plan.text_number_rounding_explicit` is `true`; otherwise returns
    /// `NumberRounding::default()` (`explicit: false`, `RoundHalfEven`, `None`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
    pub(crate) fn from_text_format(
        tf: Option<&'a crate::schema::semantic::TextFormatPlan>,
    ) -> Self {
        // Only honor explicit mode/increment properties when `dfdl:textNumberRounding="explicit"`.
        // Under `"pattern"` mode, DFDL ignores `textNumberRoundingMode` and `textNumberRoundingIncrement`.
        if let Some(plan) = tf.filter(|t| t.text_number_rounding_explicit) {
            Self {
                explicit: true,
                mode: plan.text_number_rounding_mode,
                increment: plan.text_number_rounding_increment.as_deref(),
            }
        } else {
            Self::default()
        }
    }
}

/// Expands an `E`-notation decimal string (such as `"-8.6E-200"`) into plain digits.
///
/// Used on unparsing and validation paths where special values (`"NaN"`, `"INF"`)
/// or out-of-range exponents should pass through verbatim rather than failing.
///
/// # Arguments
/// - `raw`: Input numeric string, optionally with surrounding whitespace and sign.
///
/// # Returns
/// A plain decimal `String` (preserving a leading `'-'` if negative, stripping any
/// leading `'+'`) when `raw` has valid ASCII digits and `|exp| <= MAX_EXPANDED_EXPONENT`.
/// Returns `raw.to_string()` unchanged if there is no `'E'`/`'e'`, the exponent
/// fails to parse or exceeds `MAX_EXPANDED_EXPONENT`, or the mantissa is malformed.
pub(crate) fn expand_exponent(raw: &str) -> String {
    // Strip surrounding whitespace and separate an optional leading sign.
    let trimmed = raw.trim();
    let (neg, unsigned) = if let Some(rest) = trimmed.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = trimmed.strip_prefix('+') {
        (false, rest)
    } else {
        (false, trimmed)
    };
    // Inputs without an exponent marker (plain decimals, "NaN", "INF") pass through unchanged.
    let Some(e_idx) = unsigned.find(['E', 'e']) else {
        return raw.to_string();
    };
    let (mantissa, exp_str) = unsigned.split_at(e_idx);
    // Parse the signed integer exponent immediately following `'E'` or `'e'`.
    let Ok(exp) = exp_str.get(1..).unwrap_or("").parse::<i64>() else {
        return raw.to_string();
    };
    // Split mantissa into integer and fractional digit runs and validate ASCII digits.
    let (m_int, m_frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits_ok = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if (m_int.is_empty() && m_frac.is_empty())
        || exp.abs() > MAX_EXPANDED_EXPONENT
        || !digits_ok(m_int)
        || !digits_ok(m_frac)
    {
        return raw.to_string();
    }
    // Concatenate all mantissa digits and compute the shifted decimal-point index.
    let all = format!("{}{}", m_int, m_frac);
    let point = (m_int.len() as i64).saturating_add(exp);
    let expanded = if point <= 0 {
        // Decimal point falls left of the first digit: prepend `0.` and `|point|` zeros.
        format!("0.{}{}", "0".repeat(point.unsigned_abs() as usize), all)
    } else if point as usize >= all.len() {
        // Decimal point falls at or past the last digit: append trailing integer zeros.
        format!("{}{}", all, "0".repeat((point as usize).saturating_sub(all.len())))
    } else {
        // Decimal point lies strictly inside the mantissa digit sequence.
        let (i, f) = all.split_at(point as usize);
        format!("{}.{}", i, f)
    };
    // Re-attach negative sign only; positive signs are dropped per canonical decimal format.
    if neg {
        format!("-{}", expanded)
    } else {
        expanded
    }
}

/// Expands an `E`-notation decimal string under a strict maximum expanded digit budget.
///
/// Unlike `expand_exponent`, this checked variant trims leading and trailing zeros
/// from the mantissa first so all-zero mantissas (such as `"0E999999"`) collapse
/// immediately to `"0"`, and rejects malformed inputs or expansions exceeding
/// `max_digits` with `None`. Used by strict parser and XSD evaluation paths.
///
/// # Arguments
/// - `raw`: Input numeric string, optionally signed and trimmed of whitespace.
/// - `max_digits`: Maximum permitted number of digits in the expanded representation.
///
/// # Returns
/// `Some(expanded)` on success (including `raw.to_string()` when no `'E'`/`'e'` is
/// present), or `None` if syntax is invalid, the exponent overflows `i64`, or the
/// expanded digit count exceeds `max_digits`.
///
/// # Normative References
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub(crate) fn expand_exponent_checked(raw: &str, max_digits: usize) -> Option<String> {
    // Strip outer whitespace and normalize leading sign.
    let trimmed = raw.trim();
    let (neg, unsigned) = if let Some(rest) = trimmed.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = trimmed.strip_prefix('+') {
        (false, rest)
    } else {
        (false, trimmed)
    };
    // Non-scientific inputs do not require exponent shifting; return verbatim.
    let Some(e_idx) = unsigned.find(['E', 'e']) else {
        return Some(raw.to_string());
    };
    let (mantissa, exp_part) = unsigned.split_at(e_idx);
    // Reject missing or unparseable exponents rather than returning `raw`.
    let exp = exp_part.get(1..)?.parse::<i64>().ok()?;
    let (m_int, m_frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits_ok = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if (m_int.is_empty() && m_frac.is_empty()) || !digits_ok(m_int) || !digits_ok(m_frac) {
        return None;
    }
    let all = format!("{}{}", m_int, m_frac);
    // Collapse any all-zero mantissa (e.g. `0.00E999999`) directly to `"0"`.
    let Some(first_nz) = all.bytes().position(|b| b != b'0') else {
        return Some(String::from("0"));
    };
    // Trim leading and trailing zeros to isolate significant digits `[first_nz..=last_nz]`.
    let last_nz = all.bytes().rposition(|b| b != b'0').unwrap_or(first_nz);
    let sig = all.get(first_nz..=last_nz)?;
    // Use `i128` so shifting `m_int.len() - first_nz + exp` cannot overflow for any `i64` exp.
    let point = (m_int.len() as i128)
        .saturating_sub(first_nz as i128)
        .saturating_add(exp as i128);
    let expanded = if point <= 0 {
        // Pure fraction: total digits after `0.` equals `|point| + sig.len()`.
        let zeros = point.unsigned_abs();
        let total = zeros.checked_add(sig.len() as u128)?;
        if total > max_digits as u128 {
            return None;
        }
        format!("0.{}{}", "0".repeat(zeros as usize), sig)
    } else if (point as u128) >= sig.len() as u128 {
        // Pure integer: total digits equals `point` (significant digits + trailing zeros).
        if point as u128 > max_digits as u128 {
            return None;
        }
        let zeros = (point as usize).saturating_sub(sig.len());
        format!("{}{}", sig, "0".repeat(zeros))
    } else {
        // Mixed integer and fraction: total digits equals `sig.len()`.
        if sig.len() > max_digits {
            return None;
        }
        let (i, f) = sig.split_at(point as usize);
        format!("{}.{}", i, f)
    };
    Some(if neg {
        format!("-{}", expanded)
    } else {
        expanded
    })
}

/// Evaluates whether a non-zero discarded remainder forces rounding the magnitude up by 1 ULP.
///
/// Assumes the caller has already verified that the discarded portion is strictly
/// non-zero (`r != 0` or at least one non-zero discarded digit). Implements all eight
/// DFDL / ICU rounding modes over signed values represented by `(magnitude, negative)`.
///
/// # Arguments
/// - `mode`: Active `TextNumberRoundingMode`.
/// - `negative`: `true` if the value being rounded is negative (needed for directed
///   modes `RoundCeiling` and `RoundFloor`).
/// - `half`: Comparison of the discarded remainder against exact half (`< 0.5`, `== 0.5`, `> 0.5`).
/// - `last_odd`: `true` if the least significant retained digit (or quotient) is odd,
///   used to break ties in `RoundHalfEven`.
///
/// # Returns
/// `true` if the unsigned magnitude must be incremented by 1 ULP; `false` to truncate.
///
/// # Normative References
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
fn should_round_up(mode: Mode, negative: bool, half: Ordering, last_odd: bool) -> bool {
    match mode {
        // Directed toward zero: never increment magnitude.
        Mode::RoundDown => false,
        // Directed away from zero: always increment magnitude when remainder is non-zero.
        Mode::RoundUp => true,
        // Directed toward +infinity: increment magnitude only for non-negative values.
        Mode::RoundCeiling => !negative,
        // Directed toward -infinity: increment magnitude only for negative values.
        Mode::RoundFloor => negative,
        // Nearest neighbor; ties (== 0.5) round away from zero.
        Mode::RoundHalfUp => half != Ordering::Less,
        // Nearest neighbor; ties (== 0.5) round toward zero.
        Mode::RoundHalfDown => half == Ordering::Greater,
        // `RoundUnnecessary` is policed by the caller; fall back to the ICU default.
        // Nearest neighbor; ties round toward the even neighbor (`last_odd` => increment).
        Mode::RoundHalfEven | Mode::RoundUnnecessary => match half {
            Ordering::Greater => true,
            Ordering::Equal => last_odd,
            Ordering::Less => false,
        },
    }
}

/// Adds one unit in the last place (ULP) to an unsigned `int.frac` digit pair.
///
/// Propagates base-10 carries right-to-left from the end of `frac` across the
/// decimal boundary into `int`, prepending `'1'` to `int` when every digit was `'9'`.
///
/// # Arguments
/// - `int`: Mutable integer-part ASCII digit string (non-empty on typical inputs).
/// - `frac`: Mutable fractional-part ASCII digit string (may be empty when rounding to integer).
fn add_ulp(int: &mut String, frac: &mut String) {
    // Remember the original integer digit count so the decimal split stays aligned
    // unless a carry overflows past the most significant digit.
    let int_len = int.len();
    let mut digits: Vec<u8> = int.bytes().chain(frac.bytes()).collect();
    let mut carry = true;
    // Propagate +1 from the least significant digit leftward until carry clears.
    for d in digits.iter_mut().rev() {
        if *d == b'9' {
            *d = b'0';
        } else {
            *d = d.saturating_add(1);
            carry = false;
            break;
        }
    }
    let (i_digits, f_digits) = digits.split_at(int_len.min(digits.len()));
    let mut new_int = String::new();
    // If all digits rolled over from `'9'` to `'0'`, prepend `'1'` (e.g. `99.9` -> `100.0`).
    if carry {
        new_int.push('1');
    }
    new_int.extend(i_digits.iter().map(|b| *b as char));
    *int = new_int;
    *frac = f_digits.iter().map(|b| *b as char).collect();
}

/// Rounds an unsigned decimal magnitude `int.frac` in place to `keep` fractional digits.
///
/// If `frac.len() <= keep`, the value is left unchanged. When discarded digits are
/// all `'0'`, no rounding increment is applied regardless of `mode`. Otherwise,
/// compares the discarded suffix against `.5` of the last retained place and applies
/// `should_round_up` + `add_ulp`.
///
/// # Arguments
/// - `int`: Mutable integer ASCII digits (`'0'..='9'`).
/// - `frac`: Mutable fractional ASCII digits (`'0'..='9'`), truncated to `keep` bytes.
/// - `keep`: Number of fractional digits to retain (`0` rounds to an integer).
/// - `mode`: Active `TextNumberRoundingMode`.
/// - `negative`: Sign flag for directed rounding modes (`RoundCeiling` / `RoundFloor`).
///
/// # Normative References
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
pub(crate) fn round_fraction(
    int: &mut String,
    frac: &mut String,
    keep: usize,
    mode: Mode,
    negative: bool,
) {
    // Nothing to discard when fractional precision is already within `keep`.
    if frac.len() <= keep {
        return;
    }
    let discarded = frac.split_off(keep);
    let first = discarded.bytes().next().unwrap_or(b'0');
    let rest_nonzero = discarded.bytes().skip(1).any(|b| b != b'0');
    if first == b'0' && !rest_nonzero {
        return; // discarded digits were all zero: exact
    }
    // Classify the discarded suffix relative to exact half (`0.500...`):
    // `> 5...` or `5` followed by any non-zero digit is strictly greater than half.
    let half = if first > b'5' || (first == b'5' && rest_nonzero) {
        Ordering::Greater
    } else if first == b'5' {
        Ordering::Equal
    } else {
        Ordering::Less
    };
    // Inspect the last retained digit (in `frac`, or `int` when `keep == 0`) for half-even ties.
    let last_odd = frac
        .bytes()
        .last()
        .or_else(|| int.bytes().last())
        .is_some_and(|b| b.wrapping_sub(b'0') % 2 == 1);
    if should_round_up(mode, negative, half, last_odd) {
        add_ulp(int, frac);
    }
}

/// Compares two unsigned big-endian ASCII decimal digit slices (`'0'..='9'`).
///
/// Leading `'0'` bytes are stripped before comparison so representations of the
/// same integer (e.g. `b"007"` and `b"7"`) compare `Ordering::Equal`.
///
/// # Arguments
/// - `a`: First unsigned ASCII digit slice.
/// - `b`: Second unsigned ASCII digit slice.
///
/// # Returns
/// `Ordering` of the mathematical non-negative integers represented by `a` and `b`.
fn cmp_big_digits(a: &[u8], b: &[u8]) -> Ordering {
    let a = a.iter().position(|&d| d != b'0').map_or(&[][..], |p| a.get(p..).unwrap_or(&[]));
    let b = b.iter().position(|&d| d != b'0').map_or(&[][..], |p| b.get(p..).unwrap_or(&[]));
    // Once leading zeros are stripped, longer digit sequences are strictly larger.
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

/// Subtracts unsigned ASCII digit slice `b` from `a` (`a - b`), returning minimal digits.
///
/// # Preconditions
/// Caller must guarantee `cmp_big_digits(a, b) != Ordering::Less` (`a >= b`).
///
/// # Arguments
/// - `a`: Minuend as big-endian ASCII digits (`'0'..='9'`).
/// - `b`: Subtrahend as big-endian ASCII digits (`'0'..='9'`), with `b <= a`.
///
/// # Returns
/// Minimal big-endian ASCII digit `Vec<u8>` with leading `'0'` bytes stripped
/// (empty `Vec` when `a == b`).
fn sub_big_digits(a: &[u8], b: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(a.len());
    let mut borrow: u8 = 0;
    let mut i = a.len();
    let mut j = b.len();
    // Process digits right-to-left (least significant to most significant).
    while i > 0 {
        i = i.saturating_sub(1);
        let da = a.get(i).copied().unwrap_or(b'0').saturating_sub(b'0');
        let db = if j > 0 {
            j = j.saturating_sub(1);
            b.get(j).copied().unwrap_or(b'0').saturating_sub(b'0')
        } else {
            0
        };
        let sub = db.saturating_add(borrow);
        let diff = if da >= sub {
            borrow = 0;
            da.saturating_sub(sub)
        } else {
            // Borrow 10 from the next higher decimal place.
            borrow = 1;
            da.saturating_add(10).saturating_sub(sub)
        };
        out.push(b'0'.saturating_add(diff));
    }
    // Reverse from little-endian push order back to big-endian and strip leading zeros.
    out.reverse();
    let first_nz = out.iter().position(|&d| d != b'0').unwrap_or(out.len());
    out.drain(..first_nz);
    out
}

/// Arbitrary-precision fallback for `round_to_increment` when values exceed `u128`.
///
/// Computes `round(val / step) * step` over scaled base-10 integer digit slices
/// (`val_digits` and `step_digits` already aligned to `10^-scale`), then splits
/// the product back into `(int, frac)` at `scale` fractional digits.
///
/// # Arguments
/// - `val_digits`: Scaled unsigned value as big-endian ASCII digits (`'0'..='9'`).
/// - `step_digits`: Scaled unsigned increment as big-endian ASCII digits (`'0'..='9'`).
/// - `scale`: Number of fractional digits implied by the common scaling factor `10^scale`.
/// - `mode`: Active `TextNumberRoundingMode`.
/// - `negative`: Sign flag for directed rounding modes.
///
/// # Returns
/// `Some((int, frac))` with `int` stripped of redundant leading zeros (retaining `"0"`
/// when zero) and `frac` having length `scale`, or `None` if `step_digits` is all zero.
fn round_to_increment_big(
    val_digits: &[u8],
    step_digits: &[u8],
    scale: usize,
    mode: Mode,
    negative: bool,
) -> Option<(String, String)> {
    // Strip leading zeros from `step_digits` and reject a zero step.
    let step_trimmed = step_digits
        .iter()
        .position(|&d| d != b'0')
        .map(|p| step_digits.get(p..).unwrap_or(&[]))?;
    if step_trimmed.is_empty() {
        return None;
    }
    // Grade-school base-10 long division: `val_digits = q * step_trimmed + rem`.
    let mut q: Vec<u8> = Vec::with_capacity(val_digits.len());
    let mut rem: Vec<u8> = Vec::new();
    for &d in val_digits {
        // Bring down the next digit without introducing leading zeros in `rem`.
        if !(rem.is_empty() && d == b'0') {
            rem.push(d);
        }
        // Each quotient digit is in `0..=9`, found by repeated subtraction.
        let mut digit_q: u8 = 0;
        while cmp_big_digits(&rem, step_trimmed) != Ordering::Less {
            rem = sub_big_digits(&rem, step_trimmed);
            digit_q = digit_q.saturating_add(1);
        }
        if !(q.is_empty() && digit_q == 0) {
            q.push(b'0'.saturating_add(digit_q));
        }
    }
    if q.is_empty() {
        q.push(b'0');
    }
    // When division leaves a non-zero remainder, decide whether to increment `q` by 1.
    if !rem.is_empty() {
        // Compare `2 * rem` vs `step_trimmed` as `rem` vs `step_trimmed - rem`.
        let step_minus_rem = sub_big_digits(step_trimmed, &rem);
        let half = cmp_big_digits(&rem, &step_minus_rem);
        let last_odd = q.last().is_some_and(|&d| d.saturating_sub(b'0') % 2 == 1);
        if should_round_up(mode, negative, half, last_odd) {
            // Add 1 to `q` with carry propagation.
            let mut carry = true;
            for d in q.iter_mut().rev() {
                if *d == b'9' {
                    *d = b'0';
                } else {
                    *d = d.saturating_add(1);
                    carry = false;
                    break;
                }
            }
            if carry {
                q.insert(0, b'1');
            }
        }
    }
    // Multiply `q` by `step_trimmed`.
    // Accumulate digit products into `u16` lanes (max lane sum <= 9*9*min_len, well within u16
    // for realistic numbers; carry-normalized in the following pass).
    let mut prod = alloc::vec![0u16; q.len().saturating_add(step_trimmed.len())];
    for (ii, &qd) in q.iter().enumerate().rev() {
        let qv = u16::from(qd.saturating_sub(b'0'));
        if qv == 0 {
            continue;
        }
        for (jj, &sd) in step_trimmed.iter().enumerate().rev() {
            let sv = u16::from(sd.saturating_sub(b'0'));
            let pos = ii.saturating_add(jj).saturating_add(1);
            if let Some(cell) = prod.get_mut(pos) {
                *cell = cell.saturating_add(qv.saturating_mul(sv));
            }
        }
    }
    // Normalize base-10 carries right-to-left across the product buffer.
    for k in (1..prod.len()).rev() {
        let cur = prod.get(k).copied().unwrap_or(0);
        let carry = cur / 10;
        if let Some(cell) = prod.get_mut(k) {
            *cell = cur % 10;
        }
        if let Some(prev) = prod.get_mut(k.saturating_sub(1)) {
            *prev = prev.saturating_add(carry);
        }
    }
    // Convert normalized digits to a string and left-pad to at least `scale + 1` digits
    // so splitting off `scale` fractional digits always leaves at least 1 integer digit.
    let mut digits: String = prod
        .into_iter()
        .map(|v| char::from(b'0'.saturating_add(v as u8)))
        .collect();
    let trimmed = digits.trim_start_matches('0').to_string();
    let min_len = scale.saturating_add(1);
    digits = if trimmed.len() < min_len {
        format!("{:0>width$}", trimmed, width = min_len)
    } else {
        trimmed
    };
    // Partition into `(int, frac)` at `scale` fractional digits and normalize leading zeros.
    let (i, f) = digits.split_at(digits.len().saturating_sub(scale));
    let i = i.trim_start_matches('0');
    Some((
        if i.is_empty() { "0".to_string() } else { i.to_string() },
        f.to_string(),
    ))
}

/// Rounds an unsigned decimal magnitude `int.frac` to the nearest multiple of `inc`
/// (such as `"0.02"` or `"1E-5"`) under `mode`.
///
/// Aligns both the value and increment to a common decimal scale `max(frac.len(), inc_frac.len())`,
/// computes `round(value_scaled / step_scaled) * step_scaled` using a `u128` fast path
/// when total digits fit within `MAX_INCREMENT_DIGITS`, and falls back to
/// `round_to_increment_big` for wider inputs or `u128` arithmetic overflows.
///
/// # Arguments
/// - `int`: Integer-part ASCII digits (`'0'..='9'`).
/// - `frac`: Fractional-part ASCII digits (`'0'..='9'`).
/// - `inc`: Rounding increment string (plain decimal or `E`-notation).
/// - `mode`: Active `TextNumberRoundingMode`.
/// - `negative`: Sign flag for directed rounding modes (`RoundCeiling` / `RoundFloor`).
///
/// # Returns
/// `Some((rounded_int, rounded_frac))` on success, or `None` when `int`, `frac`, or
/// `inc` contains non-digit characters, `inc` is empty/negative/unparseable, or `inc`
/// evaluates to zero.
///
/// # Normative References
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
pub(crate) fn round_to_increment(
    int: &str,
    frac: &str,
    inc: &str,
    mode: Mode,
    negative: bool,
) -> Option<(String, String)> {
    // Expand scientific-notation increments (e.g. `"1E-5"` -> `"0.00001"`) and strip leading `'+'`.
    let inc_expanded = expand_exponent(inc.trim());
    let inc_norm = inc_expanded.strip_prefix('+').unwrap_or(inc_expanded.as_str());
    let (inc_int, inc_frac) = inc_norm.split_once('.').unwrap_or((inc_norm, ""));
    let is_digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    // Reject non-ASCII-digit inputs (including negative increments or `"NaN"`).
    if !is_digits(int)
        || !is_digits(frac)
        || !is_digits(inc_int)
        || !is_digits(inc_frac)
        || (inc_int.is_empty() && inc_frac.is_empty())
    {
        return None;
    }
    // Scale both value and increment by `10^scale` so both become exact integers.
    let scale = frac.len().max(inc_frac.len());
    let scaled_str = |i: &str, f: &str| -> String {
        let mut s = format!("{}{}", i, f);
        s.push_str(&"0".repeat(scale.saturating_sub(f.len())));
        s
    };
    let val_str = scaled_str(int, frac);
    let step_str = scaled_str(inc_int, inc_frac);
    // A zero rounding increment is invalid in DFDL / ICU (`division by zero`).
    if step_str.bytes().all(|b| b == b'0') {
        return None;
    }
    // Fast path using `u128` when both scaled integers fit comfortably below `u128::MAX`.
    if int.len().max(inc_int.len()).saturating_add(scale) <= MAX_INCREMENT_DIGITS {
        if let (Ok(value), Ok(step)) = (val_str.parse::<u128>(), step_str.parse::<u128>()) {
            let mut q = value.checked_div(step)?;
            let r = value.checked_rem(step)?;
            if r != 0 {
                // Compare 2 * r against step without overflowing u128.
                // Since `r < step`, `step - r` cannot underflow and `r <=> step - r` equals `2r <=> step`.
                let half = r.cmp(&(step.saturating_sub(r)));
                let last_odd = q % 2 == 1;
                if should_round_up(mode, negative, half, last_odd) {
                    if let Some(next_q) = q.checked_add(1) {
                        q = next_q;
                    } else {
                        // Fall back to arbitrary precision if `q + 1` overflows `u128`.
                        return round_to_increment_big(
                            val_str.as_bytes(),
                            step_str.as_bytes(),
                            scale,
                            mode,
                            negative,
                        );
                    }
                }
            }
            // Reconstruct the rounded decimal string if `q * step` remains within `u128`.
            if let Some(res_val) = q.checked_mul(step) {
                let digits = format!("{:0>width$}", res_val, width = scale.saturating_add(1));
                let (i, f) = digits.split_at(digits.len().saturating_sub(scale));
                let i = i.trim_start_matches('0');
                return Some((
                    if i.is_empty() { "0".to_string() } else { i.to_string() },
                    f.to_string(),
                ));
            }
        }
    }
    // Arbitrary-precision fallback for >36-digit inputs or `u128` multiplication overflow.
    round_to_increment_big(val_str.as_bytes(), step_str.as_bytes(), scale, mode, negative)
}

/// Extracts an ICU-style implicit rounding increment from `dfdl:textNumberPattern` subpatterns.
///
/// Per ICU `DecimalFormat` rules referenced by DFDL, any non-zero digit `'1'..='9'` in
/// the integer or fractional pattern specifies a rounding increment formed by keeping
/// all ASCII digit characters (stripping grouping commas, `#` placeholders, etc.).
/// For example, integer `"#,##0"` with fraction `"02#"` yields `Some("0.02")`.
///
/// # Arguments
/// - `int_pat`: Integer portion of the `textNumberPattern` (before `'.'`).
/// - `frac_pat`: Fractional portion of the `textNumberPattern` (after `'.'`).
///
/// # Returns
/// `Some(increment_string)` when at least one digit `'1'..='9'` is present, or `None`
/// when the pattern uses only `'0'` and `'#'` placeholders (standard decimal precision).
///
/// # Normative References
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
pub(crate) fn pattern_increment(int_pat: &str, frac_pat: &str) -> Option<String> {
    // Strip non-digit pattern symbols (such as `,` and `#`) while keeping `0`-`9`.
    let ip: String = int_pat.chars().filter(char::is_ascii_digit).collect();
    let fp: String = frac_pat.chars().filter(char::is_ascii_digit).collect();
    // Only patterns containing at least one digit `1`..=`9` imply a rounding increment.
    if !ip.bytes().chain(fp.bytes()).any(|b| (b'1'..=b'9').contains(&b)) {
        return None;
    }
    // Default an empty integer pattern (e.g. `".05"`) to `"0"` so `round_to_increment` parses it.
    Some(format!("{}.{}", if ip.is_empty() { "0" } else { &ip }, fp))
}

/// Unit tests covering rounding modes, carry propagation, increment rounding, and exponent expansion.
#[cfg(test)]
mod tests {
    use super::*;

    /// Test helper formatting `round_fraction` results as `"int.frac"`.
    ///
    /// # Arguments
    /// - `int`: Initial integer digits.
    /// - `frac`: Initial fractional digits.
    /// - `keep`: Fractional precision to keep.
    /// - `mode`: Rounding mode to test.
    /// - `neg`: Whether the conceptual value is negative.
    ///
    /// # Returns
    /// Combined `"int.frac"` string after in-place rounding.
    fn rf(int: &str, frac: &str, keep: usize, mode: Mode, neg: bool) -> String {
        let (mut i, mut f) = (int.to_string(), frac.to_string());
        round_fraction(&mut i, &mut f, keep, mode, neg);
        format!("{}.{}", i, f)
    }

    /// Verifies `RoundHalfEven` tie-breaking to the even neighbor across fractional and integer boundaries.
    #[test]
    fn half_even_ties_go_to_even_neighbour() {
        // Exact ties at 2 fractional digits: even digit `2` stays, odd digit `3` rounds to `4`.
        assert_eq!(rf("0", "125", 2, Mode::RoundHalfEven, false), "0.12");
        assert_eq!(rf("0", "135", 2, Mode::RoundHalfEven, false), "0.14");
        // Tie at 0 fractional digits (`keep == 0`) inspects `int`'s last digit (`5` is odd -> `1236`).
        assert_eq!(rf("1235", "5", 0, Mode::RoundHalfEven, false), "1236.");
        // Strictly above half (`0.9`) rounds up even when `int`'s last digit (`0`) is even.
        assert_eq!(rf("10", "9", 0, Mode::RoundHalfEven, false), "11.");
    }

    /// Verifies all rounding modes on an exact `.5` tie for positive and negative values.
    #[test]
    fn every_mode_on_positive_and_negative_ties() {
        // Arrange: test helper fixed at `2.5` rounded to `0` fractional digits.
        let r = |m, neg| rf("2", "5", 0, m, neg);
        // Assert: directed modes, half-up/half-down, and half-even behaviors on `2.5` / `-2.5`.
        assert_eq!(r(Mode::RoundDown, false), "2.");
        assert_eq!(r(Mode::RoundUp, false), "3.");
        assert_eq!(r(Mode::RoundCeiling, false), "3.");
        assert_eq!(r(Mode::RoundCeiling, true), "2.");
        assert_eq!(r(Mode::RoundFloor, true), "3.");
        assert_eq!(r(Mode::RoundFloor, false), "2.");
        assert_eq!(r(Mode::RoundHalfUp, false), "3.");
        assert_eq!(r(Mode::RoundHalfDown, false), "2.");
        assert_eq!(r(Mode::RoundHalfEven, false), "2.");
    }

    /// Verifies that rounding a string of all `'9'`s carries into a new leading `'1'` in `int`.
    #[test]
    fn carry_propagates_into_integer_part() {
        // `99.99` rounded to 1 fractional digit increments `99.9` -> `100.0`.
        assert_eq!(rf("99", "99", 1, Mode::RoundHalfUp, false), "100.0");
    }

    /// Verifies that discarding only trailing `'0'` digits never triggers `RoundUp` increment.
    #[test]
    fn exact_discard_is_not_rounded() {
        // Discarded suffix `"00"` is mathematically zero, so even `RoundUp` leaves `1.25` unchanged.
        assert_eq!(rf("1", "2500", 2, Mode::RoundUp, false), "1.25");
    }

    /// Verifies `round_to_increment` on valid increments as well as zero and malformed increments.
    #[test]
    fn increment_rounds_to_nearest_multiple() {
        // Arrange: bind default `RoundHalfEven` and positive sign.
        let r = |i, f, inc| round_to_increment(i, f, inc, Mode::RoundHalfEven, false);
        // Assert: valid multiples (sub-unit, exact match, integer carry) and `None` error cases.
        assert_eq!(r("0", "128", "0.02"), Some(("0".into(), "120".into())));
        assert_eq!(r("10", "9", "0.1"), Some(("10".into(), "9".into())));
        assert_eq!(r("8", "6", "1"), Some(("9".into(), "0".into())));
        assert_eq!(r("1", "0", "0"), None);
        assert_eq!(r("1", "0", "x"), None);
    }

    /// Verifies `pattern_increment` extracts ICU-style increments only when digits `1`-`9` appear.
    #[test]
    fn pattern_increment_from_nonzero_digits() {
        // Patterns with `'2'` extract `"0.02"` / `"0.020"`; all-zero/`'#'` patterns return `None`.
        assert_eq!(pattern_increment("#,##0", "02#").as_deref(), Some("0.02"));
        assert_eq!(pattern_increment("#,##0", "020").as_deref(), Some("0.020"));
        assert_eq!(pattern_increment("##0", "00#"), None);
    }

    /// Verifies `expand_exponent` and arbitrary-precision `round_to_increment_big` fallback.
    #[test]
    fn exponent_notation_expands_to_plain_digits() {
        // Assert positive/negative exponents, explicit `'+'`, `"NaN"`, and `MAX_EXPANDED_EXPONENT` guard.
        assert_eq!(expand_exponent("8.6E-3"), "0.0086");
        assert_eq!(expand_exponent("-8.6E-3"), "-0.0086");
        assert_eq!(expand_exponent("-1.0E7"), "-10000000");
        assert_eq!(expand_exponent("+1.5E3"), "1500");
        assert_eq!(expand_exponent("1.5E3"), "1500");
        assert_eq!(expand_exponent("1.2345E2"), "123.45");
        assert_eq!(expand_exponent("NaN"), "NaN");
        assert_eq!(expand_exponent("1E999999"), "1E999999");
        // Assert scientific-notation increment (`1E-5` -> `0.00001`).
        assert_eq!(
            round_to_increment("0", "000123", "1E-5", Mode::RoundHalfEven, false),
            Some(("0".into(), "000120".into()))
        );
        // Arrange & Assert: 40-digit integer exceeds `MAX_INCREMENT_DIGITS` (36) and exercises
        // `round_to_increment_big` end-to-end.
        let big_int = "1234567890123456789012345678901234567890";
        assert_eq!(
            round_to_increment(big_int, "6", "1", Mode::RoundHalfEven, false),
            Some(("1234567890123456789012345678901234567891".into(), "0".into()))
        );
    }

    /// Verifies `NumberRounding::from_text_format` ignores mode/increment unless `explicit` is set.
    #[test]
    fn explicit_rounding_only_when_requested() {
        // Arrange: plan with non-default mode/increment but `text_number_rounding_explicit = false`.
        let mut tf = crate::schema::semantic::TextFormatPlan {
            text_number_rounding_mode: Mode::RoundDown,
            text_number_rounding_increment: Some(alloc::boxed::Box::from("0.5")),
            ..Default::default()
        };
        // Assert: falls back to `RoundHalfEven` while `explicit` is false.
        assert_eq!(NumberRounding::from_text_format(Some(&tf)).mode, Mode::RoundHalfEven);
        // Act: enable `text_number_rounding_explicit` and re-derive `NumberRounding`.
        tf.text_number_rounding_explicit = true;
        let r = NumberRounding::from_text_format(Some(&tf));
        // Assert: explicit mode and increment are now surfaced.
        assert_eq!((r.mode, r.increment), (Mode::RoundDown, Some("0.5")));
    }
}
