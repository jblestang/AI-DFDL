//! ICU `DecimalFormat` pattern affixes, normalization, scaling, and grouping helpers.
//!
//! # Architecture Role
//!
//! This module sits in the shared text-number kernel (`crates::dfdl_core::kernel::shared::numbers`)
//! and provides direction-agnostic pattern-interpretation primitives used by both the text-number
//! parser and unparser pipelines:
//! - Resolving pre-compiled or fallback `CompiledNumberPattern` descriptors (`resolve_compiled_pattern`).
//! - Matching and stripping positive/negative subpattern affixes, `*<pad_char>` padding, and signs
//!   under `textNumberCheckPolicy="strict"` and `"lax"` (`resolve_pattern_affixes_and_sign_compiled`,
//!   `strip_clean_affixes_and_pad`).
//! - Splitting exponent tails, validating and stripping grouping separators (including dual primary/secondary
//!   group intervals and `V` virtual decimal boundaries), and normalizing decimal separators into canonical
//!   ASCII `'.'` form (`normalize_text_number_with_compiled`, `split_exponent_parts`,
//!   `validate_and_clean_integer_grouping_dual`, `validate_and_clean_v_grouping`).
//! - Formatting integer grouping separators (`format_grouped_integer`), applying `V` virtual decimal points
//!   and `P` scaling factors (`apply_virtual_decimal_and_scaling_kind`), and shifting decimal strings by
//!   powers of 10 for `%`/`‰` affixes (`scale_decimal_str_pow10`).
//!
//! # Key Invariants
//!
//! - All string slicing uses UTF-8-safe `.get(..)` / `char_indices()` boundaries and `saturating_*`
//!   index arithmetic so arbitrary multi-byte grouping or decimal separators never panic.
//! - Zero values normalized by `scale_decimal_str_pow10` never retain a leading `'-'` (`-0` collapses
//!   to `"0"` or `"0E<exp>"`).
//! - In strict mode, grouping separator positions are validated on the raw integer slice *before*
//!   separators are stripped, and explicit decimal points are rejected whenever `V` or `P` appears in
//!   the pattern.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Properties for Text Numbers)
//! - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`dfdl:textNumberPattern`)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Text Number Formatting & Bidirectional Semantics)
//! - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (Virtual Decimal Point `V` and Scaling `P`)

extern crate alloc;
use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;

pub(crate) use crate::schema::semantic::PatternPadPos;
use crate::schema::semantic::{
    compute_dual_grouping_sizes, CompiledNumberPattern, NumberBodyKind,
};
use crate::schema::types::TextTrimKind;

/// Tuple returned by `extract_pattern_affixes` in unit tests.
///
/// Captures the raw structural components extracted from a single subpattern slice:
/// 0. Raw prefix substring before the numeric body (excluding any `BeforePrefix` `*<pad_char>`).
/// 1. Raw suffix substring after the numeric body (excluding any `AfterSuffix` `*<pad_char>`).
/// 2. Optional `(primary, secondary)` integer grouping intervals if `,` appears in the body.
/// 3. Optional `(pad_char, PatternPadPos)` describing `*<pad_char>` placement and character.
#[cfg(test)]
pub(crate) type PatternAffixes<'a> =
    (&'a str, &'a str, Option<(usize, usize)>, Option<(char, PatternPadPos)>);

/// Resolves a `CompiledNumberPattern` for runtime text-number parsing or unparsing.
///
/// Prefers the schema-compiled `compiled_opt` when available to avoid re-running Pest parsing
/// on every element instance. When only a raw pattern string is supplied (for example in tests or
/// dynamic contexts without pre-compiled IR extras), falls back to `CompiledNumberPattern::parse_lenient`.
///
/// # Arguments
///
/// - `pat_opt`: Optional raw `dfdl:textNumberPattern` string from schema properties.
/// - `compiled_opt`: Optional pre-compiled `CompiledNumberPattern` cached in IR metadata.
///
/// # Returns
///
/// - `Some(Cow::Borrowed(c))` when `compiled_opt` is `Some(c)`.
/// - `Some(Cow::Owned(...))` when `compiled_opt` is `None` and `pat_opt` is `Some(p)`.
/// - `None` when both `compiled_opt` and `pat_opt` are `None`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
#[inline]
pub(crate) fn resolve_compiled_pattern<'a>(
    pat_opt: Option<&'a str>,
    compiled_opt: Option<&'a CompiledNumberPattern>,
) -> Option<Cow<'a, CompiledNumberPattern>> {
    // Fast path: reuse schema-compiled pattern metadata with zero allocation.
    if let Some(c) = compiled_opt {
        return Some(Cow::Borrowed(c));
    }
    // Fallback path: leniently compile the raw pattern string when pre-compiled IR is absent.
    pat_opt.map(|p| Cow::Owned(CompiledNumberPattern::parse_lenient(p)))
}

/// Shifts the decimal point of a signed decimal or scientific-notation string by `shift` powers of 10.
///
/// Positive `shift` multiplies the value by `10^shift` (used when unparsing `%` (`+2`) or `‰` (`+3`)
/// patterns), while negative `shift` divides the value by `10^(-shift)` (used when parsing `%` (`-2`)
/// or `‰` (`-3`) patterns so the logical value reflects the affix scaling).
///
/// # Arguments
///
/// - `s`: Canonical ASCII numeric string, optionally prefixed with `'+'` or `'-'`, optionally
///   containing a single `'.'` decimal separator and/or an `'E'`/`'e'` integer exponent tail.
/// - `shift`: Signed base-10 exponent delta (`> 0` shifts right / multiplies; `< 0` shifts left / divides;
///   `0` returns `s` verbatim).
///
/// # Returns
///
/// A normalized decimal or scientific string with leading integer zeros and trailing fractional zeros
/// trimmed (preserving `"0"` for zero magnitudes), and with negative zero normalized to `"0"` (or
/// `"0E<exp>"` for scientific notation). If `s` is malformed (non-ASCII digits or unparseable exponent),
/// returns `s` unchanged.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (Percentage `%` and per-mille `‰` pattern scaling)
pub(crate) fn scale_decimal_str_pow10(s: &str, shift: i32) -> String {
    // Identity shift requires no parsing or reformatting.
    if shift == 0 {
        return String::from(s);
    }
    // Strip at most one leading sign while remembering whether the magnitude was negative.
    let (neg, unsigned) = if let Some(rest) = s.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = s.strip_prefix('+') {
        (false, rest)
    } else {
        (false, s)
    };
    // Scientific notation fast path: adjust the exponent directly without moving mantissa digits.
    if let Some(e_idx) = unsigned.find(['E', 'e']) {
        let mant = unsigned.get(..e_idx).unwrap_or("");
        let exp_s = unsigned.get(e_idx.saturating_add(1)..).unwrap_or("");
        // Leave non-numeric or unparseable exponent strings untouched.
        let Ok(exp_val) = exp_s.parse::<i64>() else {
            return String::from(s);
        };
        let (int_p, frac_p) = mant.split_once('.').unwrap_or((mant, ""));
        // Validate that the mantissa contains at least one digit and only ASCII digits around at most one '.'.
        if (int_p.is_empty() && frac_p.is_empty())
            || !int_p.bytes().all(|b| b.is_ascii_digit())
            || !frac_p.bytes().all(|b| b.is_ascii_digit())
        {
            return String::from(s);
        }
        // Collapse signed zero (-0E...) to unsigned zero while shifting non-zero exponents saturatingly.
        let is_zero = int_p.bytes().all(|b| b == b'0') && frac_p.bytes().all(|b| b == b'0');
        let new_exp = exp_val.saturating_add(shift as i64);
        return if neg && !is_zero {
            alloc::format!("-{}E{}", mant, new_exp)
        } else {
            alloc::format!("{}E{}", mant, new_exp)
        };
    }
    // Plain fixed-point path: split integer and fractional digits around optional '.'.
    let (int_p, frac_p) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    if (int_p.is_empty() && frac_p.is_empty())
        || !int_p.bytes().all(|b| b.is_ascii_digit())
        || !frac_p.bytes().all(|b| b.is_ascii_digit())
    {
        return String::from(s);
    }
    // Concatenate all mantissa digits and compute the new 0-based decimal-point offset.
    let mut all = String::with_capacity(int_p.len().saturating_add(frac_p.len()));
    all.push_str(int_p);
    all.push_str(frac_p);
    let point = (int_p.len() as isize).saturating_add(shift as isize);
    let shifted = if point <= 0 {
        // Decimal point moved at or before the first digit: prepend "0." and `|point|` leading zeros.
        let zeros = point.unsigned_abs();
        let mut out = String::with_capacity(zeros.saturating_add(all.len()).saturating_add(2));
        out.push_str("0.");
        for _ in 0..zeros {
            out.push('0');
        }
        out.push_str(&all);
        out
    } else if point as usize >= all.len() {
        // Decimal point moved at or past the final digit: append trailing zeros to form an integer.
        let zeros = (point as usize).saturating_sub(all.len());
        let mut out = String::with_capacity(all.len().saturating_add(zeros));
        out.push_str(&all);
        for _ in 0..zeros {
            out.push('0');
        }
        out
    } else {
        // Decimal point lands strictly inside the digit sequence: split into integer and fraction parts.
        let p = point as usize;
        let (hi, lo) = all.split_at(p);
        alloc::format!("{}.{}", hi, lo)
    };
    // Canonicalize the shifted result by trimming redundant leading integer zeros and trailing fraction zeros.
    let (res_int_raw, res_frac_raw) = shifted.split_once('.').unwrap_or((&shifted, ""));
    let res_int_trimmed = res_int_raw.trim_start_matches('0');
    let res_int = if res_int_trimmed.is_empty() {
        "0"
    } else {
        res_int_trimmed
    };
    let res_frac = res_frac_raw.trim_end_matches('0');
    let is_zero = res_int == "0" && res_frac.is_empty();
    let mut out = String::new();
    // Preserve minus sign only for non-zero results so `-0` becomes `"0"`.
    if neg && !is_zero {
        out.push('-');
    }
    out.push_str(res_int);
    if !res_frac.is_empty() {
        out.push('.');
        out.push_str(res_frac);
    }
    out
}

/// Strips a single leading or trailing `'+'` or `'-'` sign in lax parsing mode.
///
/// Used when `textNumberCheckPolicy="lax"` and the matched positive subpattern carries empty affixes
/// or allows an optional leading/trailing sign. Precedence checks leading `'-'`, trailing `'-'`,
/// leading `'+'`, then trailing `'+'`.
///
/// # Arguments
///
/// - `s`: Trimmed candidate numeric slice with affixes already stripped or absent.
///
/// # Returns
///
/// `(is_neg, body)` where `is_neg` is `true` if a `'-'` sign was stripped and `body` is the remaining
/// unsigned slice (or `(false, s)` if no outer sign character was present).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textNumberCheckPolicy="lax"`)
#[inline]
fn strip_lax_outer_sign(s: &str) -> (bool, &str) {
    if let Some(stripped) = s.strip_prefix('-') {
        (true, stripped)
    } else if let Some(stripped) = s.strip_suffix('-') {
        (true, stripped)
    } else if let Some(stripped) = s.strip_prefix('+') {
        (false, stripped)
    } else if let Some(stripped) = s.strip_suffix('+') {
        (false, stripped)
    } else {
        (false, s)
    }
}

/// Output of `resolve_pattern_affixes_and_sign_compiled` describing the stripped body and pattern metadata.
///
/// Carries the resolved sign polarity, the un-affixed numeric body slice, and pattern-level grouping
/// and scaling constraints needed by downstream normalization steps.
pub(crate) struct ResolvedPatternMatch<'a> {
    /// `true` when the negative subpattern or a negative sign matched; `false` otherwise.
    pub(crate) is_neg: bool,
    /// Inner numeric body slice after stripping matched prefix/suffix affixes, `*<pad_char>` padding,
    /// and any resolved outer sign character.
    pub(crate) body_str: &'a str,
    /// Optional `(primary, secondary)` grouping interval sizes from the compiled positive subpattern,
    /// used in strict mode to validate grouping separator placement before stripping.
    pub(crate) strict_grp_size: Option<(usize, usize)>,
    /// Base-10 scaling exponent implied by `%` (`2`) or `‰` (`3`) in the pattern, or `0` when absent.
    pub(crate) scale_pow10: i32,
}

/// Resolves positive/negative subpattern affixes, `*<pad_char>` padding, and leading/trailing `+`/`-` signs
/// against an already trimmed number string `clean` using pre-compiled pattern metadata.
///
/// Handles both two-subpattern (`pos;neg`) and single-subpattern (`pos`) `dfdl:textNumberPattern`
/// forms under both `textNumberCheckPolicy="strict"` and `"lax"`:
/// - Rejects unallowed outer whitespace in strict mode when neither pattern affixes/padding nor
///   DFDL space-trimming account for it.
/// - In two-subpattern mode, tries matching both negative and positive affixes; resolves ties by
///   preferring positive when affixes are identical or positive affixes are strictly longer, and
///   rejects `-` signs when the negative subpattern uses parentheses `( ... )` in lax mode.
/// - In single-subpattern mode, handles unquoted `+` affixes (allowing `-` via `clean_negate_plus`),
///   `BeforePrefix` pad preceding `-` (e.g. `***-123`), and lax optional prefix/suffix fallbacks
///   when `scale_pow10 == 0`.
///
/// # Arguments
///
/// - `clean`: Input string after initial outer whitespace/pad trimming appropriate to `strict`.
/// - `compiled`: Pre-compiled `CompiledNumberPattern` descriptor.
/// - `had_outer_ws`: `true` if the original raw field value had leading or trailing whitespace.
/// - `trim_kind`: Active `dfdl:textTrimKind` (`None`, `PadChar`, `Head`, `Tail`, or `Both`).
/// - `pad_char`: Optional `dfdl:textPadChar` string used with `trim_kind`.
/// - `strict`: `true` for `textNumberCheckPolicy="strict"`, `false` for `"lax"`.
///
/// # Returns
///
/// `Some(ResolvedPatternMatch)` containing polarity, stripped body slice, grouping sizes, and
/// `%`/`‰` power-of-10 scaling; or `None` if affixes or signs violate the pattern policy.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textNumberCheckPolicy`)
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`textNumberPattern` subpatterns, affixes, and `*<pad_char>`)
pub(crate) fn resolve_pattern_affixes_and_sign_compiled<'a>(
    clean: &'a str,
    compiled: &CompiledNumberPattern,
    had_outer_ws: bool,
    trim_kind: TextTrimKind,
    pad_char: Option<&str>,
    strict: bool,
) -> Option<ResolvedPatternMatch<'a>> {
    // In strict mode, reject outer whitespace unless a subpattern explicitly permits whitespace
    // (via affix whitespace or `*<pad_char>`) or DFDL trimming is configured with a space pad char.
    if strict
        && had_outer_ws
        && !compiled.any_subpat_allows_ws
        && (trim_kind == TextTrimKind::None || pad_char.is_none_or(|p| !p.contains(' ')))
    {
        return None;
    }

    let pos = &compiled.positive;
    let pos_pad = pos.pad;
    let scale_pow10 = compiled.scale_pow10;

    let (is_neg, body_str) = if let Some(neg) = compiled.negative.as_ref() {
        // Two-subpattern form (`pos;neg`): per ICU DecimalFormat, the pad character comes from the
        // positive subpattern while the negative subpattern may override pad position.
        let effective_neg_pad = pos_pad.map(|(pos_ch, pos_pos)| {
            if let Some((_, neg_pos)) = neg.pad {
                (pos_ch, neg_pos)
            } else {
                (pos_ch, pos_pos)
            }
        });
        let neg_pre_clean = neg.prefix.clean.as_str();
        let neg_suf_clean = neg.suffix.clean.as_str();
        let pos_pre_clean = pos.prefix.clean.as_str();
        let pos_suf_clean = pos.suffix.clean.as_str();

        let neg_match =
            strip_clean_affixes_and_pad(clean, neg_pre_clean, neg_suf_clean, effective_neg_pad);
        let pos_match =
            strip_clean_affixes_and_pad(clean, pos_pre_clean, pos_suf_clean, pos_pad);
        match (neg_match, pos_match) {
            // Tie-break when both affixes match: prefer positive if affixes are identical or
            // positive affixes are strictly more specific (longer) than negative affixes.
            (Some(_neg_inner), Some(pos_inner))
                if (neg_pre_clean, neg_suf_clean, effective_neg_pad)
                    == (pos_pre_clean, pos_suf_clean, pos_pad)
                    || pos_pre_clean.len().saturating_add(pos_suf_clean.len())
                        > neg_pre_clean.len().saturating_add(neg_suf_clean.len()) =>
            {
                if !strict && pos_pre_clean.is_empty() && pos_suf_clean.is_empty() {
                    strip_lax_outer_sign(pos_inner.trim())
                } else {
                    (false, pos_inner)
                }
            }
            // Negative subpattern matched unambiguously (or won tie-break).
            (Some(neg_inner), _) => (true, neg_inner),
            // In lax mode, reject a bare '-' sign when the negative subpattern mandates parentheses.
            (None, _)
                if !strict
                    && (clean.starts_with('-') || clean.ends_with('-'))
                    && (neg_pre_clean.contains('(') || neg_suf_clean.contains(')')) =>
            {
                return None;
            }
            // Positive subpattern matched; in lax mode with empty positive affixes, allow outer '+'/'-'.
            (None, Some(pos_inner)) => {
                if !strict && pos_pre_clean.is_empty() && pos_suf_clean.is_empty() {
                    strip_lax_outer_sign(pos_inner.trim())
                } else {
                    (false, pos_inner)
                }
            }
            // Strict mode requires one of the two subpatterns to match verbatim.
            (None, None) if strict => return None,
            // Lax fallback when neither subpattern matched directly: try omitting an unquoted '+'
            // or stripping an outer '+'/'-' around positive affixes.
            (None, None) => {
                let pos_has_plus = pos.prefix.has_unquoted_plus || pos.suffix.has_unquoted_plus;
                let no_plus_match = if pos_has_plus {
                    strip_clean_affixes_and_pad(
                        clean,
                        &pos.prefix.clean_strip_plus,
                        &pos.suffix.clean_strip_plus,
                        pos_pad,
                    )
                } else {
                    None
                };
                if let Some(inner) = no_plus_match {
                    (false, inner)
                } else {
                    // Strip at most one leading or trailing '+'/'-', still forbidding '-' when
                    // the negative subpattern requires parenthesized negatives.
                    let (is_neg_sign, trimmed_sign) = if let Some(stripped) = clean.strip_prefix('-')
                    {
                        if neg_pre_clean.contains('(') || neg_suf_clean.contains(')') {
                            return None;
                        }
                        (true, stripped)
                    } else if let Some(stripped) = clean.strip_prefix('+') {
                        (false, stripped)
                    } else if let Some(stripped) = clean.strip_suffix('-') {
                        if neg_pre_clean.contains('(') || neg_suf_clean.contains(')') {
                            return None;
                        }
                        (true, stripped)
                    } else if let Some(stripped) = clean.strip_suffix('+') {
                        (false, stripped)
                    } else {
                        (false, clean)
                    };
                    if let Some(inner) = strip_clean_affixes_and_pad(
                        trimmed_sign,
                        pos_pre_clean,
                        pos_suf_clean,
                        pos_pad,
                    ) {
                        (is_neg_sign, inner)
                    } else if scale_pow10 == 0
                        && pos.prefix.lax_optional_allow_plus
                        && pos.suffix.lax_optional_allow_plus
                    {
                        // Unscaled patterns whose affixes are marked optional in lax mode accept bare numbers.
                        (is_neg_sign, trimmed_sign)
                    } else {
                        return None;
                    }
                }
            }
        }
    } else {
        // Single-subpattern form (`pos` only): negative representation is derived from `pos`.
        let pos_has_plus = pos.prefix.has_unquoted_plus || pos.suffix.has_unquoted_plus;
        let has_pos_affix =
            !pos.prefix.raw.is_empty() || !pos.suffix.raw.is_empty() || pos_pad.is_some();
        let pos_pre_clean = pos.prefix.clean.as_str();
        let pos_suf_clean = pos.suffix.clean.as_str();

        if strict {
            if has_pos_affix {
                if pos_has_plus {
                    // Explicit '+' in positive subpattern: match '+' for positive or '-' at the same
                    // affix slot (`clean_negate_plus`) for negative.
                    if let Some(inner) =
                        strip_clean_affixes_and_pad(clean, pos_pre_clean, pos_suf_clean, pos_pad)
                    {
                        (false, inner)
                    } else {
                        let inner = strip_clean_affixes_and_pad(
                            clean,
                            &pos.prefix.clean_negate_plus,
                            &pos.suffix.clean_negate_plus,
                            pos_pad,
                        )?;
                        (true, inner)
                    }
                } else if let Some(inner) = clean.strip_prefix('-').and_then(|rest| {
                    strip_clean_affixes_and_pad(rest, pos_pre_clean, pos_suf_clean, pos_pad)
                }) {
                    // Negative sign placed before the positive prefix/pad (e.g. "-$100").
                    (true, inner)
                } else if let Some(inner) = pos_pad.and_then(|(ch, pad_pos)| {
                    // Negative sign placed after `BeforePrefix` padding (e.g. "***-$100").
                    if pad_pos == PatternPadPos::BeforePrefix && ch != '-' {
                        clean
                            .trim_start_matches(ch)
                            .strip_prefix('-')
                            .and_then(|rest| {
                                strip_clean_affixes_and_pad(rest, pos_pre_clean, pos_suf_clean, None)
                            })
                    } else {
                        None
                    }
                }) {
                    (true, inner)
                } else {
                    // Match positive affixes/pad directly; when prefix is empty (e.g. AfterPrefix pad
                    // or suffix-only pattern), allow a leading '-' inside the pad, while rejecting '+'.
                    let inner =
                        strip_clean_affixes_and_pad(clean, pos_pre_clean, pos_suf_clean, pos_pad)?;
                    if pos.prefix.raw.is_empty() {
                        if let Some(stripped) = inner.strip_prefix('-') {
                            (true, stripped)
                        } else if inner.starts_with('+') {
                            return None;
                        } else {
                            (false, inner)
                        }
                    } else {
                        (false, inner)
                    }
                }
            } else if let Some(stripped) = clean.strip_prefix('-') {
                // No affixes/pad in pattern: strict mode accepts optional leading '-' only.
                (true, stripped)
            } else {
                // Strict mode rejects unpatterned leading '+' when the pattern specifies no '+'.
                if clean.starts_with('+') {
                    return None;
                }
                (false, clean)
            }
        } else if has_pos_affix {
            // Lax mode with positive affixes or pad character.
            if pos_has_plus {
                // Try exact '+' affixes, negated '-' affixes, '+' omitted, '-' with '+' omitted,
                // and finally bare optional-affix fallback when unscaled.
                if let Some(inner) =
                    strip_clean_affixes_and_pad(clean, pos_pre_clean, pos_suf_clean, pos_pad)
                {
                    (false, inner)
                } else if let Some(inner) = strip_clean_affixes_and_pad(
                    clean,
                    &pos.prefix.clean_negate_plus,
                    &pos.suffix.clean_negate_plus,
                    pos_pad,
                ) {
                    (true, inner)
                } else if let Some(inner) = strip_clean_affixes_and_pad(
                    clean,
                    &pos.prefix.clean_strip_plus,
                    &pos.suffix.clean_strip_plus,
                    pos_pad,
                ) {
                    (false, inner)
                } else if let Some(inner) = clean
                    .strip_prefix('-')
                    .or_else(|| clean.strip_suffix('-'))
                    .and_then(|rest| {
                        strip_clean_affixes_and_pad(
                            rest,
                            &pos.prefix.clean_strip_plus,
                            &pos.suffix.clean_strip_plus,
                            pos_pad,
                        )
                    })
                {
                    (true, inner)
                } else if scale_pow10 == 0
                    && pos.prefix.lax_optional_allow_plus
                    && pos.suffix.lax_optional_allow_plus
                {
                    strip_lax_outer_sign(clean)
                } else {
                    return None;
                }
            } else if let Some(inner) = clean.strip_prefix('-').and_then(|rest| {
                strip_clean_affixes_and_pad(rest, pos_pre_clean, pos_suf_clean, pos_pad)
            }) {
                (true, inner)
            } else if let Some(inner) = pos_pad.and_then(|(ch, pad_pos)| {
                if pad_pos == PatternPadPos::BeforePrefix && ch != '-' {
                    clean
                        .trim_start_matches(ch)
                        .strip_prefix('-')
                        .and_then(|rest| {
                            strip_clean_affixes_and_pad(rest, pos_pre_clean, pos_suf_clean, None)
                        })
                } else {
                    None
                }
            }) {
                (true, inner)
            } else if let Some(inner) =
                strip_clean_affixes_and_pad(clean, pos_pre_clean, pos_suf_clean, pos_pad)
            {
                if pos.prefix.raw.is_empty() {
                    if let Some(stripped) = inner.strip_prefix('-') {
                        (true, stripped)
                    } else if let Some(stripped) = inner.strip_prefix('+') {
                        (false, stripped)
                    } else {
                        (false, inner)
                    }
                } else {
                    (false, inner)
                }
            } else {
                // Lax fallback: strip leading/trailing '+'/'-' first, then retry affix/pad stripping
                // or accept bare digits if affixes are optional under lax rules.
                let (neg, trimmed_sign) = if let Some(stripped) = clean.strip_prefix('-') {
                    (true, stripped)
                } else if let Some(stripped) = clean.strip_prefix('+') {
                    (false, stripped)
                } else if let Some(stripped) = clean.strip_suffix('-') {
                    (true, stripped)
                } else if let Some(stripped) = clean.strip_suffix('+') {
                    (false, stripped)
                } else {
                    (false, clean)
                };
                if let Some(inner) =
                    strip_clean_affixes_and_pad(trimmed_sign, pos_pre_clean, pos_suf_clean, pos_pad)
                {
                    (neg, inner)
                } else if scale_pow10 == 0
                    && pos.prefix.lax_optional_no_plus
                    && pos.suffix.lax_optional_no_plus
                {
                    (neg, trimmed_sign)
                } else {
                    return None;
                }
            }
        } else {
            // Lax mode with no pattern affixes/padding: strip any leading or trailing '+'/'-'.
            let (neg, trimmed_sign) = if let Some(stripped) = clean.strip_prefix('-') {
                (true, stripped)
            } else if let Some(stripped) = clean.strip_prefix('+') {
                (false, stripped)
            } else if let Some(stripped) = clean.strip_suffix('-') {
                (true, stripped)
            } else if let Some(stripped) = clean.strip_suffix('+') {
                (false, stripped)
            } else {
                (false, clean)
            };
            (neg, trimmed_sign)
        }
    };

    Some(ResolvedPatternMatch {
        is_neg,
        body_str,
        strict_grp_size: compiled.grouping_sizes,
        scale_pow10,
    })
}

/// Strips leading occurrences of pad character `ch` while preserving at least one digit when `ch`
/// itself is an ASCII digit (`'0'`–`'9'`).
///
/// Prevents a digit pad character (such as `*0`) from consuming an all-pad value like `"000"` down
/// to an empty string: stripping stops as soon as the remaining slice would no longer start with an
/// ASCII digit.
///
/// # Arguments
///
/// - `s`: Input slice whose leading pad characters are being stripped.
/// - `ch`: Pattern pad character from `*<pad_char>`.
///
/// # Returns
///
/// Substring of `s` with leading `ch` characters removed, keeping a final ASCII digit if `ch` is
/// `'0'`–`'9'` and `s` consists solely of `ch` followed by nothing (or non-digits).
fn trim_leading_pad_preserve_digit(mut s: &str, ch: char) -> &str {
    // Non-digit pad characters can be stripped greedily without eating the number's sole digit.
    if !ch.is_ascii_digit() {
        return s.trim_start_matches(ch);
    }
    // For digit pad chars, only advance past `ch` if another ASCII digit remains immediately after.
    while let Some(rest) = s.strip_prefix(ch) {
        if rest.bytes().next().is_some_and(|b| b.is_ascii_digit()) {
            s = rest;
        } else {
            break;
        }
    }
    s
}

/// Strips already-unquoted `pre_clean` / `suf_clean` affixes and optional `*<pad_char>` padding.
///
/// Order of stripping depends on `PatternPadPos`:
/// - `BeforePrefix`: pad characters stripped from head (stopping once `pre_clean` is exposed), then
///   `pre_clean` stripped from head, then `suf_clean` stripped from tail.
/// - `AfterPrefix`: `pre_clean` stripped from head, then pad characters from head (preserving a
///   final digit if `ch` is an ASCII digit), then `suf_clean` from tail.
/// - `BeforeSuffix`: `suf_clean` stripped from tail, then non-digit pad characters from tail, then
///   `pre_clean` from head.
/// - `AfterSuffix`: pad characters stripped from tail (stopping once `suf_clean` is exposed), then
///   `suf_clean` from tail, then `pre_clean` from head.
/// - `None`: `pre_clean` stripped from head and `suf_clean` stripped from tail.
///
/// # Arguments
///
/// - `input`: Candidate number string (after initial outer trimming).
/// - `pre_clean`: Unquoted literal prefix text expected by the subpattern (empty if none).
/// - `suf_clean`: Unquoted literal suffix text expected by the subpattern (empty if none).
/// - `pad`: Optional `(pad_char, PatternPadPos)` specifier from the subpattern.
///
/// # Returns
///
/// `Some(inner)` when all required non-empty affixes match and are stripped; `None` if a required
/// prefix or suffix is missing.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`*<pad_char>` padding in `textNumberPattern`)
pub(crate) fn strip_clean_affixes_and_pad<'a>(
    input: &'a str,
    pre_clean: &str,
    suf_clean: &str,
    pad: Option<(char, PatternPadPos)>,
) -> Option<&'a str> {
    let mut s = input;

    match pad {
        Some((ch, PatternPadPos::BeforePrefix)) => {
            if !pre_clean.is_empty() {
                // Consume leading pad chars until `pre_clean` starts at the head; if `ch` also
                // equals the first char of `pre_clean`, keep peeling while `rest` still exposes `pre_clean`.
                while let Some(rest) = s.strip_prefix(ch) {
                    if !s.starts_with(pre_clean)
                        || (rest.starts_with(pre_clean)
                            && (!ch.is_ascii_digit() || rest.len() > pre_clean.len()))
                    {
                        s = rest;
                    } else {
                        break;
                    }
                }
                s = s.strip_prefix(pre_clean)?;
            } else {
                s = trim_leading_pad_preserve_digit(s, ch);
            }
            if !suf_clean.is_empty() {
                s = s.strip_suffix(suf_clean)?;
            }
        }
        Some((ch, PatternPadPos::AfterPrefix)) => {
            // Strip prefix first, then strip interior pad chars before the body digits, then suffix.
            if !pre_clean.is_empty() {
                s = s.strip_prefix(pre_clean)?;
            }
            s = trim_leading_pad_preserve_digit(s, ch);
            if !suf_clean.is_empty() {
                s = s.strip_suffix(suf_clean)?;
            }
        }
        Some((ch, PatternPadPos::BeforeSuffix)) => {
            // Strip suffix first, then trailing non-digit pad chars (digits could be real trailing zeros), then prefix.
            if !suf_clean.is_empty() {
                s = s.strip_suffix(suf_clean)?;
            }
            if !ch.is_ascii_digit() {
                s = s.trim_end_matches(ch);
            }
            if !pre_clean.is_empty() {
                s = s.strip_prefix(pre_clean)?;
            }
        }
        Some((ch, PatternPadPos::AfterSuffix)) => {
            if !suf_clean.is_empty() {
                // Consume trailing pad chars until `suf_clean` aligns at the tail, handling overlap with `ch`.
                while let Some(rest) = s.strip_suffix(ch) {
                    if !s.ends_with(suf_clean)
                        || (rest.ends_with(suf_clean)
                            && (!ch.is_ascii_digit() || rest.len() > suf_clean.len()))
                    {
                        s = rest;
                    } else {
                        break;
                    }
                }
                s = s.strip_suffix(suf_clean)?;
            } else if !ch.is_ascii_digit() {
                s = s.trim_end_matches(ch);
            }
            if !pre_clean.is_empty() {
                s = s.strip_prefix(pre_clean)?;
            }
        }
        None => {
            // No pattern pad specifier: strip literal prefix and suffix directly.
            if !pre_clean.is_empty() {
                s = s.strip_prefix(pre_clean)?;
            }
            if !suf_clean.is_empty() {
                s = s.strip_suffix(suf_clean)?;
            }
        }
    }
    Some(s)
}

#[cfg(test)]
pub(crate) fn strip_pattern_affixes_and_pad<'a>(
    input: &'a str,
    prefix: &str,
    suffix: &str,
    pad: Option<(char, PatternPadPos)>,
) -> Option<&'a str> {
    let pre = CompiledNumberPattern::parse_lenient(prefix).positive.prefix.clean;
    let suf = CompiledNumberPattern::parse_lenient(suffix).positive.prefix.clean;
    strip_clean_affixes_and_pad(input, &pre, &suf, pad)
}

#[cfg(test)]
pub(crate) fn extract_pattern_affixes(subpattern: &str) -> PatternAffixes<'_> {
    let compiled = CompiledNumberPattern::parse_lenient(subpattern);
    let pos = compiled.positive;
    let pre_len = pos.prefix.raw.len();
    let suf_len = pos.suffix.raw.len();
    let prefix = if pos.body.is_empty() {
        subpattern
    } else if pos.pad.is_some_and(|(_, p)| p == PatternPadPos::BeforePrefix) {
        let pad_len = pos.pad.map_or(0, |(ch, _)| 1usize.saturating_add(ch.len_utf8()));
        subpattern
            .get(pad_len..pad_len.saturating_add(pre_len))
            .unwrap_or("")
    } else {
        subpattern.get(..pre_len).unwrap_or("")
    };
    let suffix = if pos.body.is_empty() || suf_len == 0 {
        ""
    } else if pos.pad.is_some_and(|(_, p)| p == PatternPadPos::AfterSuffix) {
        let pad_len = pos.pad.map_or(0, |(ch, _)| 1usize.saturating_add(ch.len_utf8()));
        let end = subpattern.len().saturating_sub(pad_len);
        subpattern.get(end.saturating_sub(suf_len)..end).unwrap_or("")
    } else {
        subpattern
            .get(subpattern.len().saturating_sub(suf_len)..)
            .unwrap_or("")
    };
    (prefix, suffix, compiled.grouping_sizes, pos.pad)
}

#[cfg(test)]
pub(crate) fn extract_dual_grouping_sizes(body: &str) -> (Option<usize>, Option<usize>) {
    compute_dual_grouping_sizes(body)
}

#[cfg(test)]
pub(crate) fn pattern_has_unquoted_vp(pat: &str) -> bool {
    CompiledNumberPattern::parse_lenient(pat).has_vp
}

#[cfg(test)]
pub(crate) fn normalize_text_number(
    s: &str,
    pattern: Option<&str>,
    decimal_sep: &str,
    grouping_sep: &str,
    pad_char: Option<&str>,
    trim_kind: TextTrimKind,
) -> Option<(bool, String)> {
    normalize_text_number_with_policy(s, pattern, decimal_sep, grouping_sep, pad_char, trim_kind, false)
}

pub(crate) fn trim_pad_directional<'a>(val: &'a str, pad: &str, trim_kind: TextTrimKind) -> &'a str {
    let trimmed = match trim_kind {
        TextTrimKind::Head => val.trim_start_matches(|c: char| pad.contains(c)),
        TextTrimKind::Tail => val.trim_end_matches(|c: char| pad.contains(c)),
        TextTrimKind::Both | TextTrimKind::PadChar => val.trim_matches(|c: char| pad.contains(c)),
        TextTrimKind::None => val,
    };
    if trimmed.is_empty() && !val.is_empty() && pad.contains('0') && val.bytes().all(|b| b == b'0') {
        "0"
    } else {
        trimmed
    }
}

/// Inserts grouping separators into `int_part` according to the primary and secondary grouping
/// intervals defined in `pat_slice`.
pub(crate) fn format_grouped_integer(
    int_part: String,
    pat_slice: &str,
    grouping_sep: &str,
) -> String {
    if !pat_slice.contains(',') || grouping_sep.is_empty() {
        return int_part;
    }
    let (prim_opt, sec_opt) = compute_dual_grouping_sizes(pat_slice);
    let prim = prim_opt.unwrap_or(3);
    let sec = sec_opt.unwrap_or(prim);
    let chars: Vec<char> = int_part.chars().collect();
    let len = chars.len();
    if len <= prim {
        return int_part;
    }
    let split_idx = len.saturating_sub(prim);
    let left = chars.get(..split_idx).unwrap_or(&[]);
    let right = chars.get(split_idx..).unwrap_or(&[]);
    let mut left_chunks = Vec::new();
    let mut curr_end = left.len();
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
}

/// Matches `needle` case-insensitively (when `ignore_case`) at the start of `haystack`,
/// returning the matched byte length in `haystack`.
fn match_prefix_case(haystack: &str, needle: &str, ignore_case: bool) -> Option<usize> {
    if !ignore_case {
        return haystack.starts_with(needle).then_some(needle.len());
    }
    if haystack.is_ascii() && needle.is_ascii() {
        let len = needle.len();
        return haystack
            .get(..len)
            .filter(|h| h.eq_ignore_ascii_case(needle))
            .map(|_| len);
    }
    let mut h_chars = haystack.char_indices();
    for nc in needle.chars() {
        let (_, hc) = h_chars.next()?;
        if hc != nc && hc.to_lowercase().ne(nc.to_lowercase()) {
            return None;
        }
    }
    Some(h_chars.next().map_or(haystack.len(), |(idx, _)| idx))
}

/// Finds the first occurrence `(byte_offset, matched_byte_len)` of `needle` in `haystack`.
fn find_substr_case(haystack: &str, needle: &str, ignore_case: bool) -> Option<(usize, usize)> {
    if needle.is_empty() {
        return None;
    }
    for (idx, _) in haystack.char_indices() {
        if let Some(len) = match_prefix_case(haystack.get(idx..)?, needle, ignore_case) {
            return Some((idx, len));
        }
    }
    None
}

/// Splits `raw` into `(mantissa, Some(exponent_tail))` or `(raw, None)` according to
/// `exp_rep`, `ignore_case`, and strict default `'E'` casing rules.
pub(crate) fn split_exponent_parts<'a>(
    raw: &'a str,
    exp_rep: Option<&str>,
    decimal_sep: &str,
    ignore_case: bool,
    strict_default_e_case: bool,
) -> Option<(&'a str, Option<&'a str>)> {
    if let Some(exp) = exp_rep {
        if !exp.is_empty()
            && exp != "E"
            && exp != "e"
            && !(ignore_case && exp.eq_ignore_ascii_case("E"))
        {
            if let Some((pos, elen)) = find_substr_case(raw, exp, ignore_case) {
                let before = raw.get(..pos)?;
                let after = raw.get(pos.saturating_add(elen)..)?;
                if find_substr_case(after, exp, ignore_case).is_some() {
                    return None;
                }
                return Some((before, Some(after)));
            }
            return Some((raw, None));
        }
        if exp.is_empty() {
            if let Some(pos) = raw.char_indices().skip(1).find_map(|(idx, c)| {
                if c != '+' && c != '-' {
                    return None;
                }
                let prefix = raw.get(..idx)?;
                let ends_with_digit = prefix
                    .chars()
                    .last()
                    .is_some_and(|prev| prev.is_ascii_digit());
                let ends_with_dec_sep = !decimal_sep.is_empty()
                    && prefix.bytes().any(|b| b.is_ascii_digit())
                    && super::format::find_decimal_sep_in(prefix, decimal_sep)
                        .is_some_and(|(d_idx, d_len)| d_idx.saturating_add(d_len) == prefix.len());
                (ends_with_digit || ends_with_dec_sep).then_some(idx)
            }) {
                return Some((raw.get(..pos)?, Some(raw.get(pos..)?)));
            }
            return Some((raw, None));
        }
        let found = if ignore_case {
            raw.find(['E', 'e'])
        } else {
            raw.find(exp)
        };
        if let Some(pos) = found {
            let before = raw.get(..pos)?;
            let after = raw.get(pos.saturating_add(1)..)?;
            if after.contains(['E', 'e']) {
                return None;
            }
            Some((before, Some(after)))
        } else {
            Some((raw, None))
        }
    } else {
        let found = if strict_default_e_case && !ignore_case {
            raw.find('E')
        } else {
            raw.find(['E', 'e'])
        };
        if let Some(pos) = found {
            let before = raw.get(..pos)?;
            let after = raw.get(pos.saturating_add(1)..)?;
            if after.contains(['E', 'e']) {
                return None;
            }
            Some((before, Some(after)))
        } else {
            Some((raw, None))
        }
    }
}

/// Normalizes a text number string according to `pattern`, `decimal_sep`, `grouping_sep`, and trimming.
///
/// When `strict` is `true`, validates two-subpattern affixes strictly and checks grouping separators
/// on the integer part *before* removing them.
#[cfg(test)]
pub(crate) fn normalize_text_number_with_policy(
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
        pattern,
        decimal_sep,
        grouping_sep,
        pad_char,
        trim_kind,
        strict,
        None,
        false,
    )
}

/// Extended [`normalize_text_number_with_opts`] accepting optional pre-compiled pattern metadata.
#[allow(clippy::too_many_arguments)]
pub(crate) fn normalize_text_number_with_compiled(
    s: &str,
    pattern: Option<&str>,
    compiled_pattern: Option<&CompiledNumberPattern>,
    decimal_sep: &str,
    grouping_sep: &str,
    pad_char: Option<&str>,
    trim_kind: TextTrimKind,
    strict: bool,
    exp_rep: Option<&str>,
    ignore_case: bool,
) -> Option<(bool, String)> {
    use alloc::string::ToString;
    let compiled_cow = resolve_compiled_pattern(pattern, compiled_pattern);
    let compiled_ref = compiled_cow.as_deref();

    let had_outer_ws = has_outer_whitespace(s);
    // DFDL §13.6: textNumberCheckPolicy="lax" ignores leading/trailing whitespace even when textTrimKind="none".
    let mut clean = if strict { s } else { s.trim() };
    if clean.is_empty() {
        if !strict && compiled_ref.is_some_and(|c| c.any_affix_has_whitespace) {
            clean = s;
        } else {
            return None;
        }
    }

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

    let mut strict_grp_size: Option<(usize, usize)> = None;
    let mut scale_pow10: i32 = 0;
    let (is_neg, body_str) = if let Some(c_pat) = compiled_ref {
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
        if strict
            && had_outer_ws
            && (trim_kind == TextTrimKind::None || pad_char.is_none_or(|p| !p.contains(' ')))
        {
            return None;
        }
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

    if strict && has_outer_whitespace(body_str) {
        return None;
    }

    let mut body = if strict {
        body_str
    } else {
        body_str.trim()
    };
    if !strict && trim_kind != TextTrimKind::None && pad_char.is_some_and(|p| !p.is_empty()) && body != "0"
    {
        body = body.trim();
    }
    if body.is_empty() {
        return None;
    }

    let eff_dec_sep = super::format::effective_decimal_sep(decimal_sep, grouping_sep);
    let has_vp = compiled_ref.is_some_and(|c| c.has_vp);
    if has_vp {
        // DFDL §13.7.1: It is a parse error if the data contains an explicit decimal point
        // character when 'V' or 'P' is specified in textNumberPattern.
        if (grouping_sep != "." && body.contains('.'))
            || super::format::find_decimal_sep_in(body, eff_dec_sep).is_some()
        {
            return None;
        }
    }

    let (mant_slice, exp_tail_opt) =
        split_exponent_parts(body, exp_rep, eff_dec_sep, ignore_case, strict)?;
    let pat_has_exp = compiled_ref.is_some_and(|c| c.has_exp);
    if let Some(exp_tail) = exp_tail_opt {
        if has_vp || (strict && compiled_ref.is_some() && !pat_has_exp) {
            return None;
        }
        if strict {
            let pat_exp_plus = compiled_ref.is_some_and(|c| c.exp_requires_plus);
            if pat_exp_plus && !exp_tail.starts_with(['+', '-']) {
                return None;
            }
            if !pat_exp_plus && exp_rep != Some("") && exp_tail.starts_with('+') {
                return None;
            }
        }
        let exp_digits = exp_tail.strip_prefix(['+', '-']).unwrap_or(exp_tail);
        if exp_digits.is_empty() || !exp_digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }

    let (int_slice, dec_tail, frac_slice_opt) =
        if let Some((idx, sep_len)) = super::format::find_decimal_sep_in(mant_slice, eff_dec_sep) {
            (
                mant_slice.get(..idx)?,
                Some(mant_slice.get(idx..)?),
                Some(mant_slice.get(idx.saturating_add(sep_len)..)?),
            )
        } else {
            (mant_slice, None, None)
        };

    let v_scale_opt = compiled_ref.and_then(|c| c.v_scale()).filter(|&v| v > 0);

    let sanitized_grp = if strict {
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

    if !eff_dec_sep.is_empty()
        && !super::format::decimal_sep_contains(eff_dec_sep, ".")
        && grouping_sep != "."
        && sanitized_spaces.contains('.')
    {
        return None;
    }
    let normalized_dec =
        if let Some((idx, sep_len)) = super::format::find_decimal_sep_in(&sanitized_spaces, eff_dec_sep) {
            let matched = sanitized_spaces.get(idx..idx.saturating_add(sep_len)).unwrap_or("");
            if matched != "." && !matched.is_empty() {
                let mut out = String::with_capacity(sanitized_spaces.len());
                out.push_str(sanitized_spaces.get(..idx).unwrap_or(""));
                out.push('.');
                out.push_str(sanitized_spaces.get(idx.saturating_add(sep_len)..).unwrap_or(""));
                out
            } else {
                sanitized_spaces
            }
        } else {
            sanitized_spaces
        };
    if normalized_dec.contains(['E', 'e']) {
        return None;
    }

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

    let scaled_dec = if scale_pow10 > 0 {
        scale_decimal_str_pow10(&with_exp, scale_pow10.saturating_neg())
    } else {
        with_exp
    };

    Some((is_neg, scaled_dec))
}

/// Extended `normalize_text_number_with_policy` supporting `exp_rep` and `ignore_case`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn normalize_text_number_with_opts(
    s: &str,
    pattern: Option<&str>,
    decimal_sep: &str,
    grouping_sep: &str,
    pad_char: Option<&str>,
    trim_kind: TextTrimKind,
    strict: bool,
    exp_rep: Option<&str>,
    ignore_case: bool,
) -> Option<(bool, String)> {
    normalize_text_number_with_compiled(
        s,
        pattern,
        None,
        decimal_sep,
        grouping_sep,
        pad_char,
        trim_kind,
        strict,
        exp_rep,
        ignore_case,
    )
}

/// Applies DFDL §13.7.1 virtual decimal point (`V`) and scaling factor (`P`)
/// using pre-classified [`NumberBodyKind`].
pub(crate) fn apply_virtual_decimal_and_scaling_kind(
    digits: &str,
    body_kind: NumberBodyKind,
) -> String {
    match body_kind {
        NumberBodyKind::VirtualDecimal { v_scale } if v_scale > 0 => {
            if digits.len() <= v_scale {
                let mut s = String::from("0.");
                for _ in 0..(v_scale.saturating_sub(digits.len())) {
                    s.push('0');
                }
                s.push_str(digits);
                s
            } else {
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
        _ => String::from(digits),
    }
}

/// Applies DFDL §13.7.1 virtual decimal point ('V') and scaling factor ('P')
/// to an unsigned digits string.
#[cfg(test)]
pub(crate) fn apply_virtual_decimal_and_scaling(digits: &str, pattern: &str) -> String {
    let compiled = CompiledNumberPattern::parse_lenient(pattern);
    apply_virtual_decimal_and_scaling_kind(digits, compiled.body_kind)
}

/// Validates and cleans integer grouping strictly on the digits preceding the trailing
/// `v_scale` virtual fraction digits, forbidding grouping separators in the virtual fraction.
pub(crate) fn validate_and_clean_v_grouping(
    digits: &str,
    grouping_sep: &str,
    grouping_size: Option<(usize, usize)>,
    v_scale: usize,
) -> Option<String> {
    if v_scale == 0 {
        return validate_and_clean_integer_grouping(digits, grouping_sep, grouping_size);
    }
    if digits.is_empty() {
        return None;
    }
    let char_count = digits.chars().count();
    if char_count <= v_scale {
        if (!grouping_sep.is_empty() && digits.contains(grouping_sep))
            || !digits.chars().all(|c| c.is_ascii_digit())
        {
            return None;
        }
        return Some(String::from(digits));
    }
    let split_byte = digits
        .char_indices()
        .nth(char_count.saturating_sub(v_scale))
        .map_or(digits.len(), |(idx, _)| idx);
    let raw_int = digits.get(..split_byte).unwrap_or("");
    let raw_vfrac = digits.get(split_byte..).unwrap_or("");
    if (!grouping_sep.is_empty() && raw_vfrac.contains(grouping_sep))
        || !raw_vfrac.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let clean_int = validate_and_clean_integer_grouping(raw_int, grouping_sep, grouping_size)?;
    Some(alloc::format!("{}{}", clean_int, raw_vfrac))
}

/// Validates and cleans an integer string given optional `(primary, secondary)` grouping sizes.
pub(crate) fn validate_and_clean_integer_grouping(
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

/// Validates and cleans an integer string according to primary+secondary grouping sizes.
/// - `primary_size`: size of the rightmost (last) group
/// - `secondary_size`: size of all intermediate groups (if None, uses primary_size)
pub(crate) fn validate_and_clean_integer_grouping_dual(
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
        if !int_part.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        Some(int_part.to_string())
    }
}

/// Checks whether a string starts or ends with whitespace, fast-pathing ASCII bytes.
#[inline]
pub(crate) fn has_outer_whitespace(s: &str) -> bool {
    let bytes = s.as_bytes();
    if let (Some(&first), Some(&last)) = (bytes.first(), bytes.last()) {
        if first.is_ascii() && last.is_ascii() {
            return first.is_ascii_whitespace() || last.is_ascii_whitespace();
        }
    }
    s.starts_with(char::is_whitespace) || s.ends_with(char::is_whitespace)
}
