//! Decimal-string rounding for text-number formatting (DFDL §13.7.1.4).
//!
//! DFDL delegates `textNumberPattern` formatting to ICU `DecimalFormat`, whose default
//! is `ROUND_HALF_EVEN` (never truncation) and which supports a rounding increment
//! (explicit via `dfdl:textNumberRoundingIncrement`, or implied by non-zero digits
//! `1`-`9` in the pattern, e.g. `0.02#`). Values are handled as exact decimal digit
//! strings so no binary floating-point error is introduced.
//!
//! Normative reference: [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165).

extern crate alloc;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cmp::Ordering;

use crate::schema::ir::{ResolvedProperties, TextNumberRoundingMode as Mode};

/// Largest decimal exponent magnitude expanded to plain digits (memory guard).
const MAX_EXPANDED_EXPONENT: i64 = 1000;
/// Largest digit count handled by the exact increment arithmetic (`u128` holds 38 digits).
const MAX_INCREMENT_DIGITS: usize = 36;

/// Rounding configuration for one formatting operation.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct NumberRounding<'a> {
    /// Whether `dfdl:textNumberRounding` is `"explicit"` (`false` means `"pattern"`).
    pub explicit: bool,
    /// Rounding mode applied to discarded digits.
    pub mode: Mode,
    /// Explicit rounding increment (decimal string), if any.
    pub increment: Option<&'a str>,
}

impl<'a> NumberRounding<'a> {
    /// Derives the configuration from resolved properties: mode and increment apply only
    /// when `textNumberRounding="explicit"`, otherwise ICU's half-even default is used.
    pub(crate) fn from_props(p: &'a ResolvedProperties) -> Self {
        if p.text_number_rounding_explicit() {
            Self {
                explicit: true,
                mode: p.text_number_rounding_mode(),
                increment: p.text_number_rounding_increment(),
            }
        } else {
            Self::default()
        }
    }
}

/// Expands an `E`-notation decimal string (`"-8.6E-200"`) to plain digits; other input
/// (including NaN/INF and absurd exponents) is returned unchanged.
pub(crate) fn expand_exponent(raw: &str) -> String {
    let trimmed = raw.trim();
    let (neg, unsigned) = if let Some(rest) = trimmed.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = trimmed.strip_prefix('+') {
        (false, rest)
    } else {
        (false, trimmed)
    };
    let Some(e_idx) = unsigned.find(['E', 'e']) else {
        return raw.to_string();
    };
    let (mantissa, exp_str) = unsigned.split_at(e_idx);
    let Ok(exp) = exp_str.get(1..).unwrap_or("").parse::<i64>() else {
        return raw.to_string();
    };
    let (m_int, m_frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits_ok = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if (m_int.is_empty() && m_frac.is_empty())
        || exp.abs() > MAX_EXPANDED_EXPONENT
        || !digits_ok(m_int)
        || !digits_ok(m_frac)
    {
        return raw.to_string();
    }
    let all = format!("{}{}", m_int, m_frac);
    let point = (m_int.len() as i64).saturating_add(exp);
    let expanded = if point <= 0 {
        format!("0.{}{}", "0".repeat(point.unsigned_abs() as usize), all)
    } else if point as usize >= all.len() {
        format!("{}{}", all, "0".repeat((point as usize).saturating_sub(all.len())))
    } else {
        let (i, f) = all.split_at(point as usize);
        format!("{}.{}", i, f)
    };
    if neg {
        format!("-{}", expanded)
    } else {
        expanded
    }
}

/// Expands a normalized `E`-notation decimal string with an explicit maximum expanded digit limit.
/// All-zero mantissas (`0E999999`) collapse cleanly to `"0"`; overflows return `None`.
pub(crate) fn expand_exponent_checked(raw: &str, max_digits: usize) -> Option<String> {
    let trimmed = raw.trim();
    let (neg, unsigned) = if let Some(rest) = trimmed.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = trimmed.strip_prefix('+') {
        (false, rest)
    } else {
        (false, trimmed)
    };
    let Some(e_idx) = unsigned.find(['E', 'e']) else {
        return Some(raw.to_string());
    };
    let (mantissa, exp_part) = unsigned.split_at(e_idx);
    let exp = exp_part.get(1..)?.parse::<i64>().ok()?;
    let (m_int, m_frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits_ok = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if (m_int.is_empty() && m_frac.is_empty()) || !digits_ok(m_int) || !digits_ok(m_frac) {
        return None;
    }
    let all = format!("{}{}", m_int, m_frac);
    let Some(first_nz) = all.bytes().position(|b| b != b'0') else {
        return Some(String::from("0"));
    };
    let last_nz = all.bytes().rposition(|b| b != b'0').unwrap_or(first_nz);
    let sig = all.get(first_nz..=last_nz)?;
    let point = (m_int.len() as i128)
        .saturating_sub(first_nz as i128)
        .saturating_add(exp as i128);
    let expanded = if point <= 0 {
        let zeros = point.unsigned_abs();
        let total = zeros.checked_add(sig.len() as u128)?;
        if total > max_digits as u128 {
            return None;
        }
        format!("0.{}{}", "0".repeat(zeros as usize), sig)
    } else if (point as u128) >= sig.len() as u128 {
        if point as u128 > max_digits as u128 {
            return None;
        }
        let zeros = (point as usize).saturating_sub(sig.len());
        format!("{}{}", sig, "0".repeat(zeros))
    } else {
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

/// Decides whether a truncated magnitude must be incremented by one unit in the last
/// kept place. `half` compares the discarded part against exactly one half.
fn should_round_up(mode: Mode, negative: bool, half: Ordering, last_odd: bool) -> bool {
    match mode {
        Mode::RoundDown => false,
        Mode::RoundUp => true,
        Mode::RoundCeiling => !negative,
        Mode::RoundFloor => negative,
        Mode::RoundHalfUp => half != Ordering::Less,
        Mode::RoundHalfDown => half == Ordering::Greater,
        // `RoundUnnecessary` is policed by the caller; fall back to the ICU default.
        Mode::RoundHalfEven | Mode::RoundUnnecessary => match half {
            Ordering::Greater => true,
            Ordering::Equal => last_odd,
            Ordering::Less => false,
        },
    }
}

/// Adds one unit in the last place of `int.frac`, propagating the carry.
fn add_ulp(int: &mut String, frac: &mut String) {
    let int_len = int.len();
    let mut digits: Vec<u8> = int.bytes().chain(frac.bytes()).collect();
    let mut carry = true;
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
    if carry {
        new_int.push('1');
    }
    new_int.extend(i_digits.iter().map(|b| *b as char));
    *int = new_int;
    *frac = f_digits.iter().map(|b| *b as char).collect();
}

/// Rounds `int.frac` (an unsigned magnitude) to `keep` fractional digits using `mode`.
pub(crate) fn round_fraction(
    int: &mut String,
    frac: &mut String,
    keep: usize,
    mode: Mode,
    negative: bool,
) {
    if frac.len() <= keep {
        return;
    }
    let discarded = frac.split_off(keep);
    let first = discarded.bytes().next().unwrap_or(b'0');
    let rest_nonzero = discarded.bytes().skip(1).any(|b| b != b'0');
    if first == b'0' && !rest_nonzero {
        return; // discarded digits were all zero: exact
    }
    let half = if first > b'5' || (first == b'5' && rest_nonzero) {
        Ordering::Greater
    } else if first == b'5' {
        Ordering::Equal
    } else {
        Ordering::Less
    };
    let last_odd = frac
        .bytes()
        .last()
        .or_else(|| int.bytes().last())
        .is_some_and(|b| b.wrapping_sub(b'0') % 2 == 1);
    if should_round_up(mode, negative, half, last_odd) {
        add_ulp(int, frac);
    }
}

fn cmp_big_digits(a: &[u8], b: &[u8]) -> Ordering {
    let a = a.iter().position(|&d| d != b'0').map_or(&[][..], |p| a.get(p..).unwrap_or(&[]));
    let b = b.iter().position(|&d| d != b'0').map_or(&[][..], |p| b.get(p..).unwrap_or(&[]));
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

fn sub_big_digits(a: &[u8], b: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(a.len());
    let mut borrow: u8 = 0;
    let mut i = a.len();
    let mut j = b.len();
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
            borrow = 1;
            da.saturating_add(10).saturating_sub(sub)
        };
        out.push(b'0'.saturating_add(diff));
    }
    out.reverse();
    let first_nz = out.iter().position(|&d| d != b'0').unwrap_or(out.len());
    out.drain(..first_nz);
    out
}

fn round_to_increment_big(
    val_digits: &[u8],
    step_digits: &[u8],
    scale: usize,
    mode: Mode,
    negative: bool,
) -> Option<(String, String)> {
    let step_trimmed = step_digits
        .iter()
        .position(|&d| d != b'0')
        .map(|p| step_digits.get(p..).unwrap_or(&[]))?;
    if step_trimmed.is_empty() {
        return None;
    }
    let mut q: Vec<u8> = Vec::with_capacity(val_digits.len());
    let mut rem: Vec<u8> = Vec::new();
    for &d in val_digits {
        if !(rem.is_empty() && d == b'0') {
            rem.push(d);
        }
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
    if !rem.is_empty() {
        // Compare `2 * rem` vs `step_trimmed` as `rem` vs `step_trimmed - rem`.
        let step_minus_rem = sub_big_digits(step_trimmed, &rem);
        let half = cmp_big_digits(&rem, &step_minus_rem);
        let last_odd = q.last().is_some_and(|&d| d.saturating_sub(b'0') % 2 == 1);
        if should_round_up(mode, negative, half, last_odd) {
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
    let (i, f) = digits.split_at(digits.len().saturating_sub(scale));
    let i = i.trim_start_matches('0');
    Some((
        if i.is_empty() { "0".to_string() } else { i.to_string() },
        f.to_string(),
    ))
}

/// Rounds `int.frac` to the nearest multiple of `inc` (e.g. `"0.02"` or `"1E-5"`) using `mode`.
/// Returns `None` when the increment is invalid or zero.
pub(crate) fn round_to_increment(
    int: &str,
    frac: &str,
    inc: &str,
    mode: Mode,
    negative: bool,
) -> Option<(String, String)> {
    let inc_expanded = expand_exponent(inc.trim());
    let inc_norm = inc_expanded.strip_prefix('+').unwrap_or(inc_expanded.as_str());
    let (inc_int, inc_frac) = inc_norm.split_once('.').unwrap_or((inc_norm, ""));
    let is_digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if !is_digits(int)
        || !is_digits(frac)
        || !is_digits(inc_int)
        || !is_digits(inc_frac)
        || (inc_int.is_empty() && inc_frac.is_empty())
    {
        return None;
    }
    let scale = frac.len().max(inc_frac.len());
    let scaled_str = |i: &str, f: &str| -> String {
        let mut s = format!("{}{}", i, f);
        s.push_str(&"0".repeat(scale.saturating_sub(f.len())));
        s
    };
    let val_str = scaled_str(int, frac);
    let step_str = scaled_str(inc_int, inc_frac);
    if step_str.bytes().all(|b| b == b'0') {
        return None;
    }
    if int.len().max(inc_int.len()).saturating_add(scale) <= MAX_INCREMENT_DIGITS {
        if let (Ok(value), Ok(step)) = (val_str.parse::<u128>(), step_str.parse::<u128>()) {
            let mut q = value.checked_div(step)?;
            let r = value.checked_rem(step)?;
            if r != 0 {
                // Compare 2 * r against step without overflowing u128.
                let half = r.cmp(&(step.saturating_sub(r)));
                let last_odd = q % 2 == 1;
                if should_round_up(mode, negative, half, last_odd) {
                    if let Some(next_q) = q.checked_add(1) {
                        q = next_q;
                    } else {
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
    round_to_increment_big(val_str.as_bytes(), step_str.as_bytes(), scale, mode, negative)
}

/// ICU derives a rounding increment from digits `1`-`9` in the pattern (`0.02#` => `0.02`).
pub(crate) fn pattern_increment(int_pat: &str, frac_pat: &str) -> Option<String> {
    let ip: String = int_pat.chars().filter(char::is_ascii_digit).collect();
    let fp: String = frac_pat.chars().filter(char::is_ascii_digit).collect();
    if !ip.bytes().chain(fp.bytes()).any(|b| (b'1'..=b'9').contains(&b)) {
        return None;
    }
    Some(format!("{}.{}", if ip.is_empty() { "0" } else { &ip }, fp))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rf(int: &str, frac: &str, keep: usize, mode: Mode, neg: bool) -> String {
        let (mut i, mut f) = (int.to_string(), frac.to_string());
        round_fraction(&mut i, &mut f, keep, mode, neg);
        format!("{}.{}", i, f)
    }

    #[test]
    fn half_even_ties_go_to_even_neighbour() {
        assert_eq!(rf("0", "125", 2, Mode::RoundHalfEven, false), "0.12");
        assert_eq!(rf("0", "135", 2, Mode::RoundHalfEven, false), "0.14");
        assert_eq!(rf("1235", "5", 0, Mode::RoundHalfEven, false), "1236.");
        assert_eq!(rf("10", "9", 0, Mode::RoundHalfEven, false), "11.");
    }

    #[test]
    fn every_mode_on_positive_and_negative_ties() {
        let r = |m, neg| rf("2", "5", 0, m, neg);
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

    #[test]
    fn carry_propagates_into_integer_part() {
        assert_eq!(rf("99", "99", 1, Mode::RoundHalfUp, false), "100.0");
    }

    #[test]
    fn exact_discard_is_not_rounded() {
        assert_eq!(rf("1", "2500", 2, Mode::RoundUp, false), "1.25");
    }

    #[test]
    fn increment_rounds_to_nearest_multiple() {
        let r = |i, f, inc| round_to_increment(i, f, inc, Mode::RoundHalfEven, false);
        assert_eq!(r("0", "128", "0.02"), Some(("0".into(), "120".into())));
        assert_eq!(r("10", "9", "0.1"), Some(("10".into(), "9".into())));
        assert_eq!(r("8", "6", "1"), Some(("9".into(), "0".into())));
        assert_eq!(r("1", "0", "0"), None);
        assert_eq!(r("1", "0", "x"), None);
    }

    #[test]
    fn pattern_increment_from_nonzero_digits() {
        assert_eq!(pattern_increment("#,##0", "02#").as_deref(), Some("0.02"));
        assert_eq!(pattern_increment("#,##0", "020").as_deref(), Some("0.020"));
        assert_eq!(pattern_increment("##0", "00#"), None);
    }

    #[test]
    fn exponent_notation_expands_to_plain_digits() {
        assert_eq!(expand_exponent("8.6E-3"), "0.0086");
        assert_eq!(expand_exponent("-8.6E-3"), "-0.0086");
        assert_eq!(expand_exponent("-1.0E7"), "-10000000");
        assert_eq!(expand_exponent("+1.5E3"), "1500");
        assert_eq!(expand_exponent("1.5E3"), "1500");
        assert_eq!(expand_exponent("1.2345E2"), "123.45");
        assert_eq!(expand_exponent("NaN"), "NaN");
        assert_eq!(expand_exponent("1E999999"), "1E999999");
        assert_eq!(
            round_to_increment("0", "000123", "1E-5", Mode::RoundHalfEven, false),
            Some(("0".into(), "000120".into()))
        );
        let big_int = "1234567890123456789012345678901234567890";
        assert_eq!(
            round_to_increment(big_int, "6", "1", Mode::RoundHalfEven, false),
            Some(("1234567890123456789012345678901234567891".into(), "0".into()))
        );
    }

    #[test]
    fn explicit_rounding_only_when_requested() {
        let mut p = ResolvedProperties::default();
        {
            let ex = p.text_number_extras_mut();
            ex.text_number_rounding_mode = Mode::RoundDown;
            ex.text_number_rounding_increment = Some("0.5".to_string());
        }
        assert_eq!(NumberRounding::from_props(&p).mode, Mode::RoundHalfEven);
        p.text_number_extras_mut().text_number_rounding_explicit = true;
        let r = NumberRounding::from_props(&p);
        assert_eq!((r.mode, r.increment), (Mode::RoundDown, Some("0.5")));
    }
}
