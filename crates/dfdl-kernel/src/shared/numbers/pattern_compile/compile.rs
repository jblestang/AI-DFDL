//! Strict Pest-driven ICU number subpattern compiler and dual-grouping extraction.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use dfdl_types::error::{DFDLError, DFDLErrorKind};

use super::*;

/// Constructs a `SchemaDefinition` error for an invalid `textNumberPattern`.
///
/// Formats the standard DFDL prefix `"Schema Definition Error: Invalid textNumberPattern '<pat>': <detail>"`
/// expected by schema validation tests and diagnostics.
///
/// # Arguments
///
/// - `pat`: The offending `textNumberPattern` string as written in the schema.
/// - `detail`: Specific human-readable reason the pattern failed validation.
///
/// # Returns
///
/// A `DFDLError` of kind `DFDLErrorKind::SchemaDefinition`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
#[inline]
pub(super) fn sde_invalid(pat: &str, detail: &str) -> DFDLError {
    DFDLError::new(
        DFDLErrorKind::SchemaDefinition,
        &alloc::format!(
            "Schema Definition Error: Invalid textNumberPattern '{}': {}",
            pat,
            detail
        ),
    )
    .with_sde_kind(dfdl_core::SdeKind::InvalidNumberPattern)
}

/// Computes `(primary, secondary)` grouping intervals from a pattern body slice.
///
/// Inspects only the integer portion of `body` (everything before `.` or `V`).
/// Primary grouping is the count of digit/significant slots (`#`, `0-9`, `@`)
/// after the rightmost `,`, and secondary grouping is the count of slots between
/// the second-to-last `,` and the last `,` (defaulting to `primary` when fewer
/// than two commas exist or the secondary group is empty).
///
/// # Arguments
///
/// - `body`: Numeric body slice of a subpattern (excluding affixes and pad specifiers).
///
/// # Returns
///
/// `(Some(primary), Some(secondary))` if at least one `,` is followed by one or
/// more digit slots in the integer portion; otherwise `(None, None)`.
///
/// # Examples
///
/// ```text
/// "#,##0.00"   -> (Some(3), Some(3))  // standard thousands grouping
/// "#,##,###0"  -> (Some(4), Some(2))  // dual grouping (4 primary, 2 secondary)
/// "#,##0,.00"  -> (None, None)        // trailing comma leaves 0 primary slots
/// "0.00"       -> (None, None)        // no grouping separator
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
/// - [Unicode LDML Numbers](https://unicode.org/reports/tr35/tr35-numbers.html)
#[doc(hidden)]
pub fn compute_dual_grouping_sizes(body: &str) -> (Option<usize>, Option<usize>) {
    // Strip any fractional (`.`) or virtual decimal (`V`) portion before scanning commas.
    let int_body = body
        .find(['.', 'V'])
        .and_then(|dot| body.get(..dot))
        .unwrap_or(body);
    // No comma in the integer part means grouping is disabled.
    let Some(last_comma) = int_body.rfind(',') else {
        return (None, None);
    };
    let count_slots = |s: &str| {
        s.chars()
            .filter(|c| matches!(c, '#' | '0'..='9' | '@'))
            .count()
    };
    // Primary group size is the slot count to the right of the rightmost comma.
    let primary = count_slots(int_body.get(last_comma.saturating_add(1)..).unwrap_or(""));
    if primary == 0 {
        return (None, None);
    }
    // Secondary group size comes from the immediately preceding comma-delimited segment, if non-empty.
    let secondary = int_body
        .get(..last_comma)
        .unwrap_or("")
        .rfind(',')
        .map(|prev| {
            count_slots(
                int_body
                    .get(prev.saturating_add(1)..last_comma)
                    .unwrap_or(""),
            )
        })
        .filter(|&sec| sec > 0)
        .unwrap_or(primary);
    (Some(primary), Some(secondary))
}

/// Appends unescaped quoted literal content simultaneously to all three affix output buffers.
///
/// Inside ICU quoted literals (`'...'`), two consecutive apostrophes (`''`)
/// represent a single literal apostrophe `'`.
///
/// # Arguments
///
/// - `inner`: Slice inside the enclosing single quotes (with outer quotes already stripped).
/// - `a`: Primary `clean` buffer.
/// - `b`: `clean_negate_plus` buffer.
/// - `c`: `clean_strip_plus` buffer.
pub(super) fn push_unescaped_quoted(inner: &str, a: &mut String, b: &mut String, c: &mut String) {
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        // Collapse doubled `''` escape sequences into a single literal `'`.
        if ch == '\'' && chars.peek() == Some(&'\'') {
            let _ = chars.next();
        }
        a.push(ch);
        b.push(ch);
        c.push(ch);
    }
}

/// Compiles a strict Pest `Rule::prefix` or `Rule::suffix` node into a `CompiledAffix`.
///
/// Unquotes literals, tracks unquoted `+` sign markers for negative/lax variants,
/// detects `%` (`10^2`) and `‰` (`10^3`) scaling indicators, and computes lax
/// optionality flags.
///
/// # Arguments
///
/// - `pair`: Pest `Pair<'_, Rule>` matching `Rule::prefix` or `Rule::suffix`.
///
/// # Returns
///
/// A tuple `(affix, scale_pow10)` where `scale_pow10` is `2` for `%`, `3` for `‰`,
/// or `0` if neither unquoted scaling symbol appears in this affix.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
/// - [Unicode LDML Numbers](https://unicode.org/reports/tr35/tr35-numbers.html)
fn compile_affix_pair(pair: pest::iterators::Pair<'_, Rule>) -> (CompiledAffix, i32) {
    let raw = String::from(pair.as_str());
    let mut clean = String::with_capacity(raw.len());
    let mut clean_negate_plus = String::with_capacity(raw.len());
    let mut clean_strip_plus = String::with_capacity(raw.len());
    let mut has_unquoted_plus = false;
    let mut lax_optional_no_plus = true;
    let mut lax_optional_allow_plus = true;
    let mut scale_pow10 = 0i32;

    for item in pair.into_inner() {
        match item.as_rule() {
            Rule::escaped_quote => {
                // Standalone `''` outside `'...'` yields a mandatory literal `'`.
                // Neither lax flag may treat an explicit escaped apostrophe as optional.
                clean.push('\'');
                clean_negate_plus.push('\'');
                clean_strip_plus.push('\'');
                lax_optional_no_plus = false;
                lax_optional_allow_plus = false;
            }
            Rule::quoted_literal => {
                // Unwrap outer `'...'` quotes; quoted text remains optional under lax policy.
                // `s` is guaranteed to start and end with `'` by `Rule::quoted_literal`.
                let s = item.as_str();
                let inner = s.get(1..s.len().saturating_sub(1)).unwrap_or("");
                push_unescaped_quoted(
                    inner,
                    &mut clean,
                    &mut clean_negate_plus,
                    &mut clean_strip_plus,
                );
            }
            Rule::plus_sign => {
                // Unquoted `+` maps to `+` in `clean`, `-` in `clean_negate_plus`, and empty in `clean_strip_plus`.
                // Because `clean_strip_plus` omits `+`, `lax_optional_allow_plus` remains unchanged.
                has_unquoted_plus = true;
                clean.push('+');
                clean_negate_plus.push('-');
                lax_optional_no_plus = false;
            }
            Rule::percent_sign | Rule::permille_sign | Rule::minus_sign | Rule::affix_literal => {
                // Record the first unquoted `%` (`10^2`) or `‰` (`10^3`) scaling symbol.
                // Subsequent scaling symbols in the same affix do not multiply `scale_pow10`.
                if item.as_rule() == Rule::percent_sign && scale_pow10 == 0 {
                    scale_pow10 = 2;
                } else if item.as_rule() == Rule::permille_sign && scale_pow10 == 0 {
                    scale_pow10 = 3;
                }
                let s = item.as_str();
                clean.push_str(s);
                clean_negate_plus.push_str(s);
                clean_strip_plus.push_str(s);
                // Non-whitespace unquoted literal text is required even under lax matching.
                lax_optional_no_plus = false;
                lax_optional_allow_plus = false;
            }
            Rule::affix_ws => {
                // Whitespace is preserved verbatim but leaves lax-optional flags enabled.
                let s = item.as_str();
                clean.push_str(s);
                clean_negate_plus.push_str(s);
                clean_strip_plus.push_str(s);
            }
            _ => {}
        }
    }

    let has_whitespace = clean.chars().any(char::is_whitespace);
    (
        CompiledAffix {
            raw,
            clean,
            clean_negate_plus,
            clean_strip_plus,
            has_unquoted_plus,
            has_whitespace,
            lax_optional_no_plus,
            lax_optional_allow_plus,
            has_disallowed_affix_special: false,
        },
        scale_pow10,
    )
}

/// Extracts `(primary, secondary)` grouping intervals and comma presence from a Pest integer AST node.
///
/// Accepts either `Rule::grouped_int_with_dot` or `Rule::grouped_int_no_dot`.
/// Note that a trailing comma immediately before `.` or `V` (e.g. `#,##0,.00`)
/// is permitted by the strict grammar and sets `has_comma = true` (so schema
/// validation still requires `textStandardGroupingSeparator`), while returning
/// `None` for active grouping sizes because no digit slots follow the last comma.
///
/// # Arguments
///
/// - `pair`: Pest `Pair<'_, Rule>` matching `grouped_int_with_dot` or `grouped_int_no_dot`.
///
/// # Returns
///
/// `(grouping_sizes, has_comma)` where `grouping_sizes` is `Some((primary, secondary))`
/// when valid non-empty intervals exist, and `has_comma` indicates whether any `,`
/// separator appeared in the integer body.
fn extract_grouping_from_int_node(
    pair: pest::iterators::Pair<'_, Rule>,
) -> (Option<(usize, usize)>, bool) {
    let is_with_dot = pair.as_rule() == Rule::grouped_int_with_dot;
    // Trailing `,` directly under `grouped_int_with_dot` invalidates interval grouping
    // because no digit slots follow the final separator before `.` or `V`.
    let has_trailing_comma = is_with_dot
        && pair
            .clone()
            .into_inner()
            .any(|p| p.as_rule() == Rule::group_sep);
    // Unwrap `grouped_int_no_dot` when invoked on `grouped_int_with_dot`.
    let no_dot = if is_with_dot {
        pair.into_inner()
            .find(|p| p.as_rule() == Rule::grouped_int_no_dot)
    } else {
        Some(pair)
    };
    let Some(no_dot) = no_dot else {
        return (None, has_trailing_comma);
    };

    let mut seg_lens: Vec<usize> = Vec::new();
    let mut cur_sep_run = 0usize;
    let mut has_comma = has_trailing_comma;

    // Collect digit-slot counts per comma-delimited segment.
    for child in no_dot.into_inner() {
        match child.as_rule() {
            Rule::group_sep => {
                has_comma = true;
                cur_sep_run = cur_sep_run.saturating_add(1);
                // Consecutive commas (e.g. `#,,000`) insert a zero-length segment between them.
                if cur_sep_run > 1 {
                    seg_lens.push(0);
                }
            }
            Rule::hash_only_seg | Rule::mixed_or_digit_seg | Rule::digit_only_seg => {
                // Reset consecutive-separator tracker and record this segment's character width.
                cur_sep_run = 0;
                seg_lens.push(child.as_str().chars().count());
            }
            _ => {}
        }
    }

    // Require at least one comma, no trailing comma, and at least two segments (`left,right`).
    if !has_comma || has_trailing_comma || seg_lens.len() < 2 {
        return (None, has_comma);
    }
    // Empty primary group (e.g. trailing comma) disables runtime grouping insertion.
    let primary = seg_lens.last().copied().unwrap_or(0);
    if primary == 0 {
        return (None, has_comma);
    }
    // Use the penultimate segment for secondary grouping if present and non-empty;
    // consecutive commas (`prev == 0`) fall back to `primary`.
    let secondary = if seg_lens.len() >= 3 {
        let prev = seg_lens
            .get(seg_lens.len().saturating_sub(2))
            .copied()
            .unwrap_or(0);
        if prev == 0 {
            primary
        } else {
            prev
        }
    } else {
        primary
    };
    (Some((primary, secondary)), true)
}

/// Intermediate structural metadata extracted while compiling a strict subpattern body.
#[derive(Default)]
pub(super) struct BodyCompileInfo {
    /// Classified numeric body variant (`Standard`, `SignificantDigits`, `VirtualDecimal`, or `ScalingP`).
    pub(super) kind: NumberBodyKind,
    /// Extracted `(primary, secondary)` integer grouping sizes, if valid.
    pub(super) grouping_sizes: Option<(usize, usize)>,
    /// True if any `,` grouping separator appeared in the integer body (even if trailing).
    pub(super) has_grouping: bool,
    /// True if the body uses `@` significant-digit notation.
    pub(super) has_at: bool,
    /// True if the body uses `V` (virtual decimal) or `P` (implied scaling).
    pub(super) has_vp: bool,
    /// True if the body contains an `E` exponent clause.
    pub(super) has_exp: bool,
    /// True if the exponent clause requires an explicit `+` sign (`E+`).
    pub(super) exp_requires_plus: bool,
    /// True if an all-zero fractional part is allowed for integer types.
    pub(super) allows_zero_fraction: bool,
}

/// Compiles a strict Pest numeric body node into its raw string, target width, and `BodyCompileInfo`.
///
/// Handles all four `positive_body` alternatives (`sig_digits_body`,
/// `virtual_decimal_body`, `scaling_p_body`, `standard_body`). Computes
/// `target_len` by counting all scalar characters in the body excluding
/// zero-width `V` and `P` markers.
///
/// # Arguments
///
/// - `pair`: Pest `Pair<'_, Rule>` matching one of the four strict body rules.
///
/// # Returns
///
/// `(raw_body, body_target_len, info)` summarizing the body text, display width
/// for padding, and structural classification flags.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
fn compile_body_pair(pair: pest::iterators::Pair<'_, Rule>) -> (String, usize, BodyCompileInfo) {
    let raw = String::from(pair.as_str());
    // `V` and `P` do not occupy characters in the formatted text representation.
    let target_len = raw.chars().filter(|&c| c != 'V' && c != 'P').count();
    let mut info = BodyCompileInfo::default();

    let parse_exponent = |exp_pair: pest::iterators::Pair<'_, Rule>| -> bool {
        exp_pair.into_inner().any(|c| c.as_rule() == Rule::exp_plus)
    };

    match pair.as_rule() {
        Rule::sig_digits_body => {
            // `@` significant-digit mode: requires explicit decimal separator in schema.
            info.has_at = true;
            // Significant-digit patterns may emit fractional `.0` digits for integer values.
            info.allows_zero_fraction = true;
            for child in pair.into_inner() {
                if child.as_rule() == Rule::exponent {
                    info.has_exp = true;
                    info.exp_requires_plus = parse_exponent(child);
                }
            }
            info.kind = NumberBodyKind::SignificantDigits {
                has_exp: info.has_exp,
                exp_requires_plus: info.exp_requires_plus,
            };
        }
        Rule::virtual_decimal_body => {
            // `V` virtual decimal mode: optional grouped integer part before `V` and mandatory digits after.
            info.has_vp = true;
            // Virtual decimal patterns represent fractional places without `.`, so `.0` is valid for ints.
            info.allows_zero_fraction = true;
            let mut v_scale = 0usize;
            for child in pair.into_inner() {
                match child.as_rule() {
                    Rule::grouped_int_with_dot => {
                        let (grp, has_comma) = extract_grouping_from_int_node(child);
                        info.grouping_sizes = grp;
                        info.has_grouping = has_comma;
                    }
                    Rule::v_frac_part => v_scale = child.as_str().chars().count(),
                    _ => {}
                }
            }
            info.kind = NumberBodyKind::VirtualDecimal { v_scale };
        }
        Rule::scaling_p_body => {
            // `P` implied scaling mode: strictly leading `P+0+` or strictly trailing `#*0+P+`.
            info.has_vp = true;
            let mut p_left = 0usize;
            let mut p_right = 0usize;
            let mut digit_slots = 0usize;
            for branch in pair.into_inner() {
                match branch.as_rule() {
                    Rule::p_leading => {
                        // Leading `P`s count toward `p_left`; trailing `0-9` digits count toward `digit_slots`.
                        for c in branch.into_inner() {
                            match c.as_rule() {
                                Rule::p_run => p_left = c.as_str().chars().count(),
                                Rule::p_digits => {
                                    digit_slots =
                                        digit_slots.saturating_add(c.as_str().chars().count())
                                }
                                _ => {}
                            }
                        }
                    }
                    Rule::p_trailing => {
                        // Trailing `P`s count toward `p_right`; `#` and `0-9` sum into `digit_slots`.
                        for c in branch.into_inner() {
                            match c.as_rule() {
                                Rule::p_run => p_right = c.as_str().chars().count(),
                                Rule::p_hashes | Rule::p_digits => {
                                    digit_slots =
                                        digit_slots.saturating_add(c.as_str().chars().count());
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
            }
            info.kind = NumberBodyKind::ScalingP {
                p_left,
                p_right,
                digit_slots,
            };
        }
        Rule::standard_body => {
            let mut has_decimal = false;
            let mut ends_with_dot = false;
            let mut has_frac_mandatory = false;
            let mut has_frac_part = false;
            // `standard_body` wraps either `sci_body` or `decimal_body`.
            if let Some(inner) = pair.into_inner().next() {
                for child in inner.into_inner() {
                    match child.as_rule() {
                        Rule::grouped_int_with_dot | Rule::grouped_int_no_dot => {
                            let (grp, has_comma) = extract_grouping_from_int_node(child);
                            info.grouping_sizes = grp;
                            info.has_grouping = has_comma;
                        }
                        Rule::decimal_dot => {
                            has_decimal = true;
                            // Tentatively mark trailing `.`; cleared if `frac_part` follows.
                            ends_with_dot = true;
                        }
                        Rule::frac_part => {
                            ends_with_dot = false;
                            has_frac_part = true;
                            // Mandatory `0-9` in fraction allows all-zero `.00` for integer values.
                            has_frac_mandatory = child
                                .into_inner()
                                .any(|f| f.as_rule() == Rule::frac_mandatory);
                        }
                        Rule::exponent => {
                            info.has_exp = true;
                            info.exp_requires_plus = parse_exponent(child);
                        }
                        _ => {}
                    }
                }
            }
            // Zero fractions are permitted if `.` has no fraction digits (e.g. `0.`) or at least one mandatory `0` (e.g. `0.0#`).
            info.allows_zero_fraction = has_decimal && (!has_frac_part || has_frac_mandatory);
            info.kind = NumberBodyKind::Standard {
                has_decimal,
                ends_with_dot,
                has_exp: info.has_exp,
                exp_requires_plus: info.exp_requires_plus,
            };
        }
        _ => {}
    }

    (raw, target_len, info)
}

/// Compiles a single strict `Rule::pos_subpattern` or `Rule::neg_subpattern` AST node.
///
/// Extracts any `*<pad_char>` placement, compiles `prefix` and `suffix` affixes,
/// compiles the numeric body (if present; negative subpatterns may be prefix-only
/// in ICU, such as `#;'text'`), and resolves the subpattern's `%`/`‰` scaling power.
///
/// # Arguments
///
/// - `pair`: Pest `Pair<'_, Rule>` matching `pos_subpattern` or `neg_subpattern`.
///
/// # Returns
///
/// `(subpattern, body_info, scale_pow10)` where `scale_pow10` is taken from the
/// prefix if non-zero, otherwise from the suffix.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
pub(super) fn compile_strict_subpattern(
    pair: pest::iterators::Pair<'_, Rule>,
) -> (CompiledNumberSubpattern, BodyCompileInfo, i32) {
    let raw = String::from(pair.as_str());
    let mut prefix = CompiledAffix::default();
    let mut suffix = CompiledAffix::default();
    let mut pad: Option<(char, PatternPadPos)> = None;
    let mut body = String::new();
    let mut body_target_len = 0usize;
    let mut info = BodyCompileInfo::default();
    let mut scale_pow10 = 0i32;

    // Grammar ordering in `pos_subpattern` / `neg_subpattern` ensures at most one pad rule matches.
    for child in pair.into_inner() {
        match child.as_rule() {
            // Pad rules always match `*` followed by 1 char, so `.chars().nth(1)` extracts the pad char.
            Rule::pad_before_prefix => {
                if let Some(ch) = child.as_str().chars().nth(1) {
                    pad = Some((ch, PatternPadPos::BeforePrefix));
                }
            }
            Rule::pad_after_prefix => {
                if let Some(ch) = child.as_str().chars().nth(1) {
                    pad = Some((ch, PatternPadPos::AfterPrefix));
                }
            }
            Rule::pad_before_suffix => {
                if let Some(ch) = child.as_str().chars().nth(1) {
                    pad = Some((ch, PatternPadPos::BeforeSuffix));
                }
            }
            Rule::pad_after_suffix => {
                if let Some(ch) = child.as_str().chars().nth(1) {
                    pad = Some((ch, PatternPadPos::AfterSuffix));
                }
            }
            Rule::prefix => {
                let (aff, sc) = compile_affix_pair(child);
                prefix = aff;
                // Preserve first non-zero scaling factor encountered across affixes.
                if scale_pow10 == 0 {
                    scale_pow10 = sc;
                }
            }
            Rule::suffix => {
                let (aff, sc) = compile_affix_pair(child);
                suffix = aff;
                // Only take suffix scaling when prefix did not specify `%` or `‰`.
                if scale_pow10 == 0 {
                    scale_pow10 = sc;
                }
            }
            Rule::sig_digits_body
            | Rule::virtual_decimal_body
            | Rule::scaling_p_body
            | Rule::standard_body => {
                // Delegate numeric body classification and target display width computation.
                let (b, tlen, binfo) = compile_body_pair(child);
                body = b;
                body_target_len = tlen;
                info = binfo;
            }
            _ => {}
        }
    }

    (
        CompiledNumberSubpattern {
            raw,
            prefix,
            suffix,
            body,
            body_target_len,
            pad,
        },
        info,
        scale_pow10,
    )
}
