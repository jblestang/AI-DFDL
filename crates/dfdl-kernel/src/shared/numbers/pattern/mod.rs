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

pub use dfdl_sir::semantic::PatternPadPos;
#[cfg(any(test, feature = "test-helpers"))]
use dfdl_sir::semantic::compute_dual_grouping_sizes;
use dfdl_sir::semantic::CompiledNumberPattern;

/// Subpattern affix, `*<pad_char>` padding, sign resolution, and exponent splitting helpers.
mod affixes;
/// Text-number normalization pipeline, grouping validators, and `V`/`P` virtual-decimal scaling.
mod normalize;

pub use affixes::{
    resolve_pattern_affixes_and_sign_compiled, split_exponent_parts, strip_clean_affixes_and_pad,
    trim_pad_directional, ResolvedPatternMatch,
};
#[cfg(any(test, feature = "test-helpers"))]
#[doc(hidden)]
pub use affixes::strip_pattern_affixes_and_pad;
pub use normalize::{
    apply_virtual_decimal_and_scaling_kind, format_grouped_integer,
    normalize_text_number_with_compiled, normalize_text_number_with_opts,
    validate_and_clean_integer_grouping, validate_and_clean_integer_grouping_dual,
    validate_and_clean_v_grouping, NormalizeTextNumberOpts,
};
#[cfg(any(test, feature = "test-helpers"))]
#[doc(hidden)]
pub use normalize::{
    apply_virtual_decimal_and_scaling, normalize_text_number, normalize_text_number_with_policy,
};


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
