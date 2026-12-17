//! Numeric parsing and conversion utilities for the DFDL parser engine.
//!
//! Normative reference: [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165), [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166), [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::schema::types::TextTrimKind;

#[cfg(test)]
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

#[cfg(test)]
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

#[cfg(test)]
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

/// Parses a base-10 integer in lax mode (grouping commas allowed; rejects `0x` hex and currency symbols).
#[cfg(test)]
pub(crate) fn parse_lax_decimal_int_i64(s: &str, grouping_sep: &str) -> Option<i64> {
    parse_lax_decimal_int_i64_with_exp(s, ".", grouping_sep, None, false)
}

/// Shared unsigned decimal/exponent parser for lax text integers (`decimal_sep`-aware).
fn parse_lax_decimal_abs_u64(
    s: &str,
    decimal_sep: &str,
    grouping_sep: &str,
    exp_rep: Option<&str>,
    ignore_case: bool,
) -> Option<(bool, u64)> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (is_neg, unsigned) = if let Some(rest) = trimmed.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = trimmed.strip_prefix('+') {
        (false, rest)
    } else {
        (false, trimmed)
    };
    let eff_dec_sep = effective_decimal_sep(decimal_sep, grouping_sep);
    let (mant, exp_tail_opt) =
        split_exponent_parts(unsigned, exp_rep, eff_dec_sep, ignore_case, false)?;
    let (int_part, dec_part_opt) =
        if let Some((idx, sep_len)) = find_decimal_sep_in(mant, eff_dec_sep) {
            (
                mant.get(..idx).unwrap_or(""),
                Some(mant.get(idx.saturating_add(sep_len)..).unwrap_or("")),
            )
        } else {
            (mant, None)
        };
    let clean_int = if !grouping_sep.is_empty() && int_part.contains(grouping_sep) {
        int_part.replace(grouping_sep, "")
    } else {
        alloc::string::String::from(int_part)
    };
    if !clean_int.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let final_int_owned;
    let int_slice: &str = if let Some(exp_tail) = exp_tail_opt {
        let exp_digs = exp_tail.strip_prefix(['+', '-']).unwrap_or(exp_tail);
        if exp_digs.is_empty() || !exp_digs.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let combined = if let Some(dec) = dec_part_opt {
            if (clean_int.is_empty() && dec.is_empty())
                || !dec.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            alloc::format!("{}.{}E{}", clean_int, dec, exp_tail)
        } else {
            if clean_int.is_empty() {
                return None;
            }
            alloc::format!("{}E{}", clean_int, exp_tail)
        };
        let expanded = super::rounding::expand_exponent_checked(&combined, 20)?;
        if expanded.contains('.') {
            return None;
        }
        final_int_owned = expanded;
        &final_int_owned
    } else if let Some(dec_part) = dec_part_opt {
        if clean_int.is_empty() || !dec_part.bytes().all(|b| b == b'0') {
            return None;
        }
        &clean_int
    } else if clean_int.is_empty() {
        return None;
    } else {
        &clean_int
    };
    let abs_val = int_slice.parse::<u64>().ok()?;
    Some((is_neg, abs_val))
}

/// Extended `parse_lax_decimal_int_i64` supporting scientific notation via `exp_rep` and `ignore_case`.
pub(crate) fn parse_lax_decimal_int_i64_with_exp(
    s: &str,
    decimal_sep: &str,
    grouping_sep: &str,
    exp_rep: Option<&str>,
    ignore_case: bool,
) -> Option<i64> {
    let (is_neg, abs_val) =
        parse_lax_decimal_abs_u64(s, decimal_sep, grouping_sep, exp_rep, ignore_case)?;
    if is_neg {
        let max_neg = (i64::MAX as u64).saturating_add(1);
        if abs_val > max_neg {
            None
        } else if abs_val == max_neg {
            Some(i64::MIN)
        } else {
            (abs_val as i64).checked_neg()
        }
    } else if abs_val > i64::MAX as u64 {
        None
    } else {
        Some(abs_val as i64)
    }
}

/// Extended lax decimal uint parser supporting scientific notation via `exp_rep` and `ignore_case`.
pub(crate) fn parse_lax_decimal_uint_u64_with_exp(
    s: &str,
    decimal_sep: &str,
    grouping_sep: &str,
    exp_rep: Option<&str>,
    ignore_case: bool,
) -> Option<u64> {
    let (is_neg, abs_val) =
        parse_lax_decimal_abs_u64(s, decimal_sep, grouping_sep, exp_rep, ignore_case)?;
    if is_neg && abs_val > 0 {
        None
    } else {
        Some(abs_val)
    }
}

#[cfg(test)]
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

/// Decoded special or normalized finite float representation before target width parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ParsedFloat {
    NaN,
    PosInf,
    NegInf,
    Finite { is_neg: bool, repr: String },
}

impl ParsedFloat {
    /// Parses directly into `f32` without double rounding through `f64`.
    pub(crate) fn into_f32(self) -> Option<f32> {
        match self {
            Self::NaN => Some(f32::NAN),
            Self::PosInf => Some(f32::INFINITY),
            Self::NegInf => Some(f32::NEG_INFINITY),
            Self::Finite { is_neg, repr } => {
                let v = repr.parse::<f32>().ok()?;
                if !v.is_finite() {
                    return None;
                }
                Some(if is_neg { -v } else { v })
            }
        }
    }

    /// Parses directly into `f64`.
    pub(crate) fn into_f64(self) -> Option<f64> {
        match self {
            Self::NaN => Some(f64::NAN),
            Self::PosInf => Some(f64::INFINITY),
            Self::NegInf => Some(f64::NEG_INFINITY),
            Self::Finite { is_neg, repr } => {
                let v = repr.parse::<f64>().ok()?;
                if !v.is_finite() {
                    return None;
                }
                Some(if is_neg { -v } else { v })
            }
        }
    }
}

#[cfg(test)]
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

pub(crate) fn parse_flexible_float_with_props(
    s: &str,
    decimal_sep: &str,
    grouping_sep: &str,
    nan_rep: Option<&str>,
    inf_rep: Option<&str>,
    exp_rep: Option<&str>,
    ignore_case: bool,
) -> Option<ParsedFloat> {
    use alloc::string::ToString;
    let eff_dec_sep = effective_decimal_sep(decimal_sep, grouping_sep);
    let clean = s.trim();
    if let Some(special) = match_special_inf_nan(clean, nan_rep, inf_rep, ignore_case, true, true, true) {
        return Some(special);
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
    let (mant_raw, exp_tail_opt) =
        split_exponent_parts(core, exp_rep, eff_dec_sep, ignore_case, false)?;
    let (int_slice, dec_tail) = if let Some((idx, _)) = find_decimal_sep_in(mant_raw, eff_dec_sep) {
        (mant_raw.get(..idx)?, Some(mant_raw.get(idx..)?))
    } else {
        (mant_raw, None)
    };
    let without_grp = if !grouping_sep.is_empty() && int_slice.contains(grouping_sep) {
        let clean_int = int_slice.replace(grouping_sep, "");
        if let Some(tail) = dec_tail {
            alloc::format!("{}{}", clean_int, tail)
        } else {
            clean_int
        }
    } else {
        mant_raw.to_string()
    };
    if !eff_dec_sep.is_empty()
        && !decimal_sep_contains(eff_dec_sep, ".")
        && grouping_sep != "."
        && without_grp.contains('.')
    {
        return None;
    }
    let norm_dec = if let Some((idx, sep_len)) = find_decimal_sep_in(&without_grp, eff_dec_sep) {
        let matched = without_grp.get(idx..idx.saturating_add(sep_len)).unwrap_or("");
        if matched != "." && !matched.is_empty() {
            let mut out = String::with_capacity(without_grp.len());
            out.push_str(without_grp.get(..idx).unwrap_or(""));
            out.push('.');
            out.push_str(without_grp.get(idx.saturating_add(sep_len)..).unwrap_or(""));
            out
        } else {
            without_grp
        }
    } else {
        without_grp
    };
    let (dec_i, dec_f_opt) = match norm_dec.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (norm_dec.as_str(), None),
    };
    let mant_ok = (!dec_i.is_empty() || dec_f_opt.is_some_and(|f| !f.is_empty()))
        && dec_i.bytes().all(|b| b.is_ascii_digit())
        && dec_f_opt.is_none_or(|f| f.bytes().all(|b| b.is_ascii_digit()));
    if !mant_ok {
        return None;
    }
    if let Some(exp_tail) = exp_tail_opt {
        let exp_digits = exp_tail.strip_prefix(['+', '-']).unwrap_or(exp_tail);
        if exp_digits.is_empty() || !exp_digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    let norm_exp = if let Some(exp_tail) = exp_tail_opt {
        alloc::format!("{}E{}", norm_dec, exp_tail)
    } else {
        norm_dec
    };
    if !norm_exp
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_digit() || b == b'.')
    {
        return None;
    }
    Some(ParsedFloat::Finite {
        is_neg,
        repr: norm_exp,
    })
}

#[cfg(test)]
pub(crate) fn parse_flexible_f64_with_props(
    s: &str,
    decimal_sep: &str,
    grouping_sep: &str,
    nan_rep: Option<&str>,
    inf_rep: Option<&str>,
    exp_rep: Option<&str>,
    ignore_case: bool,
) -> Option<f64> {
    parse_flexible_float_with_props(s, decimal_sep, grouping_sep, nan_rep, inf_rep, exp_rep, ignore_case)
        .and_then(ParsedFloat::into_f64)
}



pub(crate) use crate::kernel::shared::numbers::*;
/// Validates strict integer syntax (with optional scientific notation) and returns `(is_neg, abs_val_u64)`.
#[allow(clippy::too_many_arguments)]
fn parse_strict_int_abs(
    s: &str,
    pattern: Option<&str>,
    compiled_pattern: Option<&crate::schema::semantic::CompiledNumberPattern>,
    decimal_sep: &str,
    grouping_sep: &str,
    pad_char: Option<&str>,
    trim_kind: TextTrimKind,
    exp_rep: Option<&str>,
    ignore_case: bool,
) -> Option<(bool, u64)> {
    let compiled_cow = resolve_compiled_pattern(pattern, compiled_pattern);
    let compiled_ref = compiled_cow.as_deref();
    let had_outer_ws = has_outer_whitespace(s);
    let mut clean = s;
    if trim_kind != TextTrimKind::None {
        if let Some(pad) = pad_char {
            if !pad.is_empty() {
                clean = trim_pad_directional(clean, pad, trim_kind);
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

    let mut scale_pow10: i32 = 0;
    let (is_neg, body_str, grouping_size) = if let Some(c_pat) = compiled_ref {
        let m = resolve_pattern_affixes_and_sign_compiled(
            clean,
            c_pat,
            had_outer_ws,
            trim_kind,
            pad_char,
            true,
        )?;
        scale_pow10 = m.scale_pow10;
        (m.is_neg, m.body_str, m.strict_grp_size)
    } else {
        if had_outer_ws
            && (trim_kind == TextTrimKind::None || pad_char.is_none_or(|p| !p.contains(' ')))
        {
            return None;
        }
        let (is_negative, rest) = if let Some(stripped) = clean.strip_prefix('-') {
            (true, stripped)
        } else if clean.starts_with('+') {
            return None;
        } else {
            (false, clean)
        };
        (is_negative, rest, None)
    };

    let eff_dec_sep = effective_decimal_sep(decimal_sep, grouping_sep);
    if has_outer_whitespace(body_str) {
        return None;
    }
    if body_str.is_empty() {
        return None;
    }

    let has_vp = compiled_ref.is_some_and(|c| c.has_vp);
    if has_vp
        && ((grouping_sep != "." && body_str.contains('.'))
            || find_decimal_sep_in(body_str, eff_dec_sep).is_some())
    {
        return None;
    }

    let (mant_str, exp_tail_opt) =
        split_exponent_parts(body_str, exp_rep, eff_dec_sep, ignore_case, true)?;
    let pat_has_exp = compiled_ref.is_some_and(|c| c.has_exp);
    if let Some(exp_tail) = exp_tail_opt {
        if has_vp || (compiled_ref.is_some() && !pat_has_exp) {
            return None;
        }
        let pat_exp_plus = compiled_ref.is_some_and(|c| c.exp_requires_plus);
        if pat_exp_plus && !exp_tail.starts_with(['+', '-']) {
            return None;
        }
        if !pat_exp_plus && exp_rep != Some("") && exp_tail.starts_with('+') {
            return None;
        }
        let exp_digits = exp_tail.strip_prefix(['+', '-']).unwrap_or(exp_tail);
        if exp_digits.is_empty() || !exp_digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }

    let (int_part, dec_part) = if let Some((idx, sep_len)) = find_decimal_sep_in(mant_str, eff_dec_sep)
    {
        (
            mant_str.get(..idx).unwrap_or(""),
            Some(mant_str.get(idx.saturating_add(sep_len)..).unwrap_or("")),
        )
    } else {
        (mant_str, None)
    };

    let pat_has_decimal = compiled_ref.is_some_and(crate::schema::semantic::CompiledNumberPattern::has_decimal);
    let pat_ends_dot = compiled_ref.is_some_and(crate::schema::semantic::CompiledNumberPattern::ends_with_dot);
    if let Some(dec) = dec_part {
        if !pat_has_decimal {
            return None;
        }
        if exp_tail_opt.is_none() && dec.chars().any(|c| c != '0') {
            return None;
        }
        if exp_tail_opt.is_some() && dec.chars().any(|c| !c.is_ascii_digit()) {
            return None;
        }
        if dec.is_empty() && !pat_ends_dot {
            return None;
        }
    }
    if !grouping_sep.is_empty()
        && int_part.contains(grouping_sep)
        && compiled_ref.is_some()
        && grouping_size.is_none()
    {
        return None;
    }
    let v_scale_opt = compiled_ref.and_then(|c| c.v_scale()).filter(|&v| v > 0);
    if !pat_has_exp && !grouping_sep.is_empty() && !int_part.contains(grouping_sep) {
        if let Some((prim, _)) = grouping_size {
            let eff_int_len = if let Some(v_scale) = v_scale_opt {
                int_part.len().saturating_sub(v_scale)
            } else {
                int_part.len()
            };
            if int_part.bytes().all(|b| b.is_ascii_digit()) && eff_int_len > prim {
                return None;
            }
        }
    }

    let clean_int = if let Some(v_scale) = v_scale_opt {
        validate_and_clean_v_grouping(int_part, grouping_sep, grouping_size, v_scale)?
    } else {
        validate_and_clean_integer_grouping(int_part, grouping_sep, grouping_size)?
    };
    let mut normalized = if has_vp {
        if let Some(c_pat) = compiled_ref {
            apply_virtual_decimal_and_scaling_kind(&clean_int, c_pat.body_kind)
        } else {
            clean_int
        }
    } else if let Some(dec) = dec_part {
        if dec.is_empty() {
            clean_int
        } else {
            alloc::format!("{}.{}", clean_int, dec)
        }
    } else {
        clean_int
    };
    if let Some(exp_tail) = exp_tail_opt {
        normalized = alloc::format!("{}E{}", normalized, exp_tail);
    }
    if scale_pow10 > 0 {
        normalized = scale_decimal_str_pow10(&normalized, scale_pow10.saturating_neg());
    }
    if normalized.contains('E') {
        normalized = super::rounding::expand_exponent_checked(&normalized, 20)?;
    }
    let final_int = if let Some((ni, nf)) = normalized.split_once('.') {
        if nf.bytes().any(|b| b != b'0') {
            return None;
        }
        ni
    } else {
        normalized.as_str()
    };
    let abs_val = final_int.parse::<u64>().ok()?;
    Some((is_neg, abs_val))
}

#[cfg(test)]
pub(crate) fn parse_strict_int_i64(
    s: &str,
    pattern: Option<&str>,
    decimal_sep: &str,
    grouping_sep: &str,
    pad_char: Option<&str>,
    trim_kind: TextTrimKind,
) -> Option<i64> {
    parse_strict_int_i64_with_exp(
        s,
        pattern,
        decimal_sep,
        grouping_sep,
        pad_char,
        trim_kind,
        None,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn parse_strict_int_i64_with_compiled(
    s: &str,
    pattern: Option<&str>,
    compiled_pattern: Option<&crate::schema::semantic::CompiledNumberPattern>,
    decimal_sep: &str,
    grouping_sep: &str,
    pad_char: Option<&str>,
    trim_kind: TextTrimKind,
    exp_rep: Option<&str>,
    ignore_case: bool,
) -> Option<i64> {
    let (is_neg, abs_val) = parse_strict_int_abs(
        s,
        pattern,
        compiled_pattern,
        decimal_sep,
        grouping_sep,
        pad_char,
        trim_kind,
        exp_rep,
        ignore_case,
    )?;
    if is_neg {
        let max_neg_abs = (i64::MAX as u64).saturating_add(1);
        if abs_val > max_neg_abs {
            None
        } else if abs_val == max_neg_abs {
            Some(i64::MIN)
        } else {
            (abs_val as i64).checked_neg()
        }
    } else if abs_val > i64::MAX as u64 {
        None
    } else {
        Some(abs_val as i64)
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn parse_strict_int_i64_with_exp(
    s: &str,
    pattern: Option<&str>,
    decimal_sep: &str,
    grouping_sep: &str,
    pad_char: Option<&str>,
    trim_kind: TextTrimKind,
    exp_rep: Option<&str>,
    ignore_case: bool,
) -> Option<i64> {
    parse_strict_int_i64_with_compiled(
        s,
        pattern,
        None,
        decimal_sep,
        grouping_sep,
        pad_char,
        trim_kind,
        exp_rep,
        ignore_case,
    )
}

#[cfg(test)]
pub(crate) fn parse_strict_uint_u64(
    s: &str,
    pattern: Option<&str>,
    decimal_sep: &str,
    grouping_sep: &str,
    pad_char: Option<&str>,
    trim_kind: TextTrimKind,
) -> Option<u64> {
    parse_strict_uint_u64_with_exp(
        s,
        pattern,
        decimal_sep,
        grouping_sep,
        pad_char,
        trim_kind,
        None,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn parse_strict_uint_u64_with_compiled(
    s: &str,
    pattern: Option<&str>,
    compiled_pattern: Option<&crate::schema::semantic::CompiledNumberPattern>,
    decimal_sep: &str,
    grouping_sep: &str,
    pad_char: Option<&str>,
    trim_kind: TextTrimKind,
    exp_rep: Option<&str>,
    ignore_case: bool,
) -> Option<u64> {
    let (is_neg, abs_val) = parse_strict_int_abs(
        s,
        pattern,
        compiled_pattern,
        decimal_sep,
        grouping_sep,
        pad_char,
        trim_kind,
        exp_rep,
        ignore_case,
    )?;
    if is_neg && abs_val > 0 {
        None
    } else {
        Some(abs_val)
    }
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn parse_strict_uint_u64_with_exp(
    s: &str,
    pattern: Option<&str>,
    decimal_sep: &str,
    grouping_sep: &str,
    pad_char: Option<&str>,
    trim_kind: TextTrimKind,
    exp_rep: Option<&str>,
    ignore_case: bool,
) -> Option<u64> {
    parse_strict_uint_u64_with_compiled(
        s,
        pattern,
        None,
        decimal_sep,
        grouping_sep,
        pad_char,
        trim_kind,
        exp_rep,
        ignore_case,
    )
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

/// Matches a bare or affix-stripped `NaN` or `Infinity` token against configured reps.
pub(crate) fn match_special_inf_nan(
    candidate: &str,
    nan_rep: Option<&str>,
    inf_rep: Option<&str>,
    ignore_case: bool,
    allow_nan: bool,
    allow_inf: bool,
    allow_bare_signs: bool,
) -> Option<ParsedFloat> {
    if allow_nan {
        let eff_nan = nan_rep.unwrap_or("NaN");
        if !eff_nan.is_empty()
            && (candidate == eff_nan
                || (ignore_case && crate::expr::properties::entities::eq_ignore_case(candidate, eff_nan)))
        {
            return Some(ParsedFloat::NaN);
        }
    }
    if allow_inf {
        let allow_default_inf = inf_rep.is_none();
        let eff_inf = inf_rep.unwrap_or("Infinity");
        if !eff_inf.is_empty() {
            let eq_inf = |a: &str, b: &str| {
                a == b || (ignore_case && crate::expr::properties::entities::eq_ignore_case(a, b))
            };
            let matches_pos_custom = eq_inf(candidate, eff_inf)
                || (allow_bare_signs && eq_inf(candidate, &alloc::format!("+{}", eff_inf)));
            let matches_pos_default = allow_default_inf
                && (eq_inf(candidate, "INF")
                    || eq_inf(candidate, "Inf")
                    || (allow_bare_signs
                        && (eq_inf(candidate, "+INF") || eq_inf(candidate, "+Inf"))));
            if matches_pos_custom || matches_pos_default {
                return Some(ParsedFloat::PosInf);
            }
            if allow_bare_signs {
                let matches_neg_custom = eq_inf(candidate, &alloc::format!("-{}", eff_inf));
                let matches_neg_default = allow_default_inf
                    && (eq_inf(candidate, "-INF") || eq_inf(candidate, "-Inf"));
                if matches_neg_custom || matches_neg_default {
                    return Some(ParsedFloat::NegInf);
                }
            }
        }
    }
    None
}

pub(crate) fn parse_strict_float_with_compiled(
    s: &str,
    pattern: Option<&str>,
    compiled_pattern: Option<&crate::schema::semantic::CompiledNumberPattern>,
    decimal_sep: &str,
    grouping_sep: &str,
    opts: StrictFloatOptions<'_>,
) -> Option<ParsedFloat> {
    let compiled_cow = resolve_compiled_pattern(pattern, compiled_pattern);
    let compiled_ref = compiled_cow.as_deref();
    let StrictFloatOptions {
        nan_rep,
        inf_rep,
        exp_rep,
        ignore_case,
        pad_char,
        trim_kind,
    } = opts;
    let had_outer_ws = has_outer_whitespace(s);
    let mut clean = s;
    if trim_kind != TextTrimKind::None {
        if let Some(pad) = pad_char {
            if !pad.is_empty() {
                clean = trim_pad_directional(clean, pad, trim_kind);
            }
        }
    }
    if clean.is_empty() {
        return None;
    }

    let eff_ws_ok = !had_outer_ws
        || (trim_kind != TextTrimKind::None && pad_char.is_some_and(|p| p.contains(' ')));
    if compiled_ref.is_none() {
        if !eff_ws_ok {
            return None;
        }
        if let Some(special) = match_special_inf_nan(clean, nan_rep, inf_rep, ignore_case, true, true, true) {
            return Some(special);
        }
    } else if eff_ws_ok {
        // NaN is unsigned and ignores pattern affixes per ICU/DFDL §13.6; do NOT match Infinity here.
        if let Some(special) = match_special_inf_nan(clean, nan_rep, inf_rep, ignore_case, true, false, false) {
            return Some(special);
        }
    }

    let mut scale_pow10: i32 = 0;
    let (is_neg, body_str, grouping_size) = if let Some(c_pat) = compiled_ref {
        let m = resolve_pattern_affixes_and_sign_compiled(
            clean,
            c_pat,
            had_outer_ws,
            trim_kind,
            pad_char,
            true,
        )?;
        scale_pow10 = m.scale_pow10;
        (m.is_neg, m.body_str, m.strict_grp_size)
    } else {
        let (is_negative, rest) = if let Some(stripped) = clean.strip_prefix('-') {
            (true, stripped)
        } else if clean.starts_with('+') {
            return None;
        } else {
            (false, clean)
        };
        (is_negative, rest, None)
    };

    let eff_dec_sep = effective_decimal_sep(decimal_sep, grouping_sep);
    if has_outer_whitespace(body_str) {
        return None;
    }
    if body_str.is_empty() {
        return None;
    }

    // Infinity obeys pattern affixes and sign subpatterns; NaN does NOT take pattern affixes.
    if compiled_ref.is_some() {
        if let Some(special) =
            match_special_inf_nan(body_str, nan_rep, inf_rep, ignore_case, false, true, false)
        {
            return Some(match special {
                ParsedFloat::PosInf if is_neg => ParsedFloat::NegInf,
                other => other,
            });
        }
    }

    let has_vp = compiled_ref.is_some_and(|c| c.has_vp);
    let (mant_str, exp_tail_opt) =
        split_exponent_parts(body_str, exp_rep, eff_dec_sep, ignore_case, true)?;
    let pat_has_exp = compiled_ref.is_some_and(|c| c.has_exp);
    if let Some(exp_tail) = exp_tail_opt {
        if has_vp || (compiled_ref.is_some() && !pat_has_exp) {
            return None;
        }
        let pat_exp_plus = compiled_ref.is_some_and(|c| c.exp_requires_plus);
        if pat_exp_plus && !exp_tail.starts_with(['+', '-']) {
            return None;
        }
        if !pat_exp_plus && exp_rep != Some("") && exp_tail.starts_with('+') {
            return None;
        }
        let exp_digits = exp_tail.strip_prefix(['+', '-']).unwrap_or(exp_tail);
        if exp_digits.is_empty() || !exp_digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }

    let (int_part, dec_part) =
        if let Some((idx, sep_len)) = find_decimal_sep_in(mant_str, eff_dec_sep) {
            (
                mant_str.get(..idx).unwrap_or(""),
                Some(mant_str.get(idx.saturating_add(sep_len)..).unwrap_or("")),
            )
        } else {
            (mant_str, None)
        };

    if has_vp && dec_part.is_some() {
        return None;
    }

    if !grouping_sep.is_empty()
        && int_part.contains(grouping_sep)
        && compiled_ref.is_some()
        && grouping_size.is_none()
    {
        return None;
    }
    let v_scale_opt = compiled_ref.and_then(|c| c.v_scale()).filter(|&v| v > 0);
    if !pat_has_exp && !grouping_sep.is_empty() && !int_part.contains(grouping_sep) {
        if let Some((prim, _)) = grouping_size {
            let eff_int_len = if let Some(v_scale) = v_scale_opt {
                int_part.len().saturating_sub(v_scale)
            } else {
                int_part.len()
            };
            if int_part.bytes().all(|b| b.is_ascii_digit()) && eff_int_len > prim {
                return None;
            }
        }
    }

    let clean_int = if let Some(v_scale) = v_scale_opt {
        validate_and_clean_v_grouping(int_part, grouping_sep, grouping_size, v_scale)?
    } else {
        validate_and_clean_integer_grouping(int_part, grouping_sep, grouping_size)?
    };

    let mut full_norm = if has_vp {
        if let Some(c_pat) = compiled_ref {
            apply_virtual_decimal_and_scaling_kind(&clean_int, c_pat.body_kind)
        } else {
            clean_int
        }
    } else {
        clean_int
    };
    // When pattern is None, default pattern "#,##0.###" allows a decimal separator with >= 1 fraction digit.
    let pat_has_decimal = compiled_ref.is_none_or(crate::schema::semantic::CompiledNumberPattern::has_decimal);
    let pat_ends_dot = compiled_ref.is_some_and(crate::schema::semantic::CompiledNumberPattern::ends_with_dot);
    if let Some(frac) = dec_part {
        if !pat_has_decimal
            || (frac.is_empty() && !pat_ends_dot)
            || (int_part.is_empty() && frac.is_empty())
            || frac.chars().any(|c| !c.is_ascii_digit())
        {
            return None;
        }
        full_norm.push('.');
        full_norm.push_str(frac);
    }
    if let Some(exp_tail) = exp_tail_opt {
        full_norm.push('E');
        full_norm.push_str(exp_tail);
    }

    if !full_norm
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_digit() || b == b'.')
    {
        return None;
    }
    if scale_pow10 > 0 {
        full_norm = scale_decimal_str_pow10(&full_norm, scale_pow10.saturating_neg());
    }
    Some(ParsedFloat::Finite {
        is_neg,
        repr: full_norm,
    })
}

#[cfg(test)]
pub(crate) fn parse_strict_float(
    s: &str,
    pattern: Option<&str>,
    decimal_sep: &str,
    grouping_sep: &str,
    opts: StrictFloatOptions<'_>,
) -> Option<ParsedFloat> {
    parse_strict_float_with_compiled(s, pattern, None, decimal_sep, grouping_sep, opts)
}

#[cfg(test)]
pub(crate) fn parse_strict_f64(
    s: &str,
    pattern: Option<&str>,
    decimal_sep: &str,
    grouping_sep: &str,
    opts: StrictFloatOptions<'_>,
) -> Option<f64> {
    parse_strict_float(s, pattern, decimal_sep, grouping_sep, opts).and_then(ParsedFloat::into_f64)
}

#[cfg(test)]
pub(crate) fn parse_strict_f32(
    s: &str,
    pattern: Option<&str>,
    decimal_sep: &str,
    grouping_sep: &str,
    opts: StrictFloatOptions<'_>,
) -> Option<f32> {
    parse_strict_float(s, pattern, decimal_sep, grouping_sep, opts).and_then(ParsedFloat::into_f32)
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


#[cfg(test)]
mod tests;
