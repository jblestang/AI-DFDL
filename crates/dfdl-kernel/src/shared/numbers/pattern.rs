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
//! # Normalization Pipeline (`normalize_text_number_with_compiled`)
//!
//! ```text
//! raw text ─▶ outer-WS & directional pad trim (`trim_pad_directional`)
//!          ─▶ affix / `*<pad_char>` / sign resolution (`resolve_pattern_affixes_and_sign_compiled`)
//!          ─▶ `V`/`P` explicit decimal-point check (rejected per DFDL §13.7.1)
//!          ─▶ exponent split (`split_exponent_parts`) + strict exponent sign/digit validation
//!          ─▶ grouping validation & stripping (`validate_and_clean_*_grouping`)
//!          ─▶ lax space-pad stripping + decimal separator normalization to `'.'`
//!          ─▶ `V`/`P` decimal insertion / scaling (`apply_virtual_decimal_and_scaling_kind`)
//!          ─▶ `%`/`‰` power-of-10 shift (`scale_decimal_str_pow10`) ─▶ `(is_neg, canonical_ascii)`
//! ```
//!
//! # Normative References
//!
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Simple Types with Text Representation)
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Properties for Text Numbers)
//! - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`dfdl:textNumberPattern`)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Text Number Formatting & Bidirectional Semantics)
//! - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (Virtual Decimal Point `V` and Scaling `P`)

extern crate alloc;
use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;

pub use dfdl_sir::semantic::PatternPadPos;
use dfdl_sir::semantic::{compute_dual_grouping_sizes, CompiledNumberPattern, NumberBodyKind};
use dfdl_sir::types::TextTrimKind;

/// Tuple returned by `extract_pattern_affixes` in unit tests.
///
/// Captures the raw structural components extracted from a single subpattern slice:
/// 0. Raw prefix substring before the numeric body (excluding any `BeforePrefix` `*<pad_char>`).
/// 1. Raw suffix substring after the numeric body (excluding any `AfterSuffix` `*<pad_char>`).
/// 2. Optional `(primary, secondary)` integer grouping intervals if `,` appears in the body.
/// 3. Optional `(pad_char, PatternPadPos)` describing `*<pad_char>` placement and character.
#[cfg(any(test, feature = "test-helpers"))]
#[doc(hidden)]
pub type PatternAffixes<'a> = (
    &'a str,
    &'a str,
    Option<(usize, usize)>,
    Option<(char, PatternPadPos)>,
);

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
/// # Edge Cases
///
/// - Invalid or non-standard patterns passed via `pat_opt` when `compiled_opt` is `None` still
///   resolve via `CompiledNumberPattern::parse_lenient` without raising an error here.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
#[inline]
pub fn resolve_compiled_pattern<'a>(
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

/// Fallible variant of [`resolve_compiled_pattern`] propagating invalid pattern syntax (`SF-14`).
#[inline]
pub fn try_resolve_compiled_pattern<'a>(
    pat_opt: Option<&'a str>,
    compiled_opt: Option<&'a CompiledNumberPattern>,
) -> dfdl_types::error::DFDLResult<Option<Cow<'a, CompiledNumberPattern>>> {
    if let Some(c) = compiled_opt {
        return Ok(Some(Cow::Borrowed(c)));
    }
    match pat_opt {
        Some(p) => Ok(Some(Cow::Owned(CompiledNumberPattern::try_compile(p)?))),
        None => Ok(None),
    }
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
/// # Edge Cases
///
/// - Scientific exponents are combined using `i64::saturating_add` so extreme exponents cannot panic.
/// - Signed zero inputs (`"-0"`, `"-0.00"`, `"-0E5"`) drop the `'-'` sign and normalize to `"0"` or
///   `"0E<exp>"`.
/// - Trailing zeros introduced when `shift > 0` are preserved on integer outputs (`"1.5"`, `+2` -> `"150"`),
///   while trailing fractional zeros past `'.'` are stripped (`"150"`, `-2` -> `"1.5"`).
///
/// # Examples
///
/// ```text
/// scale_decimal_str_pow10("12.34", -2) == "0.1234"
/// scale_decimal_str_pow10("0.5", 2)    == "50"
/// scale_decimal_str_pow10("-0.0", -2)  == "0"
/// scale_decimal_str_pow10("1.5E3", -2) == "1.5E1"
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (Percentage `%` and per-mille `‰` pattern scaling)
pub fn scale_decimal_str_pow10(s: &str, shift: i32) -> String {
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
    // Example: "12.34" has int_p="12" (len 2), all="1234"; shift=-2 yields point=0 -> "0.1234".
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
    // Ensure a non-empty integer component ("0") when all integer digits were zeros.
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
    // Re-append the decimal point only when significant fractional digits remain.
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
    // Check minus before plus and leading before trailing so prefix signs win over suffix signs.
    if let Some(stripped) = s.strip_prefix('-') {
        (true, stripped)
    } else if let Some(stripped) = s.strip_suffix('-') {
        (true, stripped)
    } else if let Some(stripped) = s.strip_prefix('+') {
        (false, stripped)
    } else if let Some(stripped) = s.strip_suffix('+') {
        (false, stripped)
    } else {
        // Unsigned value defaults to positive polarity.
        (false, s)
    }
}

/// Output of `resolve_pattern_affixes_and_sign_compiled` describing the stripped body and pattern metadata.
///
/// Carries the resolved sign polarity, the un-affixed numeric body slice, and pattern-level grouping
/// and scaling constraints needed by downstream normalization steps.
pub struct ResolvedPatternMatch<'a> {
    /// `true` when the negative subpattern or a negative sign matched; `false` otherwise.
    pub is_neg: bool,
    /// Inner numeric body slice after stripping matched prefix/suffix affixes, `*<pad_char>` padding,
    /// and any resolved outer sign character.
    pub body_str: &'a str,
    /// Optional `(primary, secondary)` grouping interval sizes from the compiled positive subpattern,
    /// used in strict mode to validate grouping separator placement before stripping.
    pub strict_grp_size: Option<(usize, usize)>,
    /// Base-10 scaling exponent implied by `%` (`2`) or `‰` (`3`) in the pattern, or `0` when absent.
    pub scale_pow10: i32,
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
/// # Edge Cases
///
/// - When a two-subpattern pattern (`pos;neg`) has identical affixes on both sides or strictly longer
///   positive affixes, ambiguous inputs matching both resolve as positive.
/// - When a two-subpattern pattern uses parentheses in the negative subpattern (e.g. `#,##0;(#,##0)`),
///   lax mode still rejects a bare `'-'` sign so parenthesized negatives are not silently bypassed.
/// - When `BeforePrefix` pad precedes a `'-'` sign in single-subpattern mode (e.g. `***-$100`), the
///   leading pad characters are consumed before checking `'-'` and the positive prefix, provided the
///   pad character itself is not `'-'`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textNumberCheckPolicy`)
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`textNumberPattern` subpatterns, affixes, and `*<pad_char>`)
pub fn resolve_pattern_affixes_and_sign_compiled<'a>(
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

        // Attempt affix+pad matching for both negative and positive subpatterns independently.
        let neg_match =
            strip_clean_affixes_and_pad(clean, neg_pre_clean, neg_suf_clean, effective_neg_pad);
        let pos_match = strip_clean_affixes_and_pad(clean, pos_pre_clean, pos_suf_clean, pos_pad);
        match (neg_match, pos_match) {
            // Tie-break when both affixes match: prefer positive if affixes are identical or
            // positive affixes are strictly more specific (longer) than negative affixes.
            (Some(_neg_inner), Some(pos_inner))
                if (neg_pre_clean, neg_suf_clean, effective_neg_pad)
                    == (pos_pre_clean, pos_suf_clean, pos_pad)
                    || pos_pre_clean.len().saturating_add(pos_suf_clean.len())
                        > neg_pre_clean.len().saturating_add(neg_suf_clean.len()) =>
            {
                // When positive affixes are empty in lax mode, still honor an explicit outer '+'/'-'.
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
                // First retry positive affixes with unquoted '+' omitted (e.g. pattern "+#0" on "42").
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
                    let (is_neg_sign, trimmed_sign) =
                        if let Some(stripped) = clean.strip_prefix('-') {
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
                    // Retry positive affixes after removing the outer sign; otherwise accept bare
                    // digits only when the pattern is unscaled and positive affixes are lax-optional.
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
                                strip_clean_affixes_and_pad(
                                    rest,
                                    pos_pre_clean,
                                    pos_suf_clean,
                                    None,
                                )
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
                            // Strict single-subpattern without '+' forbids an explicit '+' sign.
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
                // 5-tier lax cascade for patterns with unquoted '+':
                // 1) exact '+' affixes, 2) negated '-' affixes, 3) '+' omitted,
                // 4) leading/trailing '-' with '+' omitted, 5) bare optional-affix fallback.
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
                // Leading '-' before positive prefix/pad (e.g. "-$100").
                (true, inner)
            } else if let Some(inner) = pos_pad.and_then(|(ch, pad_pos)| {
                // Leading `BeforePrefix` pad followed by '-' before prefix (e.g. "***-$100").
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
                // Positive affixes matched directly; if prefix is empty, accept inner leading '-' or '+'.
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
                // or accept bare digits if affixes are optional under lax rules (`lax_optional_no_plus`).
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
                    // Unscaled pattern with optional non-plus affixes accepts bare signed/unsigned body.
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
/// # Edge Cases
///
/// - When `BeforePrefix` pad `ch` collides with the leading character of `pre_clean` (or `AfterSuffix`
///   pad `ch` collides with the trailing character of `suf_clean`), stripping continues only while
///   another copy of `pre_clean`/`suf_clean` remains exposed and (for digit `ch`) length stays above
///   the affix length.
/// - In `BeforeSuffix` and `AfterSuffix` with empty suffix, digit pad characters (`'0'`–`'9'`) are
///   never stripped from the tail so significant trailing digits are never lost.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`*<pad_char>` padding in `textNumberPattern`)
pub fn strip_clean_affixes_and_pad<'a>(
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
                // No literal prefix: trim leading pad chars while keeping at least one digit if `ch` is `'0'..'9'`.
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
                // No literal suffix: trim trailing non-digit pad chars (preserving trailing digit values).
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

/// Test helper that unquotes pattern-syntax `prefix` and `suffix` strings and delegates to
/// `strip_clean_affixes_and_pad`.
///
/// # Arguments
///
/// - `input`: Candidate number string to strip.
/// - `prefix`: Raw ICU pattern prefix text (parsed via `CompiledNumberPattern::parse_lenient`).
/// - `suffix`: Raw ICU pattern suffix text (parsed as a standalone pattern prefix to unquote).
/// - `pad`: Optional `(pad_char, PatternPadPos)` specifier.
///
/// # Returns
///
/// `Some(inner)` when all required affixes match and are stripped; `None` otherwise.
#[cfg(any(test, feature = "test-helpers"))]
#[doc(hidden)]
pub fn strip_pattern_affixes_and_pad<'a>(
    input: &'a str,
    prefix: &str,
    suffix: &str,
    pad: Option<(char, PatternPadPos)>,
) -> Option<&'a str> {
    // Parse each affix string leniently as a standalone subpattern so quoted literals are unescaped.
    let pre = CompiledNumberPattern::parse_lenient(prefix)
        .positive
        .prefix
        .clean;
    let suf = CompiledNumberPattern::parse_lenient(suffix)
        .positive
        .prefix
        .clean;
    strip_clean_affixes_and_pad(input, &pre, &suf, pad)
}

/// Test helper that extracts raw prefix/suffix slices, grouping sizes, and pad metadata from a
/// single `dfdl:textNumberPattern` subpattern.
///
/// # Arguments
///
/// - `subpattern`: Single ICU `DecimalFormat` subpattern string (without `;` subpattern separator).
///
/// # Returns
///
/// `PatternAffixes` tuple `(prefix, suffix, grouping_sizes, pad)` with raw slices from `subpattern`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
#[cfg(any(test, feature = "test-helpers"))]
#[doc(hidden)]
pub fn extract_pattern_affixes(subpattern: &str) -> PatternAffixes<'_> {
    let compiled = CompiledNumberPattern::parse_lenient(subpattern);
    let pos = compiled.positive;
    let pre_len = pos.prefix.raw.len();
    let suf_len = pos.suffix.raw.len();
    // Compute raw prefix slice, skipping any leading `*<pad_char>` when `BeforePrefix` is active.
    let prefix = if pos.body.is_empty() {
        subpattern
    } else if pos
        .pad
        .is_some_and(|(_, p)| p == PatternPadPos::BeforePrefix)
    {
        let pad_len = pos
            .pad
            .map_or(0, |(ch, _)| 1usize.saturating_add(ch.len_utf8()));
        subpattern
            .get(pad_len..pad_len.saturating_add(pre_len))
            .unwrap_or("")
    } else {
        subpattern.get(..pre_len).unwrap_or("")
    };
    // Compute raw suffix slice, excluding any trailing `*<pad_char>` when `AfterSuffix` is active.
    let suffix = if pos.body.is_empty() || suf_len == 0 {
        ""
    } else if pos
        .pad
        .is_some_and(|(_, p)| p == PatternPadPos::AfterSuffix)
    {
        let pad_len = pos
            .pad
            .map_or(0, |(ch, _)| 1usize.saturating_add(ch.len_utf8()));
        let end = subpattern.len().saturating_sub(pad_len);
        subpattern
            .get(end.saturating_sub(suf_len)..end)
            .unwrap_or("")
    } else {
        subpattern
            .get(subpattern.len().saturating_sub(suf_len)..)
            .unwrap_or("")
    };
    (prefix, suffix, compiled.grouping_sizes, pos.pad)
}

/// Test wrapper around `compute_dual_grouping_sizes` returning `(primary, secondary)` group widths.
///
/// # Arguments
///
/// - `body`: Numeric body slice of a `dfdl:textNumberPattern` subpattern.
///
/// # Returns
///
/// `(Some(primary), Some(secondary))` or `(None, None)` when no `,` grouping separator is present.
#[cfg(any(test, feature = "test-helpers"))]
#[doc(hidden)]
pub fn extract_dual_grouping_sizes(body: &str) -> (Option<usize>, Option<usize>) {
    compute_dual_grouping_sizes(body)
}

/// Test helper reporting whether `pat` contains an unquoted `V` or `P` in its positive body.
///
/// # Arguments
///
/// - `pat`: Raw `dfdl:textNumberPattern` string.
///
/// # Returns
///
/// `true` if the compiled pattern classifies `has_vp` (virtual decimal point `V` or scaling `P`).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
#[cfg(any(test, feature = "test-helpers"))]
#[doc(hidden)]
pub fn pattern_has_unquoted_vp(pat: &str) -> bool {
    CompiledNumberPattern::parse_lenient(pat).has_vp
}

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

/// Trims occurrences of any character in `pad` from `val` according to `trim_kind`.
///
/// Preserves `"0"` when trimming `'0'` padding from an all-zero value (such as `"000"` with
/// `pad = "0"`) so zero values do not vanish into an empty string.
///
/// # Arguments
///
/// - `val`: Input slice to trim.
/// - `pad`: Set of pad characters (typically a single character from `dfdl:textPadChar`).
/// - `trim_kind`: Trimming direction (`Head`, `Tail`, `Both`, `PadChar`, or `None`).
///
/// # Returns
///
/// Trimmed slice of `val`, or `"0"` if `val` consisted solely of `'0'` bytes and `pad` contains `'0'`.
///
/// # Edge Cases
///
/// - `TextTrimKind::PadChar` trims both ends identically to `TextTrimKind::Both`.
/// - `TextTrimKind::None` returns `val` unchanged (even if `val` is all `'0'`s).
/// - Multi-character `pad` strings match any constituent `char` via `pad.contains(c)`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (`dfdl:textTrimKind`, `dfdl:textPadChar`)
pub fn trim_pad_directional<'a>(val: &'a str, pad: &str, trim_kind: TextTrimKind) -> &'a str {
    // Strip pad characters only from the configured end(s).
    let trimmed = match trim_kind {
        TextTrimKind::Head => val.trim_start_matches(|c: char| pad.contains(c)),
        TextTrimKind::Tail => val.trim_end_matches(|c: char| pad.contains(c)),
        TextTrimKind::Both | TextTrimKind::PadChar => val.trim_matches(|c: char| pad.contains(c)),
        TextTrimKind::None => val,
    };
    // Prevent zero-padding removal from collapsing an all-zero numeric field (e.g. "000") to "".
    if trimmed.is_empty() && !val.is_empty() && pad.contains('0') && val.bytes().all(|b| b == b'0')
    {
        "0"
    } else {
        trimmed
    }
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

/// Matches `needle` at the start of `haystack`, optionally ignoring case, and returns the matched
/// byte length in `haystack`.
///
/// # Arguments
///
/// - `haystack`: Target slice whose prefix is tested.
/// - `needle`: Substring to match at byte offset `0` of `haystack`.
/// - `ignore_case`: `true` for case-insensitive matching; `false` for exact byte-prefix matching.
///
/// # Returns
///
/// `Some(matched_byte_len)` in `haystack` (which may differ from `needle.len()` for non-ASCII
/// case-folding), or `None` if `haystack` does not start with `needle`.
///
/// # Edge Cases
///
/// - Fast-paths when both `haystack` and `needle` are pure ASCII using `eq_ignore_ascii_case`.
/// - Non-ASCII case-insensitive matching compares `char::to_lowercase()` iterators per character.
fn match_prefix_case(haystack: &str, needle: &str, ignore_case: bool) -> Option<usize> {
    // Exact byte-prefix fast path when case sensitivity is required.
    if !ignore_case {
        return haystack.starts_with(needle).then_some(needle.len());
    }
    // ASCII fast path avoids allocating/iterating `ToLowercase` state machines.
    if haystack.is_ascii() && needle.is_ascii() {
        let len = needle.len();
        return haystack
            .get(..len)
            .filter(|h| h.eq_ignore_ascii_case(needle))
            .map(|_| len);
    }
    // General Unicode path: track exact byte boundary reached in `haystack`.
    let mut h_chars = haystack.char_indices();
    for nc in needle.chars() {
        let (_, hc) = h_chars.next()?;
        if hc != nc && hc.to_lowercase().ne(nc.to_lowercase()) {
            return None;
        }
    }
    Some(h_chars.next().map_or(haystack.len(), |(idx, _)| idx))
}

/// Finds the first occurrence of `needle` in `haystack`, optionally ignoring case.
///
/// # Arguments
///
/// - `haystack`: String to search.
/// - `needle`: Non-empty substring to locate.
/// - `ignore_case`: `true` for case-insensitive search; `false` for exact match.
///
/// # Returns
///
/// `Some((byte_offset, matched_byte_len))` in `haystack` for the earliest match, or `None` if
/// `needle` is empty or does not occur.
fn find_substr_case(haystack: &str, needle: &str, ignore_case: bool) -> Option<(usize, usize)> {
    // Reject empty needles so callers never split on zero-width boundaries.
    if needle.is_empty() {
        return None;
    }
    // Scan at valid UTF-8 character boundaries only.
    for (idx, _) in haystack.char_indices() {
        if let Some(len) = match_prefix_case(haystack.get(idx..)?, needle, ignore_case) {
            return Some((idx, len));
        }
    }
    None
}

/// Splits a trimmed number body `raw` into `(mantissa, Some(exponent_tail))` or `(raw, None)`
/// according to `dfdl:textStandardExponentRep` (`exp_rep`), `ignore_case`, and strict casing rules.
///
/// Handles four exponent-representation modes:
/// 1. Custom non-empty `exp_rep` other than `"E"`/`"e"` (e.g., `"*10^"`): splits at the first
///    occurrence (respecting `ignore_case`) and rejects duplicate occurrences.
/// 2. Empty `exp_rep == Some("")`: splits at the first `'+'` or `'-'` (at index `>= 1`) that
///    immediately follows an ASCII digit or `decimal_sep`, supporting Fortran-style `"1.5+3"`
///    without an `'E'` character.
/// 3. Explicit `"E"` or `"e"` `exp_rep`: matches `'E'`/`'e'` per `ignore_case` and rejects
///    duplicate `'E'`/`'e'` markers in the exponent tail.
/// 4. Absent `exp_rep` (`None`): defaults to `'E'` only when `strict_default_e_case && !ignore_case`,
///    otherwise accepting `'E'` or `'e'`, and rejects duplicate `'E'`/`'e'` markers.
///
/// # Arguments
///
/// - `raw`: Affix-stripped numeric body slice.
/// - `exp_rep`: Optional configured `dfdl:textStandardExponentRep` string.
/// - `decimal_sep`: Effective decimal separator (used when `exp_rep == Some("")` to recognize
///   sign-delimited exponents immediately after a trailing decimal point, e.g. `"1.+2"`).
/// - `ignore_case`: `true` when `dfdl:ignoreCase="yes"`.
/// - `strict_default_e_case`: When `true` and `exp_rep` is `None` (and `!ignore_case`), requires
///   uppercase `'E'` instead of accepting `'e'`.
///
/// # Returns
///
/// - `Some((mantissa, Some(exp_tail)))` when a single valid exponent delimiter is found.
/// - `Some((raw, None))` when no exponent delimiter is present.
/// - `None` if a duplicate exponent marker is encountered or UTF-8 slicing fails.
///
/// # Edge Cases
///
/// - For `exp_rep == Some("")`, leading `'+'`/`'-'` signs at index `0` are skipped (`skip(1)`) so a
///   mantissa sign is never misclassified as an exponent delimiter.
/// - Custom `exp_rep` values matching `"E"`/`"e"` (or case-insensitively matching `"E"` when
///   `ignore_case` is `true`) fall through to the single-character `'E'`/`'e'` regime rather than
///   substring scanning.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`dfdl:textStandardExponentRep`)
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
pub fn split_exponent_parts<'a>(
    raw: &'a str,
    exp_rep: Option<&str>,
    decimal_sep: &str,
    ignore_case: bool,
    strict_default_e_case: bool,
) -> Option<(&'a str, Option<&'a str>)> {
    if let Some(exp) = exp_rep {
        // Case 1: Custom multi-char or non-'E'/'e' exponent delimiter (e.g., "*10^", "exp").
        if !exp.is_empty()
            && exp != "E"
            && exp != "e"
            && !(ignore_case && exp.eq_ignore_ascii_case("E"))
        {
            if let Some((pos, elen)) = find_substr_case(raw, exp, ignore_case) {
                let before = raw.get(..pos)?;
                let after = raw.get(pos.saturating_add(elen)..)?;
                // Reject inputs containing more than one exponent delimiter.
                if find_substr_case(after, exp, ignore_case).is_some() {
                    return None;
                }
                return Some((before, Some(after)));
            }
            return Some((raw, None));
        }
        // Case 2: Empty `textStandardExponentRep=""` — exponent begins at an interior '+'/'-'
        // immediately following an ASCII digit or a decimal separator preceded by digits.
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
                // Keep the '+'/'-' sign attached to `exp_tail` so sign validation inspects it.
                return Some((raw.get(..pos)?, Some(raw.get(pos..)?)));
            }
            return Some((raw, None));
        }
        // Case 3: Explicit single-char 'E' or 'e' exponent delimiter.
        let found = if ignore_case {
            raw.find(['E', 'e'])
        } else {
            raw.find(exp)
        };
        if let Some(pos) = found {
            let before = raw.get(..pos)?;
            let after = raw.get(pos.saturating_add(1)..)?;
            // Reject duplicate 'E'/'e' markers inside the exponent tail.
            if after.contains(['E', 'e']) {
                return None;
            }
            Some((before, Some(after)))
        } else {
            Some((raw, None))
        }
    } else {
        // Case 4: Default exponent delimiter when `textStandardExponentRep` is unspecified.
        let found = if strict_default_e_case && !ignore_case {
            raw.find('E')
        } else {
            raw.find(['E', 'e'])
        };
        if let Some(pos) = found {
            let before = raw.get(..pos)?;
            let after = raw.get(pos.saturating_add(1)..)?;
            // Reject duplicate 'E'/'e' markers inside the exponent tail.
            if after.contains(['E', 'e']) {
                return None;
            }
            Some((before, Some(after)))
        } else {
            Some((raw, None))
        }
    }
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
    use alloc::string::ToString;
    // Stage 1: Resolve pre-compiled or fallback pattern metadata and inspect outer whitespace.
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

    // Stage 8: Validate and strip grouping separators on the integer portion.
    let sanitized_grp = if strict {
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
        && !super::format::decimal_sep_contains(eff_dec_sep, ".")
        && grouping_sep != "."
        && sanitized_spaces.contains('.')
    {
        return None;
    }
    // Replace matched effective decimal separator alternative (e.g. ',') with canonical ASCII '.'.
    let normalized_dec = if let Some((idx, sep_len)) =
        super::format::find_decimal_sep_in(&sanitized_spaces, eff_dec_sep)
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

/// Checks whether `s` starts or ends with any Unicode whitespace character, fast-pathing ASCII bytes.
///
/// # Arguments
///
/// - `s`: String slice to inspect.
///
/// # Returns
///
/// `true` if the first or last `char` of `s` satisfies `char::is_whitespace`; `false` for empty
/// strings or strings whose outer characters are non-whitespace.
#[inline]
pub fn has_outer_whitespace(s: &str) -> bool {
    let bytes = s.as_bytes();
    // Fast path: when both boundary bytes are ASCII, test `is_ascii_whitespace` without UTF-8 decoding.
    if let (Some(&first), Some(&last)) = (bytes.first(), bytes.last()) {
        if first.is_ascii() && last.is_ascii() {
            return first.is_ascii_whitespace() || last.is_ascii_whitespace();
        }
    }
    // General Unicode fallback for non-ASCII boundary characters (e.g. NBSP `\u{00A0}`).
    s.starts_with(char::is_whitespace) || s.ends_with(char::is_whitespace)
}
