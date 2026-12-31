//! Subpattern affix, `*<pad_char>` padding, sign resolution, and exponent splitting helpers.

extern crate alloc;

use dfdl_sir::semantic::{CompiledNumberPattern, PatternPadPos};
use dfdl_sir::types::TextTrimKind;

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

/// Matches a two-subpattern (`pos;neg`) compiled number pattern against `clean`.
fn match_two_subpatterns<'a>(
    clean: &'a str,
    compiled: &CompiledNumberPattern,
    strict: bool,
) -> Option<(bool, &'a str)> {
    let neg = compiled.negative.as_ref()?;
    let pos = &compiled.positive;
    let pos_pad = pos.pad;
    let scale_pow10 = compiled.scale_pow10;
    Some({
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
    })
}

/// Matches a single-subpattern (`pos` only) compiled number pattern against `clean`.
fn match_single_subpattern<'a>(
    clean: &'a str,
    compiled: &CompiledNumberPattern,
    strict: bool,
) -> Option<(bool, &'a str)> {
    let pos = &compiled.positive;
    let pos_pad = pos.pad;
    let scale_pow10 = compiled.scale_pow10;
    Some({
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
    })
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

    let scale_pow10 = compiled.scale_pow10;

    let (is_neg, body_str) = if compiled.negative.is_some() {
        match_two_subpatterns(clean, compiled, strict)?
    } else {
        match_single_subpattern(clean, compiled, strict)?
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
                    && super::super::format::find_decimal_sep_in(prefix, decimal_sep)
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
