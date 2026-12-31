//! Text-number normalization pipeline, grouping validators, and `V`/`P` virtual-decimal scaling.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_sir::semantic::{compute_dual_grouping_sizes, CompiledNumberPattern, NumberBodyKind};
use dfdl_sir::types::TextTrimKind;

use super::affixes::{
    resolve_pattern_affixes_and_sign_compiled, split_exponent_parts, trim_pad_directional,
};
use super::{has_outer_whitespace, resolve_compiled_pattern, scale_decimal_str_pow10};


/// Test helper normalizing a text number string using lax policy (`strict = false`) and default
/// `'E'`/`'e'` exponent handling.
///
/// # Arguments
///
/// - `s`: Raw input text number field.
/// - `pattern`: Optional `dfdl:textNumberPattern` string.
/// - `decimal_sep`: Configured `dfdl:textStandardDecimalSeparator` string.
/// - `grouping_sep`: Configured `dfdl:textStandardGroupingSeparator` string.
/// - `pad_char`: Optional `dfdl:textPadChar` string.
/// - `trim_kind`: Active `dfdl:textTrimKind` mode.
///
/// # Returns
///
/// `Some((is_neg, normalized_ascii))` on success, or `None` if parsing fails.
#[cfg(any(test, feature = "test-helpers"))]
#[doc(hidden)]
pub fn normalize_text_number(
    s: &str,
    pattern: Option<&str>,
    decimal_sep: &str,
    grouping_sep: &str,
    pad_char: Option<&str>,
    trim_kind: TextTrimKind,
) -> Option<(bool, String)> {
    normalize_text_number_with_policy(
        s,
        pattern,
        decimal_sep,
        grouping_sep,
        pad_char,
        trim_kind,
        false,
    )
}


/// Inserts `grouping_sep` into `int_part` according to the primary and secondary grouping
/// intervals defined in `pat_slice`.
///
/// Supports both uniform grouping (e.g., `#,##0` -> groups of 3) and dual Indian-style grouping
/// (e.g., `#,##,##0` -> primary group of 3 on the right, secondary groups of 2 to the left).
///
/// # Arguments
///
/// - `int_part`: Unsigned integer digit string without existing grouping separators.
/// - `pat_slice`: Positive subpattern body slice inspected for `,` grouping positions.
/// - `grouping_sep`: Effective `dfdl:textStandardGroupingSeparator` string to insert.
///
/// # Returns
///
/// `int_part` with `grouping_sep` inserted at group boundaries, or `int_part` unchanged if
/// `pat_slice` has no `,`, `grouping_sep` is empty, or `int_part` has at most `prim` characters.
///
/// # Edge Cases
///
/// - Uses `chars().collect()` so multi-byte characters in `int_part` or `grouping_sep` cannot split
///   UTF-8 code points.
/// - Defaults primary size to `3` if `,` is present without an explicit computed size, and defaults
///   secondary size to `prim` when only one `,` interval exists.
///
/// # Examples
///
/// ```text
/// format_grouped_integer("1234567".into(), "#,##0", ",")    == "1,234,567"
/// format_grouped_integer("1234567".into(), "#,##,##0", ",") == "12,34,567"
/// format_grouped_integer("123".into(), "#,##0", ",")        == "123"
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
pub fn format_grouped_integer(int_part: String, pat_slice: &str, grouping_sep: &str) -> String {
    // No grouping needed when the pattern specifies no ',' or the separator is empty.
    if !pat_slice.contains(',') || grouping_sep.is_empty() {
        return int_part;
    }
    let (prim_opt, sec_opt) = compute_dual_grouping_sizes(pat_slice);
    let prim = prim_opt.unwrap_or(3);
    let sec = sec_opt.unwrap_or(prim);
    let chars: Vec<char> = int_part.chars().collect();
    let len = chars.len();
    // Digits fitting within the rightmost primary group require no separator.
    if len <= prim {
        return int_part;
    }
    // Split off the rightmost `prim` characters; remaining prefix digits are grouped by `sec`.
    let split_idx = len.saturating_sub(prim);
    let left = chars.get(..split_idx).unwrap_or(&[]);
    let right = chars.get(split_idx..).unwrap_or(&[]);
    let mut left_chunks = Vec::new();
    let mut curr_end = left.len();
    // Slice `left` right-to-left in chunks of `sec` (the leftmost chunk may be shorter than `sec`).
    while curr_end > 0 {
        let start = curr_end.saturating_sub(sec);
        let chunk: String = left.get(start..curr_end).unwrap_or(&[]).iter().collect();
        left_chunks.push(chunk);
        curr_end = start;
    }
    // Restore left-to-right order, join with `grouping_sep`, and append the primary right group.
    left_chunks.reverse();
    let mut out = left_chunks.join(grouping_sep);
    out.push_str(grouping_sep);
    let right_str: String = right.iter().collect();
    out.push_str(&right_str);
    out
}


/// Normalizes a text number string according to `pattern`, `decimal_sep`, `grouping_sep`, and
/// trimming policy without custom `exp_rep` or case-insensitivity overrides.
///
/// Convenience wrapper around `normalize_text_number_with_opts` passing `exp_rep = None` and
/// `ignore_case = false`.
///
/// # Arguments
///
/// - `s`: Raw input text number field.
/// - `pattern`: Optional `dfdl:textNumberPattern` string.
/// - `decimal_sep`: Configured `dfdl:textStandardDecimalSeparator` string.
/// - `grouping_sep`: Configured `dfdl:textStandardGroupingSeparator` string.
/// - `pad_char`: Optional `dfdl:textPadChar` string.
/// - `trim_kind`: Active `dfdl:textTrimKind` mode.
/// - `strict`: `true` for `textNumberCheckPolicy="strict"`, `false` for `"lax"`.
///
/// # Returns
///
/// `Some((is_neg, normalized_ascii))` on success, or `None` if `s` violates pattern or policy rules.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
#[cfg(any(test, feature = "test-helpers"))]
#[doc(hidden)]
pub fn normalize_text_number_with_policy(
    s: &str,
    pattern: Option<&str>,
    decimal_sep: &str,
    grouping_sep: &str,
    pad_char: Option<&str>,
    trim_kind: TextTrimKind,
    strict: bool,
) -> Option<(bool, String)> {
    normalize_text_number_with_opts(
        s,
        &NormalizeTextNumberOpts {
            pattern,
            compiled_pattern: None,
            decimal_sep,
            grouping_sep,
            pad_char,
            trim_kind,
            strict,
            exp_rep: None,
            ignore_case: false,
        },
    )
}


/// Options for [`normalize_text_number_with_compiled`] and [`normalize_text_number_with_opts`].
#[derive(Debug, Clone, Copy)]
pub struct NormalizeTextNumberOpts<'a> {
    /// Optional raw `dfdl:textNumberPattern` string.
    pub pattern: Option<&'a str>,
    /// Optional pre-compiled `CompiledNumberPattern` metadata.
    pub compiled_pattern: Option<&'a CompiledNumberPattern>,
    /// Active `dfdl:textStandardDecimalSeparator` literal.
    pub decimal_sep: &'a str,
    /// Active `dfdl:textStandardGroupingSeparator` literal.
    pub grouping_sep: &'a str,
    /// Optional `dfdl:textNumberPadCharacter` string.
    pub pad_char: Option<&'a str>,
    /// Active `dfdl:textTrimKind`.
    pub trim_kind: TextTrimKind,
    /// `true` when `dfdl:textNumberCheckPolicy="strict"`.
    pub strict: bool,
    /// Optional `dfdl:textStandardExponentRep` string.
    pub exp_rep: Option<&'a str>,
    /// `true` when `dfdl:ignoreCase="yes"`.
    pub ignore_case: bool,
}


/// Inputs to strict/lax integer grouping validation and stripping.
struct GroupingValidationCtx<'a> {
    compiled_ref: Option<&'a CompiledNumberPattern>,
    int_slice: &'a str,
    mant_slice: &'a str,
    dec_tail: Option<&'a str>,
    frac_slice_opt: Option<&'a str>,
    grouping_sep: &'a str,
    strict_grp_size: Option<(usize, usize)>,
    v_scale_opt: Option<usize>,
    pat_has_exp: bool,
    strict: bool,
}

/// Validates (in strict mode) and strips grouping separators on the mantissa integer portion.
fn validate_and_strip_grouping(ctx: &GroupingValidationCtx<'_>) -> Option<String> {
    let GroupingValidationCtx {
        compiled_ref,
        int_slice,
        mant_slice,
        dec_tail,
        frac_slice_opt,
        grouping_sep,
        strict_grp_size,
        v_scale_opt,
        pat_has_exp,
        strict,
    } = *ctx;
    use alloc::string::ToString;
    let res =
 if strict {
        // In strict mode, validate decimal point presence and non-empty fraction rules first.
        if let Some(frac_slice) = frac_slice_opt {
            let pat_has_decimal = compiled_ref.is_none_or(CompiledNumberPattern::has_decimal);
            let pat_ends_dot = compiled_ref.is_some_and(CompiledNumberPattern::ends_with_dot);
            if !pat_has_decimal
                || (frac_slice.is_empty() && !pat_ends_dot)
                || (int_slice.is_empty() && frac_slice.is_empty())
            {
                return None;
            }
        }
        // Validate grouping separator placement before removing separators (T2-P0-6).
        if !grouping_sep.is_empty()
            && int_slice.contains(grouping_sep)
            && compiled_ref.is_some()
            && strict_grp_size.is_none()
        {
            return None;
        }
        // In strict mode, grouped patterns require grouping separators when integer digits exceed primary size.
        if !pat_has_exp && !grouping_sep.is_empty() && !int_slice.contains(grouping_sep) {
            if let Some((prim, _)) = strict_grp_size {
                let eff_int_len = if let Some(v_scale) = v_scale_opt {
                    int_slice.len().saturating_sub(v_scale)
                } else {
                    int_slice.len()
                };
                if int_slice.bytes().all(|b| b.is_ascii_digit()) && eff_int_len > prim {
                    return None;
                }
            }
        }
        // Dispatch to virtual-decimal-aware or standard integer grouping validator.
        let clean_int = if let Some(v_scale) = v_scale_opt {
            validate_and_clean_v_grouping(int_slice, grouping_sep, strict_grp_size, v_scale)?
        } else {
            validate_and_clean_integer_grouping(int_slice, grouping_sep, strict_grp_size)?
        };
        if let Some(tail) = dec_tail {
            alloc::format!("{}{}", clean_int, tail)
        } else {
            clean_int
        }
    } else if !grouping_sep.is_empty() && int_slice.contains(grouping_sep) {
        // Lax mode: strip grouping separators from integer digits without enforcing group widths,
        // while still rejecting grouping separators inside virtual `V` fractional digits.
        let clean_int = if let Some(v_scale) = v_scale_opt {
            let char_count = int_slice.chars().count();
            if char_count <= v_scale {
                return None;
            }
            let split_byte = int_slice
                .char_indices()
                .nth(char_count.saturating_sub(v_scale))
                .map_or(int_slice.len(), |(idx, _)| idx);
            let raw_int = int_slice.get(..split_byte).unwrap_or("");
            let raw_vfrac = int_slice.get(split_byte..).unwrap_or("");
            if raw_vfrac.contains(grouping_sep) {
                return None;
            }
            alloc::format!("{}{}", raw_int.replace(grouping_sep, ""), raw_vfrac)
        } else {
            int_slice.replace(grouping_sep, "")
        };
        if let Some(tail) = dec_tail {
            alloc::format!("{}{}", clean_int, tail)
        } else {
            clean_int
        }
    } else {
        mant_slice.to_string()
    };
    Some(res)
}

/// Normalizes a DFDL text number representation into `(is_neg, canonical_ascii_string)` using
/// optional pre-compiled `CompiledNumberPattern` metadata.
///
/// Executes the complete DFDL text-number normalization pipeline:
/// 1. Resolves compiled pattern metadata (`resolve_compiled_pattern`) and checks outer whitespace.
/// 2. Applies directional `dfdl:textPadChar` trimming (`trim_pad_directional`).
/// 3. Strips matched subpattern affixes, `*<pad_char>` padding, and sign polarity
///    (`resolve_pattern_affixes_and_sign_compiled` or pattern-less sign fallback).
/// 4. Rejects explicit decimal points when `V` or `P` appears in `textNumberPattern` (§13.7.1).
/// 5. Splits and validates optional exponent tails (`split_exponent_parts`).
/// 6. Validates grouping separator placement (strict mode) or strips grouping separators (lax mode),
///    including virtual-fraction boundaries for `V` patterns (`validate_and_clean_v_grouping`,
///    `validate_and_clean_integer_grouping`).
/// 7. Normalizes `decimal_sep` to canonical ASCII `'.'`, applies `V`/`P` virtual scaling, reattaches
///    `'E'<exp>`, and applies `%`/`‰` power-of-10 scaling via `scale_decimal_str_pow10`.
///
/// # Arguments
///
/// - `s`: Raw decoded text field from the input stream.
/// - `pattern`: Optional raw `dfdl:textNumberPattern` string.
/// - `compiled_pattern`: Optional pre-compiled `CompiledNumberPattern` cached in schema IR.
/// - `decimal_sep`: Configured `dfdl:textStandardDecimalSeparator` string (may contain alternatives).
/// - `grouping_sep`: Configured `dfdl:textStandardGroupingSeparator` string.
/// - `pad_char`: Optional `dfdl:textPadChar` string.
/// - `trim_kind`: Active `dfdl:textTrimKind` mode.
/// - `strict`: `true` for `textNumberCheckPolicy="strict"`, `false` for `"lax"`.
/// - `exp_rep`: Optional `dfdl:textStandardExponentRep` string.
/// - `ignore_case`: `true` when `dfdl:ignoreCase="yes"`.
///
/// # Returns
///
/// `Some((is_neg, canonical_ascii))` where `canonical_ascii` is an unsigned ASCII decimal or
/// `'E'`-notation number string ready for numeric parsing, or `None` if any strict or structural
/// check fails.
///
/// # Edge Cases
///
/// - In lax mode when `any_affix_has_whitespace` is true, retries affix matching on the untrimmed
///   input `s` (after directional pad trimming) before falling back to `s.trim()`.
/// - In lax mode with `trim_kind == TextTrimKind::None` and whitespace-only `pad_char`, internal
///   pad-matching whitespace characters are stripped for Apache Daffodil TDML parity.
/// - When `effective_decimal_sep` does not contain `"."` and `grouping_sep != "."`, stray ASCII
///   `'.'` characters are rejected so they cannot be misinterpreted as decimal points.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (`dfdl:textTrimKind`, `dfdl:textPadChar`)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textNumberCheckPolicy`, `textStandard*`)
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`dfdl:textNumberPattern`)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (Virtual decimal `V` and scaling `P`)
pub fn normalize_text_number_with_compiled(
    s: &str,
    opts: &NormalizeTextNumberOpts<'_>,
) -> Option<(bool, String)> {
    let NormalizeTextNumberOpts {
        pattern,
        compiled_pattern,
        decimal_sep,
        grouping_sep,
        pad_char,
        trim_kind,
        strict,
        exp_rep,
        ignore_case,
    } = *opts;
    let compiled_cow = resolve_compiled_pattern(pattern, compiled_pattern);
    let compiled_ref = compiled_cow.as_deref();

    let had_outer_ws = has_outer_whitespace(s);
    // DFDL §13.6: textNumberCheckPolicy="lax" ignores leading/trailing whitespace even when textTrimKind="none".
    let mut clean = if strict { s } else { s.trim() };
    if clean.is_empty() {
        // In lax mode, preserve whitespace-only input if the pattern itself has whitespace affixes.
        if !strict && compiled_ref.is_some_and(|c| c.any_affix_has_whitespace) {
            clean = s;
        } else {
            return None;
        }
    }

    // Stage 2: Apply directional `dfdl:textPadChar` trimming when `textTrimKind` is not `none`.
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

    // Stage 3: Resolve pattern affixes, `*<pad_char>` padding, and sign polarity.
    let mut strict_grp_size: Option<(usize, usize)> = None;
    let mut scale_pow10: i32 = 0;
    let (is_neg, body_str) = if let Some(c_pat) = compiled_ref {
        // In lax mode with whitespace-containing affixes, try matching before `s.trim()` strips
        // leading/trailing spaces that actually belong to a pattern prefix or suffix.
        let untrimmed_match = if !strict && had_outer_ws && c_pat.any_affix_has_whitespace {
            let mut dir_untrimmed = s;
            if trim_kind != TextTrimKind::None {
                if let Some(pad) = pad_char {
                    if !pad.is_empty() {
                        dir_untrimmed = trim_pad_directional(dir_untrimmed, pad, trim_kind);
                    }
                }
            }
            resolve_pattern_affixes_and_sign_compiled(
                dir_untrimmed,
                c_pat,
                had_outer_ws,
                trim_kind,
                pad_char,
                strict,
            )
            // Avoid consuming a leading sign into an affix-matched body when sign should be outer.
            .filter(|m| !m.body_str.trim().starts_with(['+', '-']))
        } else {
            None
        };
        let resolved = match untrimmed_match {
            Some(m) => m,
            None => resolve_pattern_affixes_and_sign_compiled(
                clean,
                c_pat,
                had_outer_ws,
                trim_kind,
                pad_char,
                strict,
            )?,
        };
        strict_grp_size = resolved.strict_grp_size;
        scale_pow10 = resolved.scale_pow10;
        (resolved.is_neg, resolved.body_str)
    } else {
        // Pattern-less path: in strict mode, reject outer whitespace unless space trimming is active.
        if strict
            && had_outer_ws
            && (trim_kind == TextTrimKind::None || pad_char.is_none_or(|p| !p.contains(' ')))
        {
            return None;
        }
        // Without a pattern, strict mode allows only leading '-', while lax also allows '+' and trailing signs.
        let (is_negative, rest) = if let Some(stripped) = clean.strip_prefix('-') {
            (true, stripped)
        } else if let Some(stripped) = clean.strip_prefix('+') {
            if strict {
                return None;
            }
            (false, stripped)
        } else if !strict {
            if let Some(stripped) = clean.strip_suffix('-') {
                (true, stripped)
            } else if let Some(stripped) = clean.strip_suffix('+') {
                (false, stripped)
            } else {
                (false, clean)
            }
        } else {
            (false, clean)
        };
        (is_negative, rest)
    };

    // Stage 4: Strict mode forbids whitespace left between affixes/signs and the numeric body.
    if strict && has_outer_whitespace(body_str) {
        return None;
    }

    let mut body = if strict { body_str } else { body_str.trim() };
    // In lax mode after directional pad trimming, re-trim whitespace around the exposed body (except "0").
    if !strict
        && trim_kind != TextTrimKind::None
        && pad_char.is_some_and(|p| !p.is_empty())
        && body != "0"
    {
        body = body.trim();
    }
    if body.is_empty() {
        return None;
    }

    // Stage 5: Resolve effective decimal separator and enforce DFDL §13.7.1 `V`/`P` decimal prohibition.
    let eff_dec_sep = super::super::format::effective_decimal_sep(decimal_sep, grouping_sep);
    let has_vp = compiled_ref.is_some_and(|c| c.has_vp);
    if has_vp {
        // DFDL §13.7.1: It is a parse error if the data contains an explicit decimal point
        // character when 'V' or 'P' is specified in textNumberPattern.
        if (grouping_sep != "." && body.contains('.'))
            || super::super::format::find_decimal_sep_in(body, eff_dec_sep).is_some()
        {
            return None;
        }
    }

    // Stage 6: Split optional exponent tail and validate pattern exponent rules.
    let (mant_slice, exp_tail_opt) =
        split_exponent_parts(body, exp_rep, eff_dec_sep, ignore_case, strict)?;
    let pat_has_exp = compiled_ref.is_some_and(|c| c.has_exp);
    if let Some(exp_tail) = exp_tail_opt {
        // `V`/`P` patterns never allow exponents; strict non-exponent patterns reject exponents too.
        if has_vp || (strict && compiled_ref.is_some() && !pat_has_exp) {
            return None;
        }
        if strict {
            let pat_exp_plus = compiled_ref.is_some_and(|c| c.exp_requires_plus);
            // `E+0` mandates an explicit '+' or '-' sign on the exponent.
            if pat_exp_plus && !exp_tail.starts_with(['+', '-']) {
                return None;
            }
            // Without `E+0` (and outside `exp_rep=""`), strict mode forbids an unpatterned '+' in exponent.
            if !pat_exp_plus && exp_rep != Some("") && exp_tail.starts_with('+') {
                return None;
            }
        }
        // Exponent digits after optional sign must be non-empty ASCII digits.
        let exp_digits = exp_tail.strip_prefix(['+', '-']).unwrap_or(exp_tail);
        if exp_digits.is_empty() || !exp_digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }

    // Stage 7: Split mantissa into integer slice, decimal tail (including sep), and fraction digits.
    let (int_slice, dec_tail, frac_slice_opt) =
        if let Some((idx, sep_len)) = super::super::format::find_decimal_sep_in(mant_slice, eff_dec_sep) {
            (
                mant_slice.get(..idx)?,
                Some(mant_slice.get(idx..)?),
                Some(mant_slice.get(idx.saturating_add(sep_len)..)?),
            )
        } else {
            (mant_slice, None, None)
        };

    let v_scale_opt = compiled_ref.and_then(|c| c.v_scale()).filter(|&v| v > 0);

    // Stage 8: Validate and strip grouping separators on the integer portion.
    let sanitized_grp = validate_and_strip_grouping(&GroupingValidationCtx {
        compiled_ref,
        int_slice,
        mant_slice,
        dec_tail,
        frac_slice_opt,
        grouping_sep,
        strict_grp_size,
        v_scale_opt,
        pat_has_exp,
        strict,
    })?;

    // Stage 9: Strip lax internal pad-whitespace (TDML parity) and normalize decimal separator to '.'.
    // Intentional Apache Daffodil TDML parity (WhiteSpace.tdml::whiteSpaceDuringLax requires
    // "9 99" with trim_kind=None & pad=" " to parse as 999, whereas SimpleTypes.tdml::whiteSpaceDuringValid*
    // with trim_kind=PadChar rejects "9 99"): strip internal whitespace when pad_char is whitespace under lax trim_kind="none".
    let sanitized_spaces = if !strict {
        if let Some(pad) = pad_char {
            if !pad.is_empty()
                && trim_kind == TextTrimKind::None
                && pad.chars().all(char::is_whitespace)
            {
                sanitized_grp
                    .chars()
                    .filter(|c| !pad.contains(*c))
                    .collect::<String>()
            } else {
                sanitized_grp
            }
        } else {
            sanitized_grp
        }
    } else {
        sanitized_grp
    };

    // Reject stray ASCII '.' when a non-dot decimal separator is configured and '.' is not the grouping sep.
    if !eff_dec_sep.is_empty()
        && !super::super::format::decimal_sep_contains(eff_dec_sep, ".")
        && grouping_sep != "."
        && sanitized_spaces.contains('.')
    {
        return None;
    }
    // Replace matched effective decimal separator alternative (e.g. ',') with canonical ASCII '.'.
    let normalized_dec = if let Some((idx, sep_len)) =
        super::super::format::find_decimal_sep_in(&sanitized_spaces, eff_dec_sep)
    {
        let matched = sanitized_spaces
            .get(idx..idx.saturating_add(sep_len))
            .unwrap_or("");
        if matched != "." && !matched.is_empty() {
            let mut out = String::with_capacity(sanitized_spaces.len());
            out.push_str(sanitized_spaces.get(..idx).unwrap_or(""));
            out.push('.');
            out.push_str(
                sanitized_spaces
                    .get(idx.saturating_add(sep_len)..)
                    .unwrap_or(""),
            );
            out
        } else {
            sanitized_spaces
        }
    } else {
        sanitized_spaces
    };
    // Guard against unsplit 'E'/'e' remaining inside the mantissa (e.g., when custom exp_rep was active).
    if normalized_dec.contains(['E', 'e']) {
        return None;
    }

    // Stage 10: Apply virtual decimal (`V`) or scaling (`P`), reattach `'E'<exp>`, and apply `%`/`‰` scaling.
    let vp_dec = if let Some(c_pat) = compiled_ref {
        if has_vp && !normalized_dec.contains('.') {
            apply_virtual_decimal_and_scaling_kind(&normalized_dec, c_pat.body_kind)
        } else {
            normalized_dec
        }
    } else {
        normalized_dec
    };

    let with_exp = if let Some(exp_tail) = exp_tail_opt {
        alloc::format!("{}E{}", vp_dec, exp_tail)
    } else {
        vp_dec
    };

    // Divide by 10^scale_pow10 on parse when pattern contains `%` (2) or `‰` (3).
    let scaled_dec = if scale_pow10 > 0 {
        scale_decimal_str_pow10(&with_exp, scale_pow10.saturating_neg())
    } else {
        with_exp
    };

    Some((is_neg, scaled_dec))
}


/// Extended `normalize_text_number_with_policy` supporting custom `exp_rep` and `ignore_case`.
///
/// Delegates to `normalize_text_number_with_compiled` with `compiled_pattern = None`, causing the
/// raw `pattern` string (if `Some`) to be leniently compiled per call.
///
/// # Arguments
///
/// - `s`: Raw input text number field.
/// - `pattern`: Optional raw `dfdl:textNumberPattern` string.
/// - `decimal_sep`: Configured `dfdl:textStandardDecimalSeparator` string.
/// - `grouping_sep`: Configured `dfdl:textStandardGroupingSeparator` string.
/// - `pad_char`: Optional `dfdl:textPadChar` string.
/// - `trim_kind`: Active `dfdl:textTrimKind` mode.
/// - `strict`: `true` for `textNumberCheckPolicy="strict"`, `false` for `"lax"`.
/// - `exp_rep`: Optional `dfdl:textStandardExponentRep` string.
/// - `ignore_case`: `true` when `dfdl:ignoreCase="yes"`.
///
/// # Returns
///
/// `Some((is_neg, normalized_ascii))` on success, or `None` if validation or normalization fails.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
pub fn normalize_text_number_with_opts(
    s: &str,
    opts: &NormalizeTextNumberOpts<'_>,
) -> Option<(bool, String)> {
    normalize_text_number_with_compiled(
        s,
        &NormalizeTextNumberOpts {
            compiled_pattern: None,
            ..*opts
        },
    )
}


/// Applies DFDL §13.7.1 virtual decimal point (`V`) and scaling factor (`P`) to an unsigned
/// digit string using pre-classified `NumberBodyKind`.
///
/// - For `VirtualDecimal { v_scale }` (`v_scale > 0`): inserts `'.'` before the last `v_scale`
///   digits, left-padding with `"0."` and zeros when `digits.len() <= v_scale`.
/// - For `ScalingP { p_left, p_right, digit_slots }`:
///   - When `p_left > 0` (e.g., `PP000`): divides by `10^(p_left + digit_slots)` by shifting the
///     decimal point left by `p_left + digit_slots` positions.
///   - When `p_right > 0` (e.g., `000PP`): multiplies by `10^p_right` by appending `p_right` zeros.
/// - Other `NumberBodyKind` variants return `digits` unchanged.
///
/// # Arguments
///
/// - `digits`: Unsigned ASCII digit string (with grouping separators already stripped).
/// - `body_kind`: Pre-classified `NumberBodyKind` from `CompiledNumberPattern::body_kind`.
///
/// # Returns
///
/// Canonical unsigned decimal string reflecting the implied virtual decimal or `P` scaling.
///
/// # Edge Cases
///
/// - When `digits.len() == v_scale` (or `total_scale`), produces `"0.<digits>"` without extra
///   zero padding between `'.'` and `digits`.
/// - When both `p_left == 0` and `p_right == 0` or `v_scale == 0`, returns `String::from(digits)`.
///
/// # Examples
///
/// ```text
/// // VirtualDecimal { v_scale: 2 } ("000V00"):
/// //   "12345" -> "123.45", "5" -> "0.05"
/// // ScalingP { p_left: 2, p_right: 0, digit_slots: 3 } ("PP000"):
/// //   "123" -> "0.00123"
/// // ScalingP { p_left: 0, p_right: 2, digit_slots: 3 } ("000PP"):
/// //   "123" -> "12300"
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
pub fn apply_virtual_decimal_and_scaling_kind(digits: &str, body_kind: NumberBodyKind) -> String {
    match body_kind {
        NumberBodyKind::VirtualDecimal { v_scale } if v_scale > 0 => {
            if digits.len() <= v_scale {
                // Fewer or equal digits than `v_scale`: prefix "0." and `(v_scale - len)` zeros.
                let mut s = String::from("0.");
                for _ in 0..(v_scale.saturating_sub(digits.len())) {
                    s.push('0');
                }
                s.push_str(digits);
                s
            } else {
                // Split `digits` so the trailing `v_scale` digits form the fractional part.
                let split_pos = digits.len().saturating_sub(v_scale);
                let mut s = String::with_capacity(digits.len().saturating_add(1));
                s.push_str(digits.get(..split_pos).unwrap_or(""));
                s.push('.');
                s.push_str(digits.get(split_pos..).unwrap_or(""));
                s
            }
        }
        NumberBodyKind::ScalingP {
            p_left,
            p_right,
            digit_slots,
        } => {
            if p_left > 0 {
                // Leading 'P's (e.g. `PP000`): total left-shift equals `p_left + digit_slots`.
                let total_scale = p_left.saturating_add(digit_slots);
                if digits.len() <= total_scale {
                    let mut s = String::from("0.");
                    for _ in 0..(total_scale.saturating_sub(digits.len())) {
                        s.push('0');
                    }
                    s.push_str(digits);
                    s
                } else {
                    let split_pos = digits.len().saturating_sub(total_scale);
                    let mut s = String::with_capacity(digits.len().saturating_add(1));
                    s.push_str(digits.get(..split_pos).unwrap_or(""));
                    s.push('.');
                    s.push_str(digits.get(split_pos..).unwrap_or(""));
                    s
                }
            } else if p_right > 0 {
                // Trailing 'P's (e.g. `000PP`): scale up by appending `p_right` trailing zeros.
                let mut s = String::with_capacity(digits.len().saturating_add(p_right));
                s.push_str(digits);
                for _ in 0..p_right {
                    s.push('0');
                }
                s
            } else {
                String::from(digits)
            }
        }
        // Standard and SignificantDigits bodies require no virtual decimal/P transformation.
        _ => String::from(digits),
    }
}


/// Test helper that parses `pattern` leniently and applies DFDL §13.7.1 virtual decimal (`V`) and
/// scaling (`P`) to an unsigned digit string via `apply_virtual_decimal_and_scaling_kind`.
///
/// # Arguments
///
/// - `digits`: Unsigned ASCII digit string.
/// - `pattern`: Raw `dfdl:textNumberPattern` string.
///
/// # Returns
///
/// Scaled canonical unsigned decimal string.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
#[cfg(any(test, feature = "test-helpers"))]
#[doc(hidden)]
pub fn apply_virtual_decimal_and_scaling(digits: &str, pattern: &str) -> String {
    let compiled = CompiledNumberPattern::parse_lenient(pattern);
    apply_virtual_decimal_and_scaling_kind(digits, compiled.body_kind)
}


/// Validates and cleans integer grouping strictly on the digits preceding the trailing
/// `v_scale` virtual fraction digits, forbidding grouping separators in the virtual fraction.
///
/// In patterns like `#,##0V00` (`v_scale = 2`), the trailing two characters represent the virtual
/// fractional digits and must be pure ASCII digits with no grouping separators; only the prefix
/// before those `v_scale` digits is validated against `grouping_size`.
///
/// # Arguments
///
/// - `digits`: Raw body digit slice (potentially containing grouping separators in the integer part).
/// - `grouping_sep`: Configured `dfdl:textStandardGroupingSeparator` string.
/// - `grouping_size`: Optional `(primary, secondary)` grouping interval widths.
/// - `v_scale`: Number of trailing virtual fractional digit slots after `V` (`0` delegates directly
///   to `validate_and_clean_integer_grouping`).
///
/// # Returns
///
/// `Some(cleaned_digits)` with valid integer grouping separators stripped and `raw_vfrac` preserved,
/// or `None` if `digits` is empty, contains non-digits in the virtual fraction, contains
/// `grouping_sep` in the virtual fraction, or violates `grouping_size` in the integer prefix.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
pub fn validate_and_clean_v_grouping(
    digits: &str,
    grouping_sep: &str,
    grouping_size: Option<(usize, usize)>,
    v_scale: usize,
) -> Option<String> {
    // Without virtual fractional digits, validate the entire string as an integer.
    if v_scale == 0 {
        return validate_and_clean_integer_grouping(digits, grouping_sep, grouping_size);
    }
    if digits.is_empty() {
        return None;
    }
    let char_count = digits.chars().count();
    // When total characters fit within `v_scale`, there is no integer prefix to group;
    // every character must be an ASCII digit and must not contain `grouping_sep`.
    if char_count <= v_scale {
        if (!grouping_sep.is_empty() && digits.contains(grouping_sep))
            || !digits.chars().all(|c| c.is_ascii_digit())
        {
            return None;
        }
        return Some(String::from(digits));
    }
    // Split cleanly at UTF-8 char boundary `char_count - v_scale` into integer prefix and virtual fraction.
    let split_byte = digits
        .char_indices()
        .nth(char_count.saturating_sub(v_scale))
        .map_or(digits.len(), |(idx, _)| idx);
    let raw_int = digits.get(..split_byte).unwrap_or("");
    let raw_vfrac = digits.get(split_byte..).unwrap_or("");
    // Virtual fractional digits must be strictly ASCII digits with no grouping separators.
    if (!grouping_sep.is_empty() && raw_vfrac.contains(grouping_sep))
        || !raw_vfrac.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    // Validate grouping separators strictly on the integer prefix, then reattach `raw_vfrac`.
    let clean_int = validate_and_clean_integer_grouping(raw_int, grouping_sep, grouping_size)?;
    Some(alloc::format!("{}{}", clean_int, raw_vfrac))
}


/// Validates and cleans an integer string given optional `(primary, secondary)` grouping sizes.
///
/// Convenience wrapper unpacking `grouping_size` into `validate_and_clean_integer_grouping_dual`.
///
/// # Arguments
///
/// - `int_part`: Raw integer slice potentially containing `grouping_sep`.
/// - `grouping_sep`: Configured `dfdl:textStandardGroupingSeparator` string.
/// - `grouping_size`: Optional `(primary, secondary)` tuple from `CompiledNumberPattern::grouping_sizes`.
///
/// # Returns
///
/// `Some(cleaned_digits)` with grouping separators removed if valid, or `None` if grouping
/// intervals are malformed or non-ASCII-digit characters appear.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
pub fn validate_and_clean_integer_grouping(
    int_part: &str,
    grouping_sep: &str,
    grouping_size: Option<(usize, usize)>,
) -> Option<String> {
    validate_and_clean_integer_grouping_dual(
        int_part,
        grouping_sep,
        grouping_size.map(|g| g.0),
        grouping_size.map(|g| g.1),
    )
}


/// Validates and cleans an integer string according to primary and secondary grouping sizes.
///
/// Enforces ICU `DecimalFormat` strict grouping rules when `grouping_sep` is present in `int_part`:
/// - Rightmost (last) group must have exact length `primary_size` (default `3`) and only ASCII digits.
/// - Leftmost (first) group must have length in `1..=secondary_size` and only ASCII digits.
/// - Every intermediate group must have exact length `secondary_size` and only ASCII digits.
///
/// # Arguments
///
/// - `int_part`: Raw integer slice (without sign or fractional part).
/// - `grouping_sep`: Configured `dfdl:textStandardGroupingSeparator` string (empty disables grouping).
/// - `primary_size`: Expected digit count of the rightmost group (defaults to `3` when `None`).
/// - `secondary_size`: Expected digit count of intermediate groups (defaults to `primary_size` when `None`).
///
/// # Returns
///
/// `Some(digits)` with all `grouping_sep` separators removed when valid, or `None` if any group
/// is empty, wrong length, or contains non-ASCII-digit characters.
///
/// # Edge Cases
///
/// - When `grouping_sep` is empty or does not appear in `int_part`, falls through to the ungrouped
///   digit check (caller enforces mandatory-grouping checks such as `eff_int_len > prim`).
/// - An empty `int_part` (e.g. from `.5`) returns `Some("")` in the ungrouped branch; callers check
///   for completely empty mantissas separately.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
pub fn validate_and_clean_integer_grouping_dual(
    int_part: &str,
    grouping_sep: &str,
    primary_size: Option<usize>,
    secondary_size: Option<usize>,
) -> Option<String> {
    use alloc::string::ToString;
    let prim = primary_size.unwrap_or(3);
    if !grouping_sep.is_empty() && int_part.contains(grouping_sep) {
        let groups: Vec<&str> = int_part.split(grouping_sep).collect();
        if groups.len() < 2 {
            return None;
        }
        // Determine effective secondary (default = primary)
        let sec = secondary_size.unwrap_or(prim);
        // Last group must equal primary size
        let last_group = *groups.last()?;
        if last_group.len() != prim || !last_group.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        // First group may be 1..=secondary size
        let first_grp = *groups.first()?;
        if first_grp.is_empty()
            || first_grp.len() > sec
            || !first_grp.chars().all(|c| c.is_ascii_digit())
        {
            return None;
        }
        // All intermediate groups must equal secondary size
        let n = groups.len();
        for g in groups.iter().take(n.saturating_sub(1)).skip(1) {
            if g.len() != sec || !g.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
        }
        Some(groups.join(""))
    } else {
        // Ungrouped path: verify every character is an ASCII digit (note: empty `int_part` returns `Some("")`
        // for cases such as `.5` where caller validates fraction non-emptiness separately).
        if !int_part.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        Some(int_part.to_string())
    }
}
