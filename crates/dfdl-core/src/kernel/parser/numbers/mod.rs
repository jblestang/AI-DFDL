//! Numeric parsing and conversion utilities for the DFDL parser engine.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::schema::ir::TextTrimKind;

pub(crate) fn sanitize_numeric_string(s: &str) -> String {
    use alloc::string::ToString;
    let mut clean = s.trim().to_string();
    if clean.contains(',') {
        clean = clean.replace(',', "");
    }
    if clean.starts_with('$')
        || clean.starts_with('#')
        || clean.starts_with('€')
        || clean.starts_with('£')
    {
        clean.remove(0);
        clean = clean.trim_start().to_string();
    }
    clean
}

pub(crate) fn parse_flexible_int_i64(s: &str) -> Option<i64> {
    let clean = sanitize_numeric_string(s);
    if clean.is_empty() {
        return None;
    }
    if clean.starts_with("0x") || clean.starts_with("0X") {
        return i64::from_str_radix(&clean[2..], 16).ok();
    }
    if clean.starts_with("-0x") || clean.starts_with("-0X") {
        return i64::from_str_radix(&clean[3..], 16).ok().and_then(|v| v.checked_neg());
    }
    if let Some((int_part, dec_part)) = clean.split_once('.') {
        if dec_part.chars().all(|c| c == '0') {
            return int_part.parse::<i64>().ok();
        }
        return None;
    }
    clean.parse::<i64>().ok()
}

pub(crate) fn parse_flexible_uint_u64(s: &str) -> Option<u64> {
    let clean = sanitize_numeric_string(s);
    let s_ref = clean.strip_prefix('+').unwrap_or(&clean);
    if s_ref.is_empty() {
        return None;
    }
    if s_ref.starts_with("0x") || s_ref.starts_with("0X") {
        return u64::from_str_radix(&s_ref[2..], 16).ok();
    }
    if let Some((int_part, dec_part)) = s_ref.split_once('.') {
        if dec_part.chars().all(|c| c == '0') {
            return int_part.parse::<u64>().ok();
        }
        return None;
    }
    s_ref.parse::<u64>().ok()
}

pub(crate) fn parse_flexible_bool(s: &str) -> Option<bool> {
    let clean = s.trim();
    if clean.is_empty() {
        return None;
    }
    let lower = clean.to_lowercase();
    match lower.as_str() {
        "true" | "1" | "yes" | "y" | "t" | "on" => Some(true),
        "false" | "0" | "no" | "n" | "f" | "off" => Some(false),
        _ => None,
    }
}

pub(crate) fn parse_flexible_f64(s: &str) -> Option<f64> {
    let clean = s.trim();
    match clean {
        "NaN" | "nan" | "NAN" => return Some(f64::NAN),
        "INF" | "inf" | "Infinity" | "infinity" | "+INF" | "+inf" | "+Infinity" | "+infinity" => {
            return Some(f64::INFINITY)
        }
        "-INF" | "-inf" | "-Infinity" | "-infinity" => return Some(f64::NEG_INFINITY),
        _ => {}
    }
    parse_flexible_f64_with_props(s, ".", "", None, None, None, false)
}

pub(crate) fn parse_flexible_f64_with_props(
    s: &str,
    decimal_sep: &str,
    grouping_sep: &str,
    nan_rep: Option<&str>,
    inf_rep: Option<&str>,
    exp_rep: Option<&str>,
    ignore_case: bool,
) -> Option<f64> {
    use alloc::string::ToString;
    let clean = s.trim();
    if let Some(nr) = nan_rep {
        if !nr.is_empty() && (clean == nr || (ignore_case && clean.eq_ignore_ascii_case(nr))) {
            return Some(f64::NAN);
        }
    }
    if let Some(ir) = inf_rep {
        if !ir.is_empty() {
            if clean == ir
                || clean == alloc::format!("+{}", ir)
                || (ignore_case
                    && (clean.eq_ignore_ascii_case(ir)
                        || clean.eq_ignore_ascii_case(&alloc::format!("+{}", ir))))
            {
                return Some(f64::INFINITY);
            } else if clean == alloc::format!("-{}", ir)
                || (ignore_case && clean.eq_ignore_ascii_case(&alloc::format!("-{}", ir)))
            {
                return Some(f64::NEG_INFINITY);
            }
        }
    }
    let s_ref = clean.strip_prefix('+').unwrap_or(clean);
    if s_ref.is_empty() {
        return None;
    }
    let (is_neg, core) = if let Some(stripped) = s_ref.strip_prefix('-') {
        (true, stripped)
    } else {
        (false, s_ref)
    };
    let without_grp = if !grouping_sep.is_empty() && core.contains(grouping_sep) {
        core.replace(grouping_sep, "")
    } else {
        core.to_string()
    };
    if !decimal_sep.is_empty() && decimal_sep != "." && grouping_sep != "." && without_grp.contains('.') {
        return None;
    }
    let norm_dec = if !decimal_sep.is_empty() && decimal_sep != "." && without_grp.contains(decimal_sep) {
        without_grp.replace(decimal_sep, ".")
    } else {
        without_grp
    };
    let norm_exp = if let Some(exp) = exp_rep {
        if !exp.is_empty() && exp != "E" && exp != "e" {
            if ignore_case {
                let mut res = String::new();
                let lower_norm = norm_dec.to_ascii_lowercase();
                let lower_exp = exp.to_ascii_lowercase();
                let mut start = 0;
                while let Some(pos) = lower_norm[start..].find(&lower_exp) {
                    let actual_pos = start.saturating_add(pos);
                    res.push_str(&norm_dec[start..actual_pos]);
                    res.push('E');
                    start = actual_pos.saturating_add(lower_exp.len());
                }
                res.push_str(&norm_dec[start..]);
                res
            } else {
                norm_dec.replace(exp, "E")
            }
        } else if exp.is_empty() {
            // When textStandardExponentRep is empty string, the exponent is directly signaled by a '+' or '-'
            if let Some(pos) = norm_dec.char_indices().skip(1).find_map(|(idx, c)| {
                if (c == '+' || c == '-') && norm_dec[..idx].chars().last().is_some_and(|prev| prev.is_ascii_digit()) {
                    Some(idx)
                } else {
                    None
                }
            }) {
                let mut res = String::with_capacity(norm_dec.len().saturating_add(1));
                res.push_str(&norm_dec[..pos]);
                res.push('E');
                res.push_str(&norm_dec[pos..]);
                res
            } else {
                norm_dec
            }
        } else {
            norm_dec
        }
    } else {
        norm_dec
    };
    let val = norm_exp.parse::<f64>().ok()?;
    Some(if is_neg { -val } else { val })
}


mod pattern;
mod zoned;

pub(crate) use pattern::{
    affix_has_whitespace, apply_virtual_decimal_and_scaling, extract_dual_grouping_sizes,
    extract_pattern_affixes, extract_pattern_body, has_outer_whitespace, normalize_text_number,
    strip_pattern_affixes_and_pad, unquote_icu_affix, validate_and_clean_integer_grouping,
    PatternPadPos,
};
pub(crate) use zoned::{encode_zoned_number, parse_zoned_number};


/// Parsed subpattern affix/sign result: `(is_negative, body_slice, grouping_sizes)`.
type PatternAffixResult<'a> = (bool, &'a str, Option<(usize, usize)>);

/// Strips subpattern affixes, padding, and leading `+`/`-` sign according to a DFDL text number pattern.
fn resolve_pattern_affixes_and_sign<'a>(
    clean: &'a str,
    pat: &str,
    had_outer_ws: bool,
    trim_kind: TextTrimKind,
    pad_char: Option<&str>,
) -> Option<PatternAffixResult<'a>> {
    let parts: Vec<&str> = pat.split(';').collect();
    let first_part = parts.first()?;
    let (pos_pre, pos_suf, pos_grp, pos_pad) = extract_pattern_affixes(first_part);
    if had_outer_ws
        && pos_pad.is_none()
        && !affix_has_whitespace(pos_pre, pos_suf)
        && (trim_kind == TextTrimKind::None || pad_char.is_none_or(|p| !p.contains(' ')))
    {
        return None;
    }
    if let Some(second_part) = parts.get(1).filter(|p| !p.is_empty()) {
        let (neg_pre, neg_suf, _neg_grp, neg_pad) = extract_pattern_affixes(second_part);
        // DFDL §13.6: A negative subpattern specifies only prefix and suffix; pad char is taken from positive subpattern.
        let effective_neg_pad = pos_pad.map(|(pos_ch, pos_pos)| {
            if let Some((_, neg_pos)) = neg_pad {
                (pos_ch, neg_pos)
            } else {
                (pos_ch, pos_pos)
            }
        });
        let neg_pre_clean = unquote_icu_affix(neg_pre);
        let neg_suf_clean = unquote_icu_affix(neg_suf);

        if let Some(inner) = strip_pattern_affixes_and_pad(clean, neg_pre, neg_suf, effective_neg_pad) {
            Some((true, inner, pos_grp))
        } else if clean.starts_with('-')
            && (neg_pre_clean.contains('(') || neg_suf_clean.contains(')'))
        {
            None
        } else if let Some(inner) = strip_pattern_affixes_and_pad(clean, pos_pre, pos_suf, pos_pad) {
            Some((false, inner, pos_grp))
        } else if let Some(stripped) = clean.strip_prefix('-') {
            Some((true, stripped, pos_grp))
        } else {
            Some((false, clean, pos_grp))
        }
    } else {
        let has_pos_affix = !pos_pre.is_empty() || !pos_suf.is_empty() || pos_pad.is_some();
        if has_pos_affix {
            if let Some(inner) = strip_pattern_affixes_and_pad(clean, pos_pre, pos_suf, pos_pad) {
                return Some((false, inner, pos_grp));
            }
        }
        let (is_negative, rest) = if let Some(stripped) = clean.strip_prefix('-') {
            (true, stripped)
        } else if let Some(stripped) = clean.strip_prefix('+') {
            (false, stripped)
        } else {
            (false, clean)
        };
        let inner = strip_pattern_affixes_and_pad(rest, pos_pre, pos_suf, pos_pad)?;
        Some((is_negative, inner, pos_grp))
    }
}

pub(crate) fn parse_strict_int_i64(
    s: &str,
    pattern: Option<&str>,
    decimal_sep: &str,
    grouping_sep: &str,
    pad_char: Option<&str>,
    trim_kind: TextTrimKind,
) -> Option<i64> {
    let had_outer_ws = has_outer_whitespace(s);
    let mut clean = s;
    if trim_kind != TextTrimKind::None {
        if let Some(pad) = pad_char {
            if !pad.is_empty() {
                clean = match trim_kind {
                    TextTrimKind::Head => clean.trim_start_matches(|c: char| pad.contains(c)),
                    TextTrimKind::Tail => clean.trim_end_matches(|c: char| pad.contains(c)),
                    _ => clean.trim_matches(|c: char| pad.contains(c)),
                };
            }
        }
    }
    if clean.is_empty() {
        return None;
    }
    if clean.starts_with("0x")
        || clean.starts_with("0X")
        || clean.starts_with("-0x")
        || clean.starts_with("-0X")
    {
        return None;
    }

    let (is_neg, body_str, grouping_size) = if let Some(pat) = pattern {
        resolve_pattern_affixes_and_sign(clean, pat, had_outer_ws, trim_kind, pad_char)?
    } else {
        if had_outer_ws
            && (trim_kind == TextTrimKind::None || pad_char.is_none_or(|p| !p.contains(' ')))
        {
            return None;
        }
        let (is_negative, rest) = if let Some(stripped) = clean.strip_prefix('-') {
            (true, stripped)
        } else if let Some(stripped) = clean.strip_prefix('+') {
            (false, stripped)
        } else {
            (false, clean)
        };
        (is_negative, rest, None)
    };

    if has_outer_whitespace(body_str) {
        return None;
    }

    let (int_part, dec_part) = if let Some(idx) = body_str.find(decimal_sep) {
        (
            &body_str[..idx],
            Some(&body_str[idx.saturating_add(decimal_sep.len())..]),
        )
    } else {
        (body_str, None)
    };

    let pat_has_decimal = pattern.is_some_and(|p| p.contains(decimal_sep) || p.contains('.'));
    if let Some(dec) = dec_part {
        if !pat_has_decimal || dec.chars().any(|c| c != '0') {
            return None;
        }
    }

    let clean_int = validate_and_clean_integer_grouping(int_part, grouping_sep, grouping_size)?;

    let abs_val = clean_int.parse::<u64>().ok()?;
    if is_neg {
        let max_neg_abs = (i64::MAX as u64).saturating_add(1);
        if abs_val > max_neg_abs {
            None
        } else if abs_val == max_neg_abs {
            Some(i64::MIN)
        } else {
            (abs_val as i64).checked_neg()
        }
    } else {
        if abs_val > i64::MAX as u64 {
            None
        } else {
            Some(abs_val as i64)
        }
    }
}

pub(crate) fn parse_strict_uint_u64(
    s: &str,
    pattern: Option<&str>,
    decimal_sep: &str,
    grouping_sep: &str,
    pad_char: Option<&str>,
    trim_kind: TextTrimKind,
) -> Option<u64> {
    let had_outer_ws = has_outer_whitespace(s);
    let mut clean = s;
    if trim_kind != TextTrimKind::None {
        if let Some(pad) = pad_char {
            if !pad.is_empty() {
                clean = match trim_kind {
                    TextTrimKind::Head => clean.trim_start_matches(|c: char| pad.contains(c)),
                    TextTrimKind::Tail => clean.trim_end_matches(|c: char| pad.contains(c)),
                    _ => clean.trim_matches(|c: char| pad.contains(c)),
                };
            }
        }
    }
    if had_outer_ws
        && pattern.is_none()
        && (trim_kind == TextTrimKind::None || pad_char.is_none_or(|p| !p.contains(' ')))
    {
        return None;
    }
    if clean.starts_with('-') {
        return None;
    }
    let val = parse_strict_int_i64(clean, pattern, decimal_sep, grouping_sep, pad_char, trim_kind)?;
    if val >= 0 {
        Some(val as u64)
    } else {
        None
    }
}

/// Formatting and special-value options for strict floating-point text parsing.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct StrictFloatOptions<'a> {
    pub(crate) nan_rep: Option<&'a str>,
    pub(crate) inf_rep: Option<&'a str>,
    pub(crate) exp_rep: Option<&'a str>,
    pub(crate) ignore_case: bool,
    pub(crate) pad_char: Option<&'a str>,
    pub(crate) trim_kind: TextTrimKind,
}

pub(crate) fn parse_strict_f64(
    s: &str,
    pattern: Option<&str>,
    decimal_sep: &str,
    grouping_sep: &str,
    opts: StrictFloatOptions<'_>,
) -> Option<f64> {
    let StrictFloatOptions {
        nan_rep,
        inf_rep,
        exp_rep,
        ignore_case,
        pad_char,
        trim_kind,
    } = opts;
    use alloc::string::ToString;
    let had_outer_ws = has_outer_whitespace(s);
    let mut clean = s;
    if trim_kind != TextTrimKind::None {
        if let Some(pad) = pad_char {
            if !pad.is_empty() {
                clean = match trim_kind {
                    TextTrimKind::Head => clean.trim_start_matches(|c: char| pad.contains(c)),
                    TextTrimKind::Tail => clean.trim_end_matches(|c: char| pad.contains(c)),
                    _ => clean.trim_matches(|c: char| pad.contains(c)),
                };
            }
        }
    }
    if clean.is_empty() {
        return None;
    }
    let eff_nan = nan_rep.unwrap_or("NaN");
    if !eff_nan.is_empty() && (clean == eff_nan || (ignore_case && clean.eq_ignore_ascii_case(eff_nan))) {
        return Some(f64::NAN);
    }
    let eff_inf = inf_rep.unwrap_or("Infinity");
    if !eff_inf.is_empty() {
        if clean == eff_inf
            || clean == "INF"
            || clean == alloc::format!("+{}", eff_inf)
            || clean == "+INF"
            || (ignore_case
                && (clean.eq_ignore_ascii_case(eff_inf)
                    || clean.eq_ignore_ascii_case("INF")
                    || clean.eq_ignore_ascii_case(&alloc::format!("+{}", eff_inf))
                    || clean.eq_ignore_ascii_case("+INF")))
        {
            return Some(f64::INFINITY);
        } else if clean == alloc::format!("-{}", eff_inf)
            || clean == "-INF"
            || (ignore_case
                && (clean.eq_ignore_ascii_case(&alloc::format!("-{}", eff_inf))
                    || clean.eq_ignore_ascii_case("-INF")))
        {
            return Some(f64::NEG_INFINITY);
        }
    }

    let (is_neg, body_str, grouping_size) = if let Some(pat) = pattern {
        resolve_pattern_affixes_and_sign(clean, pat, had_outer_ws, trim_kind, pad_char)?
    } else {
        if had_outer_ws
            && (trim_kind == TextTrimKind::None || pad_char.is_none_or(|p| !p.contains(' ')))
        {
            return None;
        }
        let (is_negative, rest) = if let Some(stripped) = clean.strip_prefix('-') {
            (true, stripped)
        } else if let Some(stripped) = clean.strip_prefix('+') {
            (false, stripped)
        } else {
            (false, clean)
        };
        (is_negative, rest, None)
    };

    if has_outer_whitespace(body_str) {
        return None;
    }

    let (int_part, frac_and_exp) = if let Some(idx) = body_str.find(decimal_sep) {
        (&body_str[..idx], Some(&body_str[idx.saturating_add(decimal_sep.len())..]))
    } else {
        (body_str, None)
    };

    let has_vp = pattern.is_some_and(|p| p.contains(['V', 'v', 'P', 'p']));
    if has_vp && frac_and_exp.is_some() {
        return None;
    }

    let clean_int = validate_and_clean_integer_grouping(int_part, grouping_sep, grouping_size)?;

    let mut full_norm = if has_vp {
        if let Some(pat) = pattern {
            apply_virtual_decimal_and_scaling(&clean_int, pat)
        } else {
            clean_int
        }
    } else {
        clean_int
    };
    if let Some(frac_exp) = frac_and_exp {
        full_norm.push('.');
        let norm_exp = if let Some(exp) = exp_rep {
            if !exp.is_empty() && exp != "E" && exp != "e" {
                if ignore_case {
                    let mut res = String::new();
                    let lower_norm = frac_exp.to_ascii_lowercase();
                    let lower_exp = exp.to_ascii_lowercase();
                    let mut start = 0;
                    while let Some(pos) = lower_norm[start..].find(&lower_exp) {
                        let actual_pos = start.saturating_add(pos);
                        res.push_str(&frac_exp[start..actual_pos]);
                        res.push('E');
                        start = actual_pos.saturating_add(lower_exp.len());
                    }
                    res.push_str(&frac_exp[start..]);
                    res
                } else {
                    frac_exp.replace(exp, "E")
                }
            } else if exp.is_empty() {
                // When textStandardExponentRep is empty string, the exponent is directly signaled by a '+' or '-'
                if let Some(pos) = frac_exp.char_indices().find_map(|(idx, c)| {
                    if (c == '+' || c == '-') && frac_exp[..idx].chars().last().is_some_and(|prev| prev.is_ascii_digit()) {
                        Some(idx)
                    } else {
                        None
                    }
                }) {
                    let mut res = String::with_capacity(frac_exp.len().saturating_add(1));
                    res.push_str(&frac_exp[..pos]);
                    res.push('E');
                    res.push_str(&frac_exp[pos..]);
                    res
                } else {
                    frac_exp.to_string()
                }
            } else {
                frac_exp.to_string()
            }
        } else {
            frac_exp.to_string()
        };
        full_norm.push_str(&norm_exp);
    }

    let v = full_norm.parse::<f64>().ok()?;
    Some(if is_neg { -v } else { v })
}

pub(crate) fn convert_big_radix_to_dec(digits: &str, base: u32) -> DFDLResult<String> {
    let mut dec_digits: Vec<u8> = alloc::vec![0];
    for ch in digits.chars() {
        let d = ch.to_digit(base).ok_or_else(|| {
            DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("Invalid digit '{}' for base {}", ch, base),
            )
        })?;
        let mut carry = d;
        for place in &mut dec_digits {
            let prod = (*place as u32).saturating_mul(base).saturating_add(carry);
            *place = (prod.checked_rem(10).unwrap_or(0)) as u8;
            carry = prod.checked_div(10).unwrap_or(0);
        }
        while carry > 0 {
            dec_digits.push((carry.checked_rem(10).unwrap_or(0)) as u8);
            carry = carry.checked_div(10).unwrap_or(0);
        }
    }
    dec_digits.reverse();
    let s: String = dec_digits.into_iter().map(|d| (b'0'.saturating_add(d)) as char).collect();
    Ok(s)
}


/// Returns true if a numeric DfdlValue represents 0.
pub(crate) fn is_numeric_zero(val: &crate::infoset::DfdlValue) -> bool {
    use crate::infoset::DfdlValue;
    match val {
        DfdlValue::Float(f) => *f == 0.0,
        DfdlValue::Double(d) => *d == 0.0,
        DfdlValue::Decimal(s) | DfdlValue::String(s) => {
            s.trim().parse::<f64>().map(|f| f == 0.0).unwrap_or(false)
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
    rounding: super::rounding::NumberRounding<'_>,
) -> String {
    use super::rounding::{expand_exponent, pattern_increment, round_fraction, round_to_increment};
    use alloc::string::ToString;
    let pat = match pattern {
        Some(p) if !p.is_empty() => p,
        _ => {
            let raw = alloc::format!("{}", val);
            if !decimal_sep.is_empty() && decimal_sep != "." && raw.contains('.') {
                return raw.replace('.', decimal_sep);
            }
            return raw;
        }
    };

    let raw_val_str = expand_exponent(&alloc::format!("{}", val));
    let (is_negative, unsigned_str) = if let Some(stripped) = raw_val_str.strip_prefix('-') {
        (true, stripped)
    } else {
        (false, raw_val_str.as_str())
    };

    let (mut int_part, mut frac_part) = match unsigned_str.split_once('.') {
        Some((i, f)) => (i.to_string(), f.to_string()),
        None => (unsigned_str.to_string(), String::new()),
    };

    // Subpattern selection per DFDL §13.7.1 / ICU DecimalFormat:
    // Positive subpattern supplies the numeric body; negative subpattern (when non-empty)
    // supplies only its prefix, suffix, and optional pad position.
    let mut parts = pat.split(';');
    let pos_sub = parts.next().unwrap_or(pat);
    let neg_sub_opt = parts.next().filter(|s| !s.is_empty());

    let (pos_pre, pos_suf, _, pos_pad) = extract_pattern_affixes(pos_sub);
    let body = extract_pattern_body(pos_sub);
    let (raw_pre, raw_suf, pad_info, is_explicit_neg) = if is_negative {
        if let Some(neg_sub) = neg_sub_opt {
            let (neg_pre, neg_suf, _, neg_pad) = extract_pattern_affixes(neg_sub);
            (neg_pre, neg_suf, neg_pad.or(pos_pad), true)
        } else {
            (pos_pre, pos_suf, pos_pad, false)
        }
    } else {
        (pos_pre, pos_suf, pos_pad, false)
    };
    let prefix = unquote_icu_affix(raw_pre);
    let suffix = unquote_icu_affix(raw_suf);

    let formatted_body = if let Some(e_idx) = body.find('E') {
        let mantissa_pat = &body[..e_idx];
        let exp_pat = &body[e_idx.saturating_add(1)..];
        let exp_rep_str = exponent_rep.unwrap_or("E");
        let show_plus = exp_pat.starts_with('+');
        let min_exp_digits = exp_pat.chars().filter(|c| *c == '0').count().max(1);

        let (mantissa_int_pat, mantissa_frac_pat) = match mantissa_pat.split_once('.') {
            Some((i, f)) => (i, Some(f)),
            None => (mantissa_pat, None),
        };
        let min_int = if mantissa_int_pat.starts_with('#') {
            1
        } else {
            mantissa_int_pat.chars().filter(|c| *c == '0').count().max(1)
        };
        let max_int = mantissa_int_pat.chars().filter(|c| *c == '0' || *c == '#').count().max(min_int);
        let min_frac = mantissa_frac_pat.map(|f| f.chars().filter(|c| *c == '0').count()).unwrap_or(0);
        let max_frac = mantissa_frac_pat.map(|f| f.chars().filter(|c| *c == '0' || *c == '#').count()).unwrap_or(0);

        // Check if value is 0
        if int_part.chars().all(|c| c == '0') && frac_part.chars().all(|c| c == '0') {
            let frac_str = if min_frac > 0 {
                let mut f = String::with_capacity(min_frac.saturating_add(decimal_sep.len()));
                f.push_str(decimal_sep);
                for _ in 0..min_frac {
                    f.push('0');
                }
                f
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
            alloc::format!("0{}{}", frac_str, exp_str)
        } else {
            let all_digits = alloc::format!("{}{}", int_part, frac_part);
            let lead = all_digits.bytes().take_while(|b| *b == b'0').count();
            let sig = all_digits.get(lead..).unwrap_or("");

            // Decimal exponent of the first significant digit (negative for values < 1).
            let raw_exp = (int_part.len() as i64).saturating_sub(lead as i64).saturating_sub(1);
            let step = max_int as i64;
            let rem = raw_exp.rem_euclid(step);
            let mut effective_exp = raw_exp.saturating_sub(rem);
            let num_int_digits = (1i64.saturating_add(rem)) as usize;

            let mut m_int: String = sig.chars().take(num_int_digits).collect();
            while m_int.len() < num_int_digits {
                m_int.push('0');
            }
            let mut m_frac: String = sig.chars().skip(num_int_digits).collect();

            if let Some((i, f)) = rounding
                .increment
                .and_then(|inc| round_to_increment(&m_int, &m_frac, inc, rounding.mode, is_negative))
            {
                m_int = i;
                m_frac = f;
            }
            round_fraction(&mut m_int, &mut m_frac, max_frac, rounding.mode, is_negative);
            // Rounding carried past the mantissa width (e.g. 9.6 -> 10): renormalise.
            if m_int.len() > max_int {
                effective_exp = effective_exp.saturating_add(step);
                m_int = String::from("1");
                m_frac.clear();
            }

            let mut rounded_frac = m_frac;
            while rounded_frac.len() > min_frac && rounded_frac.ends_with('0') {
                rounded_frac.pop();
            }
            while rounded_frac.len() < min_frac {
                rounded_frac.push('0');
            }

            let final_frac_str = if !rounded_frac.is_empty() {
                alloc::format!("{}{}", decimal_sep, rounded_frac)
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
    } else if let Some(v_idx) = body.find(['V', 'v']) {
        let before_v = &body[..v_idx];
        let after_v = body.get(v_idx.saturating_add(1)..).unwrap_or("");
        let v_scale = after_v.chars().take_while(|c| *c == '0' || *c == '#').count();
        let min_int_v = before_v.chars().filter(|c| *c == '0').count();

        round_fraction(&mut int_part, &mut frac_part, v_scale, rounding.mode, is_negative);
        while frac_part.len() < v_scale {
            frac_part.push('0');
        }
        let frac_out = frac_part.get(..v_scale).unwrap_or(&frac_part);
        while int_part.len() < min_int_v {
            int_part.insert(0, '0');
        }
        let int_out = if min_int_v == 0 && int_part == "0" {
            ""
        } else {
            int_part.as_str()
        };
        let combined = alloc::format!("{}{}", int_out, frac_out);
        if combined.is_empty() {
            String::from("0")
        } else {
            combined
        }
    } else if body.starts_with(['P', 'p']) || body.ends_with(['P', 'p']) {
        let p_left = body.chars().take_while(|c| *c == 'P' || *c == 'p').count();
        let p_right = body.chars().rev().take_while(|c| *c == 'P' || *c == 'p').count();
        let min_digits = body.chars().filter(|c| *c == '0').count().max(1);
        let mut digits = if p_left > 0 {
            let sliced = if frac_part.len() > p_left {
                String::from(frac_part.get(p_left..).unwrap_or(""))
            } else {
                String::new()
            };
            let trimmed = sliced.trim_end_matches('0').to_string();
            trimmed
        } else {
            let trim_len = int_part.len().saturating_sub(p_right);
            String::from(int_part.get(..trim_len).unwrap_or(""))
        };
        let trimmed_lead = digits.trim_start_matches('0').to_string();
        digits = if trimmed_lead.is_empty() { String::from("0") } else { trimmed_lead };
        while digits.len() < min_digits {
            digits.insert(0, '0');
        }
        digits
    } else {
        let (int_pat, frac_pat) = match body.split_once('.') {
            Some((i, f)) => (i, Some(f)),
            None => (body, None),
        };
        let min_int = int_pat.chars().filter(|c| *c == '0').count().max(1);
        // Digits 1-9 in the fraction pattern are mandatory digits too (ICU), e.g. `0.020`.
        let is_frac_digit = |c: &char| c.is_ascii_digit();
        let min_frac = frac_pat.map(|f| f.chars().filter(is_frac_digit).count()).unwrap_or(0);
        let max_frac = frac_pat
            .map(|f| f.chars().filter(|c| *c == '#' || c.is_ascii_digit()).count())
            .unwrap_or(0);

        let increment = rounding
            .increment
            .map(String::from)
            .or_else(|| pattern_increment(int_pat, frac_pat.unwrap_or("")));
        if let Some((i, f)) = increment
            .as_deref()
            .and_then(|inc| round_to_increment(&int_part, &frac_part, inc, rounding.mode, is_negative))
        {
            int_part = i;
            frac_part = f;
        }
        round_fraction(&mut int_part, &mut frac_part, max_frac, rounding.mode, is_negative);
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

        let grouped_int = if int_pat.contains(',') && !grouping_sep.is_empty() {
            let (prim_opt, sec_opt) = extract_dual_grouping_sizes(int_pat);
            let prim = prim_opt.unwrap_or(3);
            let sec = sec_opt.unwrap_or(prim);

            let chars: Vec<char> = int_part.chars().collect();
            let len = chars.len();
            if len > prim {
                let split_idx = len.saturating_sub(prim);
                let left = chars.get(..split_idx).unwrap_or(&[]);
                let right = chars.get(split_idx..).unwrap_or(&[]);

                let left_len = left.len();
                let mut left_chunks = Vec::new();
                let mut curr_end = left_len;
                while curr_end > 0 {
                    let start = curr_end.saturating_sub(sec);
                    let chunk: String = left.get(start..curr_end).unwrap_or(&[]).iter().collect();
                    left_chunks.push(chunk);
                    curr_end = start;
                }
                left_chunks.reverse();
                let mut out = left_chunks.join(grouping_sep);
                out.push_str(grouping_sep);
                let right_str: String = right.iter().collect();
                out.push_str(&right_str);
                out
            } else {
                int_part
            }
        } else {
            int_part
        };

        if !frac_part.is_empty() {
            alloc::format!("{}{}{}", grouped_int, decimal_sep, frac_part)
        } else if frac_pat == Some("") {
            alloc::format!("{}{}", grouped_int, decimal_sep)
        } else {
            grouped_int
        }
    };

    let neg_sign = if is_negative && !is_explicit_neg { "-" } else { "" };
    if let Some((pad_ch, pad_pos)) = pad_info {
        let target_width = unquote_icu_affix(pos_pre)
            .chars()
            .count()
            .saturating_add(body.chars().count())
            .saturating_add(unquote_icu_affix(pos_suf).chars().count());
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
                    alloc::format!("{}{}{}{}{}", neg_sign, pad_str, prefix, formatted_body, suffix)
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


#[cfg(test)]
mod tests;
