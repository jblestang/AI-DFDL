//! Direction-agnostic text number separator and formatting helpers (DFDL §13.6-13.7).
//!
//! Normative reference: [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165), [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166), [Unicode LDML Numbers](https://unicode.org/reports/tr35/tr35-numbers.html).

extern crate alloc;
use alloc::string::String;

use super::pattern::scale_decimal_str_pow10;
use super::{format_grouped_integer, resolve_compiled_pattern, PatternPadPos};
/// Returns effective decimal separator (`""` when omitted under `grouping_sep == "."`).
#[inline]
pub(crate) fn effective_decimal_sep<'a>(decimal_sep: &'a str, grouping_sep: &str) -> &'a str {
    if decimal_sep.is_empty() || (decimal_sep == "." && grouping_sep == ".") {
        ""
    } else {
        decimal_sep
    }
}

/// Returns the first decimal separator alternative for text number unparsing (DFDL §13.6).
pub(crate) fn first_decimal_sep(decimal_sep: &str) -> alloc::borrow::Cow<'_, str> {
    if decimal_sep.is_empty()
        || decimal_sep.chars().count() == 1
        || !decimal_sep.contains(char::is_whitespace)
    {
        alloc::borrow::Cow::Borrowed(decimal_sep)
    } else {
        let first = decimal_sep.split_whitespace().next().unwrap_or("");
        alloc::borrow::Cow::Owned(crate::expr::properties::decode_dfdl_character_entities(first))
    }
}

/// Finds the earliest matching decimal separator alternative `(byte_idx, byte_len)` in `haystack`.
pub(crate) fn find_decimal_sep_in(haystack: &str, decimal_sep: &str) -> Option<(usize, usize)> {
    if decimal_sep.is_empty() {
        return None;
    }
    if decimal_sep.chars().count() == 1 || !decimal_sep.contains(char::is_whitespace) {
        return haystack.find(decimal_sep).map(|idx| (idx, decimal_sep.len()));
    }
    let mut best: Option<(usize, usize)> = None;
    for tok in decimal_sep.split_whitespace() {
        let dec = crate::expr::properties::decode_dfdl_character_entities(tok);
        if !dec.is_empty() {
            if let Some(idx) = haystack.find(dec.as_str()) {
                if best.is_none_or(|(b_idx, _)| idx < b_idx) {
                    best = Some((idx, dec.len()));
                }
            }
        }
    }
    best
}

/// Returns `true` when `decimal_sep` (single token or space-separated list) includes `needle`.
pub(crate) fn decimal_sep_contains(decimal_sep: &str, needle: &str) -> bool {
    if decimal_sep.is_empty() {
        return false;
    }
    if decimal_sep.chars().count() == 1 || !decimal_sep.contains(char::is_whitespace) {
        return decimal_sep == needle;
    }
    decimal_sep
        .split_whitespace()
        .any(|tok| crate::expr::properties::decode_dfdl_character_entities(tok) == needle)
}



/// Returns true if a numeric DfdlValue represents exact 0 without `f64` underflow.
pub(crate) fn is_numeric_zero(val: &crate::infoset::DfdlValue) -> bool {
    use crate::infoset::DfdlValue;
    match val {
        DfdlValue::Float(f) => *f == 0.0,
        DfdlValue::Double(d) => *d == 0.0,
        DfdlValue::Decimal(s) | DfdlValue::String(s) => {
            let trimmed = s.trim();
            let unsigned = trimmed
                .strip_prefix('-')
                .or_else(|| trimmed.strip_prefix('+'))
                .unwrap_or(trimmed);
            let mantissa = unsigned.split(['E', 'e']).next().unwrap_or("");
            let mut saw_digit = false;
            let mut saw_dot = false;
            for b in mantissa.bytes() {
                if b == b'0' {
                    saw_digit = true;
                } else if b == b'.' && !saw_dot {
                    saw_dot = true;
                } else {
                    return false;
                }
            }
            saw_digit
        }
        DfdlValue::Byte(b) => *b == 0,
        DfdlValue::Short(s) => *s == 0,
        DfdlValue::Int(i) => *i == 0,
        DfdlValue::Long(l) => *l == 0,
        DfdlValue::UnsignedByte(b) => *b == 0,
        DfdlValue::UnsignedShort(s) => *s == 0,
        DfdlValue::UnsignedInt(i) => *i == 0,
        DfdlValue::UnsignedLong(l) => *l == 0,
        _ => false,
    }
}

/// Formats a numeric `DfdlValue` according to DFDL §13.7 text number formatting rules,
/// ICU DecimalFormat pattern, custom decimal and grouping separators, and exponent representations.
pub(crate) fn format_text_number(
    val: &crate::infoset::DfdlValue,
    pattern: Option<&str>,
    decimal_sep: &str,
    grouping_sep: &str,
    exponent_rep: Option<&str>,
    rounding: crate::kernel::shared::rounding::NumberRounding<'_>,
) -> String {
    format_text_number_with_compiled(
        val,
        pattern,
        None,
        decimal_sep,
        grouping_sep,
        exponent_rep,
        rounding,
    )
}

pub(crate) fn format_text_number_with_compiled(
    val: &crate::infoset::DfdlValue,
    pattern: Option<&str>,
    compiled_pattern: Option<&crate::schema::semantic::CompiledNumberPattern>,
    decimal_sep: &str,
    grouping_sep: &str,
    exponent_rep: Option<&str>,
    rounding: crate::kernel::shared::rounding::NumberRounding<'_>,
) -> String {
    use crate::kernel::shared::rounding::{expand_exponent, pattern_increment, round_fraction, round_to_increment};
    use alloc::string::ToString;
    let eff_dec_sep_owned = first_decimal_sep(effective_decimal_sep(decimal_sep, grouping_sep));
    let decimal_sep = eff_dec_sep_owned.as_ref();
    let compiled_cow = resolve_compiled_pattern(pattern.filter(|p| !p.is_empty()), compiled_pattern);
    let Some(c_pat) = compiled_cow.as_deref() else {
            let raw_fmt = alloc::format!("{}", val);
            let mut raw_owned: Option<String> = None;
            if rounding.explicit {
                if let Some(inc) = rounding.increment {
                    let expanded = expand_exponent(raw_fmt.trim());
                    let exp_trim = expanded.trim();
                    let (is_neg, unsigned_raw) = if let Some(r) = exp_trim.strip_prefix('-') {
                        (true, r)
                    } else if let Some(r) = exp_trim.strip_prefix('+') {
                        (false, r)
                    } else {
                        (false, exp_trim)
                    };
                    let (raw_i, raw_f) = unsigned_raw.split_once('.').unwrap_or((unsigned_raw, ""));
                    if !raw_i.is_empty()
                        && raw_i.bytes().all(|b| b.is_ascii_digit())
                        && raw_f.bytes().all(|b| b.is_ascii_digit())
                    {
                        if let Some((ri, rf)) =
                            round_to_increment(raw_i, raw_f, inc, rounding.mode, is_neg)
                        {
                            let rf_trim = rf.trim_end_matches('0');
                            let rounded_is_zero = ri == "0" && rf_trim.is_empty();
                            let orig_is_zero = raw_i.bytes().all(|b| b == b'0')
                                && raw_f.bytes().all(|b| b == b'0');
                            let is_ieee = matches!(
                                val,
                                crate::infoset::DfdlValue::Float(_)
                                    | crate::infoset::DfdlValue::Double(_)
                            );
                            let keep_neg =
                                is_neg && (!rounded_is_zero || (is_ieee && orig_is_zero));
                            let sign = if keep_neg { "-" } else { "" };
                            let formatted = if rf_trim.is_empty() {
                                alloc::format!("{}{}", sign, ri)
                            } else {
                                alloc::format!("{}{}.{}", sign, ri, rf_trim)
                            };
                            raw_owned = Some(formatted);
                        }
                    }
                }
            }
            let raw = raw_owned.as_deref().unwrap_or(raw_fmt.as_str()).trim();
            let unsigned = raw.strip_prefix('+').unwrap_or(raw);
            let (mant, exp_opt) = if let Some((m, e)) = unsigned.split_once(['E', 'e']) {
                (m, Some(e))
            } else {
                (unsigned, None)
            };
            let mant_sep = if !decimal_sep.is_empty() && decimal_sep != "." && mant.contains('.') {
                mant.replace('.', decimal_sep)
            } else {
                String::from(mant)
            };
            if let Some(exp_tail) = exp_opt {
                let rep = exponent_rep.unwrap_or("E");
                if rep.is_empty() && !exp_tail.starts_with(['+', '-']) {
                    return alloc::format!("{}+{}", mant_sep, exp_tail);
                }
                return alloc::format!("{}{}{}", mant_sep, rep, exp_tail);
            }
            return mant_sep;
    };

    let raw_val_str = expand_exponent(&alloc::format!("{}", val));
    let raw_trimmed = raw_val_str.trim();
    let (is_negative, unsigned_str) = if let Some(stripped) = raw_trimmed.strip_prefix('-') {
        (true, stripped)
    } else if let Some(stripped) = raw_trimmed.strip_prefix('+') {
        (false, stripped)
    } else {
        (false, raw_trimmed)
    };

    let (orig_int_part, orig_frac_part) = match unsigned_str.split_once('.') {
        Some((i, f)) => (i, f),
        None => (unsigned_str, ""),
    };
    let orig_is_zero =
        orig_int_part.bytes().all(|b| b == b'0') && orig_frac_part.bytes().all(|b| b == b'0');

    // Subpattern selection per DFDL §13.7.1 / ICU DecimalFormat:
    // Positive subpattern supplies the numeric body; negative subpattern (when non-empty)
    // supplies only its prefix, suffix, and optional pad position.
    let body = c_pat.positive.body.as_str();
    let scale_pow10 = c_pat.scale_pow10;
    let scaled_unsigned_owned = if scale_pow10 > 0 {
        Some(scale_decimal_str_pow10(unsigned_str, scale_pow10))
    } else {
        None
    };
    let effective_unsigned = scaled_unsigned_owned.as_deref().unwrap_or(unsigned_str);
    let (raw_int_part, raw_frac_part) = match effective_unsigned.split_once('.') {
        Some((i, f)) => (i, f),
        None => (effective_unsigned, ""),
    };
    let trimmed_int = raw_int_part.trim_start_matches('0');
    let mut int_part = if trimmed_int.is_empty() {
        String::from("0")
    } else {
        trimmed_int.to_string()
    };
    let mut frac_part = raw_frac_part.to_string();

    let formatted_body = if body.contains('@') {
        let (mant_pat, exp_pat_opt) = body.split_once('E').unwrap_or((body, ""));
        let min_sig = mant_pat.chars().filter(|&c| c == '@').count().max(1);
        let max_sig = mant_pat
            .chars()
            .filter(|&c| c == '@' || c == '#')
            .count()
            .max(min_sig);
        if rounding.explicit {
            if let Some(inc) = rounding.increment {
                if let Some((i, f)) =
                    round_to_increment(&int_part, &frac_part, inc, rounding.mode, is_negative)
                {
                    int_part = i;
                    frac_part = f;
                }
            }
        }
        let all_digits = alloc::format!("{}{}", int_part, frac_part);
        let first_nz = all_digits.bytes().position(|b| b != b'0');
        match first_nz {
            None => {
                let mut zero_body = String::from("0");
                if min_sig > 1 {
                    zero_body.push_str(decimal_sep);
                    for _ in 0..min_sig.saturating_sub(1) {
                        zero_body.push('0');
                    }
                }
                if !exp_pat_opt.is_empty() || body.contains('E') {
                    let exp_rep_str = exponent_rep.unwrap_or("E");
                    let show_plus = exp_pat_opt.starts_with('+') || exp_rep_str.is_empty();
                    let min_exp_digits = exp_pat_opt.chars().filter(|c| *c == '0').count().max(1);
                    zero_body.push_str(exp_rep_str);
                    if show_plus {
                        zero_body.push('+');
                    }
                    for _ in 0..min_exp_digits {
                        zero_body.push('0');
                    }
                }
                zero_body
            }
            Some(lead) => {
                let mut raw_exp = (int_part.len() as i64)
                    .saturating_sub(lead as i64)
                    .saturating_sub(1);
                let sig = all_digits.get(lead..).unwrap_or("");
                let mut sig_head: String = sig.chars().take(max_sig).collect();
                while sig_head.len() < max_sig {
                    sig_head.push('0');
                }
                let mut sig_tail: String = sig.chars().skip(max_sig).collect();
                round_fraction(&mut sig_head, &mut sig_tail, 0, rounding.mode, is_negative);
                if sig_head.len() > max_sig {
                    sig_head.pop();
                    raw_exp = raw_exp.saturating_add(1);
                }
                while sig_head.len() > min_sig && sig_head.ends_with('0') {
                    sig_head.pop();
                }
                while sig_head.len() < min_sig {
                    sig_head.push('0');
                }
                if body.contains('E') {
                    let exp_rep_str = exponent_rep.unwrap_or("E");
                    let show_plus = exp_pat_opt.starts_with('+') || exp_rep_str.is_empty();
                    let min_exp_digits = exp_pat_opt.chars().filter(|c| *c == '0').count().max(1);
                    let mut out = String::from(sig_head.get(..1).unwrap_or("0"));
                    let rest = sig_head.get(1..).unwrap_or("");
                    if !rest.is_empty() {
                        out.push_str(decimal_sep);
                        out.push_str(rest);
                    }
                    let exp_sign = if raw_exp < 0 {
                        "-"
                    } else if show_plus {
                        "+"
                    } else {
                        ""
                    };
                    alloc::format!(
                        "{}{}{}{:0>width$}",
                        out,
                        exp_rep_str,
                        exp_sign,
                        raw_exp.abs(),
                        width = min_exp_digits
                    )
                } else if raw_exp < 0 {
                    let zeros = raw_exp.abs().saturating_sub(1) as usize;
                    let mut out = String::from("0");
                    out.push_str(decimal_sep);
                    for _ in 0..zeros {
                        out.push('0');
                    }
                    out.push_str(&sig_head);
                    out
                } else {
                    let int_count = (raw_exp as usize).saturating_add(1);
                    if int_count >= sig_head.len() {
                        let mut full_int = sig_head;
                        for _ in 0..int_count.saturating_sub(full_int.len()) {
                            full_int.push('0');
                        }
                        format_grouped_integer(full_int, body, grouping_sep)
                    } else {
                        let (hi, lo) = sig_head.split_at(int_count);
                        let grouped = format_grouped_integer(hi.to_string(), body, grouping_sep);
                        alloc::format!("{}{}{}", grouped, decimal_sep, lo)
                    }
                }
            }
        }
    } else if let Some(e_idx) = body.find('E') {
        let mantissa_pat = body.get(..e_idx).unwrap_or("");
        let exp_pat = body.get(e_idx.saturating_add(1)..).unwrap_or("");
        let exp_rep_str = exponent_rep.unwrap_or("E");
        let show_plus = exp_pat.starts_with('+') || exp_rep_str.is_empty();
        let min_exp_digits = exp_pat.chars().filter(|c| *c == '0').count().max(1);

        let (mantissa_int_pat, mantissa_frac_pat) = match mantissa_pat.split_once('.') {
            Some((i, f)) => (i, Some(f)),
            None => (mantissa_pat, None),
        };
        let int_digits_min = mantissa_int_pat.chars().filter(char::is_ascii_digit).count();
        let raw_max_int = mantissa_int_pat
            .chars()
            .filter(|c| c.is_ascii_digit() || *c == '#')
            .count();
        let min_frac = mantissa_frac_pat
            .map(|f| f.chars().filter(char::is_ascii_digit).count())
            .unwrap_or(0);
        let max_frac = mantissa_frac_pat
            .map(|f| f.chars().filter(|c| c.is_ascii_digit() || *c == '#').count())
            .unwrap_or(0);
        let allow_zero_int_sci =
            int_digits_min == 0 && raw_max_int == 0 && (min_frac > 0 || max_frac > 0);
        let min_int = if allow_zero_int_sci {
            0
        } else {
            int_digits_min.max(1)
        };
        let max_int = if allow_zero_int_sci {
            0
        } else {
            raw_max_int.max(min_int)
        };

        let zero_int_digits = if allow_zero_int_sci {
            if min_frac > 0 { 0 } else { 1 }
        } else {
            min_int
        };

        // Check if value is 0
        if int_part.chars().all(|c| c == '0') && frac_part.chars().all(|c| c == '0') {
            let frac_str = if min_frac > 0 {
                let mut f = String::with_capacity(min_frac.saturating_add(decimal_sep.len()));
                f.push_str(decimal_sep);
                for _ in 0..min_frac {
                    f.push('0');
                }
                f
            } else if mantissa_frac_pat == Some("") {
                String::from(decimal_sep)
            } else {
                String::new()
            };
            let plus_str = if show_plus { "+" } else { "" };
            let mut exp_str = String::with_capacity(min_exp_digits.saturating_add(exp_rep_str.len()).saturating_add(1));
            exp_str.push_str(exp_rep_str);
            exp_str.push_str(plus_str);
            for _ in 0..min_exp_digits {
                exp_str.push('0');
            }
            alloc::format!("{}{}{}", "0".repeat(zero_int_digits), frac_str, exp_str)
        } else {
            let all_digits = alloc::format!("{}{}", int_part, frac_part);
            let lead = all_digits.bytes().take_while(|b| *b == b'0').count();
            let sig = all_digits.get(lead..).unwrap_or("");

            // Decimal exponent of the first significant digit (negative for values < 1).
            let raw_exp = (int_part.len() as i64).saturating_sub(lead as i64).saturating_sub(1);
            let (mut effective_exp, num_int_digits) = if allow_zero_int_sci {
                (raw_exp.saturating_add(1), 0)
            } else if max_int > min_int {
                let step = max_int as i64;
                let rem = raw_exp.rem_euclid(step);
                (raw_exp.saturating_sub(rem), (1i64.saturating_add(rem)) as usize)
            } else {
                (raw_exp.saturating_sub((min_int as i64).saturating_sub(1)), min_int)
            };

            let mut m_int: String = sig.chars().take(num_int_digits).collect();
            while m_int.len() < num_int_digits {
                m_int.push('0');
            }
            let mut m_frac: String = sig.chars().skip(num_int_digits).collect();

            let increment = if rounding.explicit {
                rounding.increment.map(String::from)
            } else {
                pattern_increment(mantissa_int_pat, mantissa_frac_pat.unwrap_or(""))
            };
            let applied_inc = if let Some((i, f)) = increment
                .as_deref()
                .and_then(|inc| round_to_increment(&m_int, &m_frac, inc, rounding.mode, is_negative))
            {
                m_int = i;
                m_frac = f;
                // round_to_increment normalizes an empty integer part to "0"; when max_int == 0
                // (e.g. ".05E0"), clear "0" so only a genuine carry (e.g. "1") enters the shift loop.
                if allow_zero_int_sci && m_int == "0" {
                    m_int.clear();
                }
                true
            } else {
                false
            };
            if !applied_inc || m_frac.len() > max_frac {
                round_fraction(&mut m_int, &mut m_frac, max_frac, rounding.mode, is_negative);
            }
            // Rounding carried past max_int digits: shift excess digits back into mantissa fraction.
            while m_int.len() > max_int {
                let shift = if max_int == 0 {
                    m_int.len()
                } else if max_int > min_int {
                    max_int
                } else {
                    m_int.len().saturating_sub(max_int)
                };
                effective_exp = effective_exp.saturating_add(shift as i64);
                let split_at = m_int.len().saturating_sub(shift);
                let mut new_frac = String::from(m_int.get(split_at..).unwrap_or(""));
                new_frac.push_str(&m_frac);
                m_int = String::from(m_int.get(..split_at).unwrap_or(""));
                m_frac = new_frac;
                round_fraction(&mut m_int, &mut m_frac, max_frac, rounding.mode, is_negative);
            }
            if max_int == min_int {
                while m_int.len() < min_int {
                    m_int.insert(0, '0');
                }
            }

            let mut rounded_frac = m_frac;
            while rounded_frac.len() > min_frac && rounded_frac.ends_with('0') {
                rounded_frac.pop();
            }
            while rounded_frac.len() < min_frac {
                rounded_frac.push('0');
            }

            // P0-9: If mantissa rounding in scientific notation yields all zeros, reset exponent to 0.
            if m_int.chars().all(|c| c == '0') && rounded_frac.chars().all(|c| c == '0') {
                effective_exp = 0;
                m_int = "0".repeat(zero_int_digits);
            }

            let final_frac_str = if !rounded_frac.is_empty() {
                alloc::format!("{}{}", decimal_sep, rounded_frac)
            } else if mantissa_frac_pat == Some("") {
                String::from(decimal_sep)
            } else {
                String::new()
            };

            let exp_sign = if effective_exp < 0 {
                "-"
            } else if show_plus {
                "+"
            } else {
                ""
            };
            let exp_val_abs = effective_exp.abs();
            let exp_str = alloc::format!("{}{}{:0>width$}", exp_rep_str, exp_sign, exp_val_abs, width = min_exp_digits);

            alloc::format!("{}{}{}", m_int, final_frac_str, exp_str)
        }
    } else if let Some(v_idx) = body.find('V') {
        let before_v = body.get(..v_idx).unwrap_or("");
        let after_v = body.get(v_idx.saturating_add(1)..).unwrap_or("");
        let v_scale = after_v
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '#')
            .count();
        let min_int_v = before_v.chars().filter(char::is_ascii_digit).count();

        let v_inc = if rounding.explicit {
            rounding.increment.map(String::from)
        } else {
            pattern_increment(before_v, after_v)
        };
        if let Some(inc) = v_inc.as_deref() {
            if let Some((i, f)) =
                round_to_increment(&int_part, &frac_part, inc, rounding.mode, is_negative)
            {
                int_part = i;
                frac_part = f;
            }
        }
        round_fraction(&mut int_part, &mut frac_part, v_scale, rounding.mode, is_negative);
        while frac_part.len() < v_scale {
            frac_part.push('0');
        }
        let frac_out = frac_part.get(..v_scale).unwrap_or(&frac_part);
        while int_part.len() < min_int_v {
            int_part.insert(0, '0');
        }
        let int_out = if min_int_v == 0 && int_part == "0" {
            String::new()
        } else {
            format_grouped_integer(int_part, before_v, grouping_sep)
        };
        let combined = alloc::format!("{}{}", int_out, frac_out);
        if combined.is_empty() {
            String::from("0")
        } else {
            combined
        }
    } else if body.starts_with('P') || body.ends_with('P') {
        let p_left = body.chars().take_while(|c| *c == 'P').count();
        let p_right = body.chars().rev().take_while(|c| *c == 'P').count();
        let p_inc = if rounding.explicit {
            rounding.increment.map(String::from)
        } else if p_left > 0 {
            let zeros = "0".repeat(p_left);
            let after_p = body.get(p_left..).unwrap_or("");
            pattern_increment("", &alloc::format!("{}{}", zeros, after_p))
        } else {
            let zeros = "0".repeat(p_right);
            let before_p = body.get(..body.len().saturating_sub(p_right)).unwrap_or("");
            pattern_increment(&alloc::format!("{}{}", before_p, zeros), "")
        };
        if let Some(inc) = p_inc.as_deref() {
            if let Some((i, f)) =
                round_to_increment(&int_part, &frac_part, inc, rounding.mode, is_negative)
            {
                int_part = i;
                frac_part = f;
            }
        }
        let min_digits = body.chars().filter(char::is_ascii_digit).count().max(1);
        let digit_slots = body
            .chars()
            .filter(|c| c.is_ascii_digit() || *c == '#')
            .count();
        if p_left > 0 {
            let scaled = scale_decimal_str_pow10(
                &alloc::format!("{}.{}", int_part, frac_part),
                p_left as i32,
            );
            let (mut s_int, mut s_frac) = match scaled.split_once('.') {
                Some((i, f)) => (i.to_string(), f.to_string()),
                None => (scaled, String::new()),
            };
            round_fraction(&mut s_int, &mut s_frac, digit_slots, rounding.mode, is_negative);
            while s_frac.len() > min_digits && s_frac.ends_with('0') {
                s_frac.pop();
            }
            while s_frac.len() < min_digits {
                s_frac.push('0');
            }
            if s_int != "0" {
                alloc::format!("{}{}", s_int, s_frac)
            } else {
                s_frac
            }
        } else {
            let (mut p_int, mut p_frac) = if int_part.len() >= p_right {
                let keep = int_part.len().saturating_sub(p_right);
                let mut pf = String::from(int_part.get(keep..).unwrap_or(""));
                pf.push_str(&frac_part);
                (String::from(int_part.get(..keep).unwrap_or("")), pf)
            } else {
                let mut pf = "0".repeat(p_right.saturating_sub(int_part.len()));
                pf.push_str(&int_part);
                pf.push_str(&frac_part);
                (String::from("0"), pf)
            };
            round_fraction(&mut p_int, &mut p_frac, 0, rounding.mode, is_negative);
            let trimmed_lead = p_int.trim_start_matches('0').to_string();
            let mut digits = if trimmed_lead.is_empty() {
                String::from("0")
            } else {
                trimmed_lead
            };
            while digits.len() < min_digits {
                digits.insert(0, '0');
            }
            digits
        }
    } else {
        let (int_pat, frac_pat) = match body.split_once('.') {
            Some((i, f)) => (i, Some(f)),
            None => (body, None),
        };
        let int_digits_min = int_pat.chars().filter(char::is_ascii_digit).count();
        let min_frac = frac_pat
            .map(|f| f.chars().filter(char::is_ascii_digit).count())
            .unwrap_or(0);
        let min_int = if int_digits_min == 0 && min_frac > 0 {
            0
        } else {
            int_digits_min.max(1)
        };
        let max_frac = frac_pat
            .map(|f| f.chars().filter(|c| *c == '#' || c.is_ascii_digit()).count())
            .unwrap_or(0);

        let increment = if rounding.explicit {
            rounding.increment.map(String::from)
        } else {
            pattern_increment(int_pat, frac_pat.unwrap_or(""))
        };
        let applied_inc = if let Some((i, f)) = increment
            .as_deref()
            .and_then(|inc| round_to_increment(&int_part, &frac_part, inc, rounding.mode, is_negative))
        {
            int_part = i;
            frac_part = f;
            true
        } else {
            false
        };
        if !applied_inc || frac_part.len() > max_frac {
            round_fraction(&mut int_part, &mut frac_part, max_frac, rounding.mode, is_negative);
        }
        if max_frac > 0 {
            while frac_part.len() > min_frac && frac_part.ends_with('0') {
                frac_part.pop();
            }
            while frac_part.len() < min_frac {
                frac_part.push('0');
            }
        } else {
            frac_part.clear();
        }

        while int_part.len() < min_int {
            int_part.insert(0, '0');
        }
        let int_out = if min_int == 0 && int_part == "0" {
            String::new()
        } else {
            int_part
        };

        let grouped_int = if int_out.is_empty() {
            String::new()
        } else {
            format_grouped_integer(int_out, int_pat, grouping_sep)
        };

        if !frac_part.is_empty() {
            alloc::format!("{}{}{}", grouped_int, decimal_sep, frac_part)
        } else if frac_pat == Some("") {
            alloc::format!("{}{}", grouped_int, decimal_sep)
        } else {
            grouped_int
        }
    };

    let mant_body = if body.contains('E') {
        let exp_rep_str = exponent_rep.unwrap_or("E");
        if !exp_rep_str.is_empty() {
            formatted_body
                .rsplit_once(exp_rep_str)
                .map_or(formatted_body.as_str(), |(m, _)| m)
        } else {
            formatted_body
                .rsplit_once(['+', '-'])
                .map_or(formatted_body.as_str(), |(m, _)| m)
        }
    } else {
        formatted_body.as_str()
    };
    let body_is_zero = mant_body.bytes().any(|b| b == b'0')
        && mant_body
            .bytes()
            .all(|b| !b.is_ascii_digit() || b == b'0');
    let is_ieee_float = matches!(
        val,
        crate::infoset::DfdlValue::Float(_) | crate::infoset::DfdlValue::Double(_)
    );
    let eff_negative = is_negative && (!body_is_zero || (is_ieee_float && orig_is_zero));
    apply_pattern_affixes_and_pad_compiled(&formatted_body, eff_negative, c_pat)
}

/// Applies positive/negative subpattern affixes, `+` sign substitution, and `*x` padding
/// to an already formatted numeric or special (`Infinity`) body string using pre-compiled pattern IR.
pub(crate) fn apply_pattern_affixes_and_pad_compiled(
    formatted_body: &str,
    eff_negative: bool,
    c_pat: &crate::schema::semantic::CompiledNumberPattern,
) -> String {
    let pos = &c_pat.positive;
    let (prefix, suffix, pad_info, is_explicit_neg) = if eff_negative {
        if let Some(neg) = c_pat.negative.as_ref() {
            // DFDL §13.6: Negative subpattern supplies pad position only; pad character comes from positive subpattern.
            let eff_pad = pos.pad.map(|(ch, p)| (ch, neg.pad.map_or(p, |(_, np)| np)));
            (neg.prefix.clean.as_str(), neg.suffix.clean.as_str(), eff_pad, true)
        } else {
            let has_plus = pos.prefix.has_unquoted_plus || pos.suffix.has_unquoted_plus;
            if has_plus {
                (
                    pos.prefix.clean_negate_plus.as_str(),
                    pos.suffix.clean_negate_plus.as_str(),
                    pos.pad,
                    true,
                )
            } else {
                (pos.prefix.clean.as_str(), pos.suffix.clean.as_str(), pos.pad, false)
            }
        }
    } else {
        (pos.prefix.clean.as_str(), pos.suffix.clean.as_str(), pos.pad, false)
    };
    let neg_sign = if eff_negative && !is_explicit_neg { "-" } else { "" };
    if let Some((pad_ch, pad_pos)) = pad_info {
        let target_width = pos
            .prefix
            .clean
            .chars()
            .count()
            .saturating_add(pos.body_target_len)
            .saturating_add(pos.suffix.clean.chars().count());
        let cur_width = neg_sign
            .chars()
            .count()
            .saturating_add(prefix.chars().count())
            .saturating_add(formatted_body.chars().count())
            .saturating_add(suffix.chars().count());
        if cur_width < target_width {
            let pad_count = target_width.saturating_sub(cur_width);
            let mut pad_str = String::with_capacity(pad_count.saturating_mul(pad_ch.len_utf8()));
            for _ in 0..pad_count {
                pad_str.push(pad_ch);
            }
            return match pad_pos {
                PatternPadPos::BeforePrefix => {
                    alloc::format!("{}{}{}{}{}", pad_str, neg_sign, prefix, formatted_body, suffix)
                }
                PatternPadPos::AfterPrefix => {
                    alloc::format!("{}{}{}{}{}", neg_sign, prefix, pad_str, formatted_body, suffix)
                }
                PatternPadPos::BeforeSuffix => {
                    alloc::format!("{}{}{}{}{}", neg_sign, prefix, formatted_body, pad_str, suffix)
                }
                PatternPadPos::AfterSuffix => {
                    alloc::format!("{}{}{}{}{}", neg_sign, prefix, formatted_body, suffix, pad_str)
                }
            };
        }
    }
    alloc::format!("{}{}{}{}", neg_sign, prefix, formatted_body, suffix)
}

