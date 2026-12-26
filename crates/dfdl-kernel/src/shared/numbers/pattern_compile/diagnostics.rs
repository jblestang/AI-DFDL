//! Diagnostic tokenizer, malformed-pattern SDE reporting, and zoned-pattern validation.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};
use pest::Parser;

use super::compile::{push_unescaped_quoted, sde_invalid};
use super::*;

/// Lexical token emitted by the permissive `Rule::diag_pattern` grammar.
///
/// Used exclusively by `diagnose_invalid_pattern` (when `Rule::strict_pattern`
/// rejects a pattern) and `CompiledNumberPattern::compile_fallback` (for lenient
/// unit test inputs). Byte spans `(start, end)` are relative to the enclosing
/// subpattern slice.
///
/// # Variants
///
/// - `EscapedQuote`: standalone `''` outside a quoted literal (`start..end`).
/// - `Quoted`: balanced `'...'` literal with `inner` slice (`start..end`).
/// - `UnclosedQuote`: unterminated `'` run reaching subpattern end (`start..end`).
/// - `Pad`: `*<ch>` escape sequence (`start..end`, pad char `ch`).
/// - `DanglingStar`: trailing `*` with no following char (`start..start+1`).
/// - `Special`: disallowed unquoted `\u{00A4}` or `_` (`start..end`, char `ch`).
/// - `Unquoted`: any other unquoted scalar char (`start..end`, char `ch`).
#[derive(Clone, Copy)]
pub(super) enum DiagToken<'a> {
    /// Standalone doubled apostrophe `''` representing a literal `'`.
    EscapedQuote { start: usize, end: usize },
    /// Closed single-quoted literal `'...'` with inner slice exposed for unescaping.
    Quoted {
        start: usize,
        end: usize,
        inner: &'a str,
    },
    /// Unterminated single quote `'...` extending to subpattern or pattern end.
    UnclosedQuote { start: usize, end: usize },
    /// Complete two-character pad specifier `*<ch>`.
    Pad { start: usize, end: usize, ch: char },
    /// Trailing `*` without a following pad character (`0*`).
    DanglingStar { start: usize },
    /// Unquoted special character forbidden in patterns (`\u{00A4}` currency sign or `_`).
    Special { start: usize, end: usize, ch: char },
    /// Any other single unquoted character (digits, `#`, `@`, `V`, `P`, `E`, `.`, `,`, `+`, `-`, etc.).
    Unquoted { start: usize, end: usize, ch: char },
}

/// Returns the subpattern-relative half-open byte span `(start, end)` of a `DiagToken`.
///
/// # Arguments
///
/// - `tok`: Diagnostic token whose span is requested.
///
/// # Returns
///
/// Half-open byte range `(start, end)` relative to the start of its subpattern.
/// `DanglingStar` spans exactly 1 byte (`*`).
fn diag_token_span(tok: &DiagToken<'_>) -> (usize, usize) {
    match *tok {
        DiagToken::EscapedQuote { start, end }
        | DiagToken::Quoted { start, end, .. }
        | DiagToken::UnclosedQuote { start, end }
        | DiagToken::Pad { start, end, .. }
        | DiagToken::Special { start, end, .. }
        | DiagToken::Unquoted { start, end, .. } => (start, end),
        // `*` is a single ASCII byte, so end = start + 1.
        DiagToken::DanglingStar { start } => (start, start.saturating_add(1)),
    }
}

/// Tokenizes `pat` into `;`-delimited subpatterns using the permissive `Rule::diag_pattern` grammar.
///
/// Unlike `Rule::strict_pattern`, `Rule::diag_pattern` accepts arbitrary input
/// sequences without failing on syntax errors (unclosed quotes, dangling `*`,
/// misplaced special characters, >2 `;` separators, etc.), converting them into
/// structured `DiagToken` values for error diagnosis or lenient compilation.
///
/// # Arguments
///
/// - `pat`: Raw `textNumberPattern` input string.
///
/// # Returns
///
/// A vector of `(subpattern_raw, tokens)` pairs, one per unquoted `;`-separated
/// subpattern. Token byte offsets are normalized relative to `subpattern_raw`.
pub(super) fn tokenize_diag(pat: &str) -> Vec<(&str, Vec<DiagToken<'_>>)> {
    let mut out = Vec::new();
    // Bound Pest input length and call budget before parsing (`AUD-F09`).
    const MAX_PEST_INPUT_BYTES: usize = 65_536;
    if pat.len() > MAX_PEST_INPUT_BYTES {
        return out;
    }
    dfdl_core::util::init_pest_call_limit();
    // Parse permissively; `diag_pattern` matches `SOI ~ ... ~ EOI` so failure is only defensive.
    let Ok(mut pairs) = NumberPatternPestParser::parse(Rule::diag_pattern, pat) else {
        return out;
    };
    let Some(root) = pairs.next() else {
        return out;
    };
    for sub in root.into_inner() {
        // Skip `subpattern_sep` (`;`) tokens and retain only `diag_subpattern` nodes.
        if sub.as_rule() != Rule::diag_subpattern {
            continue;
        }
        // Normalize token spans relative to the start of this subpattern.
        let base = sub.as_span().start();
        let raw = sub.as_str();
        let mut toks = Vec::new();
        for item in sub.into_inner() {
            let sp = item.as_span();
            let start = sp.start().saturating_sub(base);
            let end = sp.end().saturating_sub(base);
            match item.as_rule() {
                Rule::escaped_quote => toks.push(DiagToken::EscapedQuote { start, end }),
                Rule::quoted_literal => {
                    // Strip outer quotes while keeping inner doubled apostrophes intact for later unescaping.
                    let s = item.as_str();
                    toks.push(DiagToken::Quoted {
                        start,
                        end,
                        inner: s.get(1..s.len().saturating_sub(1)).unwrap_or(""),
                    });
                }
                Rule::unclosed_quote => toks.push(DiagToken::UnclosedQuote { start, end }),
                Rule::pad_escape => {
                    // Extract the character immediately after `*`.
                    if let Some(ch) = item.as_str().chars().nth(1) {
                        toks.push(DiagToken::Pad { start, end, ch });
                    }
                }
                Rule::dangling_star => toks.push(DiagToken::DanglingStar { start }),
                Rule::disallowed_special => {
                    // Captures `\u{00A4}` (currency sign) or `_` for targeted SDE reporting.
                    if let Some(ch) = item.as_str().chars().next() {
                        toks.push(DiagToken::Special { start, end, ch });
                    }
                }
                Rule::diag_unquoted_char => {
                    // Captures any remaining single character (digits, markers, signs, literals).
                    if let Some(ch) = item.as_str().chars().next() {
                        toks.push(DiagToken::Unquoted { start, end, ch });
                    }
                }
                _ => {}
            }
        }
        out.push((raw, toks));
    }
    out
}

/// Locates the inclusive byte bounds `(start, end_incl)` of the numeric body within diagnostic tokens.
///
/// Scans for the first and last unquoted body marker (`#`, `0-9`, `@`, `P`, `V`),
/// and extends the bounds by 1 byte to include an immediately adjacent leading
/// `.` (e.g. `.00`) or trailing `.` (e.g. `00.`).
///
/// # Arguments
///
/// - `toks`: Token slice for a single diagnostic subpattern.
///
/// # Returns
///
/// `Some((start_byte, end_byte_inclusive))` relative to the subpattern when at
/// least one digit or scaling marker exists, or `None` for bodyless subpatterns
/// such as `";'text'"`.
fn find_diag_body_bounds(toks: &[DiagToken<'_>]) -> Option<(usize, usize)> {
    let (mut first, mut last, mut prev_dot, mut trail_dot) = (None, None, None, None);
    for t in toks {
        if let DiagToken::Unquoted { start, ch, .. } = *t {
            if matches!(ch, '#' | '0'..='9' | '@' | 'P' | 'V') {
                if first.is_none() {
                    first = Some(start);
                }
                last = Some(start);
                // Any subsequent digit/marker supersedes a previously seen trailing `.`.
                trail_dot = None;
            } else if ch == '.' {
                // Track a `.` immediately preceding the first digit, or immediately following the last digit.
                if first.is_none() {
                    prev_dot = Some(start);
                } else if last.is_some_and(|e| e.saturating_add(1) == start) {
                    trail_dot = Some(start);
                }
            }
        }
    }
    let (mut s, mut e) = (first?, last?);
    // Attach an immediately adjacent leading `.` (e.g. `.00`) to the body span.
    if prev_dot.is_some_and(|d| d.saturating_add(1) == s) {
        s = s.saturating_sub(1);
    }
    // Attach an immediately adjacent trailing `.` (e.g. `00.`) to the body span.
    if trail_dot.is_some_and(|d| d == e.saturating_add(1)) {
        e = e.saturating_add(1);
    }
    Some((s, e))
}

/// Builds a `CompiledAffix` from diagnostic tokens (used in fallback compilation and SDE inspection).
///
/// Unlike `compile_affix_pair`, this tolerates malformed tokens (`UnclosedQuote`,
/// `DanglingStar`, embedded `Pad`, and disallowed special characters `E`, `.`, `,`)
/// and records `has_disallowed_affix_special = true` when unquoted `E`, `.`, or `,`
/// appear in an affix.
///
/// # Arguments
///
/// - `raw`: Raw affix substring slice from the pattern.
/// - `toks`: Diagnostic tokens falling within the affix span.
///
/// # Returns
///
/// `(compiled_affix, scale_pow10)` where `scale_pow10` is `2` (`%`), `3` (`‰`), or `0`.
pub(super) fn build_diag_affix(raw: &str, toks: &[DiagToken<'_>]) -> (CompiledAffix, i32) {
    let mut clean = String::with_capacity(raw.len());
    let mut clean_negate_plus = String::with_capacity(raw.len());
    let mut clean_strip_plus = String::with_capacity(raw.len());
    let mut has_unquoted_plus = false;
    let mut lax_optional_no_plus = true;
    let mut lax_optional_allow_plus = true;
    let mut has_disallowed_affix_special = false;
    let mut scale_pow10 = 0i32;

    for tok in toks {
        match *tok {
            DiagToken::EscapedQuote { .. } => {
                // Standalone `''` yields a mandatory literal `'` in all affix buffers.
                push_unescaped_quoted(
                    "'",
                    &mut clean,
                    &mut clean_negate_plus,
                    &mut clean_strip_plus,
                );
                lax_optional_no_plus = false;
                lax_optional_allow_plus = false;
            }
            DiagToken::Quoted { inner, .. } => {
                // Balanced `'...'` quotes are optional under `textNumberCheckPolicy="lax"`.
                push_unescaped_quoted(
                    inner,
                    &mut clean,
                    &mut clean_negate_plus,
                    &mut clean_strip_plus,
                );
            }
            DiagToken::UnclosedQuote { start, end } => {
                // Skip the opening `'` and preserve remaining unclosed text in fallback mode.
                // Leaving `lax_optional_*` untouched mirrors `Quoted` for incomplete test patterns.
                let sl = raw.get(start.saturating_add(1)..end).unwrap_or("");
                push_unescaped_quoted(
                    sl,
                    &mut clean,
                    &mut clean_negate_plus,
                    &mut clean_strip_plus,
                );
            }
            DiagToken::Pad { ch, .. } => {
                // Any residual `*<ch>` inside a fallback affix is retained literally as `*` + `ch`
                // (e.g. a second or misplaced pad specifier that could not be hoisted to `pad`).
                for buf in [&mut clean, &mut clean_negate_plus, &mut clean_strip_plus] {
                    buf.push('*');
                    buf.push(ch);
                }
                lax_optional_no_plus = false;
                lax_optional_allow_plus = false;
            }
            DiagToken::DanglingStar { .. } => {
                // Preserve a trailing `*` as a mandatory literal character in fallback affixes.
                push_unescaped_quoted(
                    "*",
                    &mut clean,
                    &mut clean_negate_plus,
                    &mut clean_strip_plus,
                );
                lax_optional_no_plus = false;
                lax_optional_allow_plus = false;
            }
            DiagToken::Special { ch, .. } | DiagToken::Unquoted { ch, .. } => {
                // Unquoted `E`, `.`, and `,` are illegal inside affixes under strict ICU rules.
                if matches!(ch, 'E' | '.' | ',') {
                    has_disallowed_affix_special = true;
                }
                // Record only the first `%` (`10^2`) or `‰` (`10^3`) scaling marker encountered.
                if ch == '%' && scale_pow10 == 0 {
                    scale_pow10 = 2;
                } else if ch == '‰' && scale_pow10 == 0 {
                    scale_pow10 = 3;
                }
                if ch == '+' {
                    // Unquoted `+` becomes `-` in `clean_negate_plus` and is omitted in `clean_strip_plus`.
                    has_unquoted_plus = true;
                    clean.push('+');
                    clean_negate_plus.push('-');
                    lax_optional_no_plus = false;
                } else {
                    // All other characters are copied identically across all three affix buffers.
                    for buf in [&mut clean, &mut clean_negate_plus, &mut clean_strip_plus] {
                        buf.push(ch);
                    }
                    // Non-whitespace characters disqualify the affix from being lax-optional.
                    if !ch.is_whitespace() {
                        lax_optional_no_plus = false;
                        lax_optional_allow_plus = false;
                    }
                }
            }
        }
    }

    let has_whitespace = clean.chars().any(char::is_whitespace);
    (
        CompiledAffix {
            raw: String::from(raw),
            clean,
            clean_negate_plus,
            clean_strip_plus,
            has_unquoted_plus,
            has_whitespace,
            lax_optional_no_plus,
            lax_optional_allow_plus,
            has_disallowed_affix_special,
        },
        scale_pow10,
    )
}

/// Compiles a diagnostic token slice into a `CompiledNumberSubpattern`.
///
/// Partitions tokens around `find_diag_body_bounds` into prefix, body, and suffix,
/// computes `body_target_len` (excluding `V` and `P` and collapsing `''` inside
/// quoted tokens), and extracts a single `*<ch>` pad specifier if placed at an
/// outer or inner boundary of the prefix or suffix.
///
/// # Arguments
///
/// - `raw`: Raw subpattern slice.
/// - `toks`: Diagnostic tokens belonging to `raw`.
///
/// # Returns
///
/// A best-effort `CompiledNumberSubpattern` for error diagnosis or `parse_lenient`.
pub(super) fn compile_diag_subpattern(
    raw: &str,
    toks: &[DiagToken<'_>],
) -> CompiledNumberSubpattern {
    // If no digit/scaling markers exist, treat the entire subpattern as a prefix affix.
    let Some((b_start, b_end_incl)) = find_diag_body_bounds(toks) else {
        let (prefix, _) = build_diag_affix(raw, toks);
        return CompiledNumberSubpattern {
            raw: String::from(raw),
            prefix,
            ..CompiledNumberSubpattern::default()
        };
    };
    // Note: `b_end_incl` is the start byte of the final single-byte body marker (`#`, `0-9`,
    // `@`, `P`, `V`, or trailing `.`), so adding 1 yields the exclusive byte end `b_end`.
    let b_end = b_end_incl.saturating_add(1);
    let mut pre = Vec::new();
    let mut suf = Vec::new();
    let mut body_target_len = 0usize;
    // Partition tokens into prefix (before body), suffix (after body), and body width contributions.
    // Malformed interior tokens (`UnclosedQuote`, `Pad`, `DanglingStar`) do not add to display width.
    for t in toks {
        let (s, e) = diag_token_span(t);
        if e <= b_start {
            pre.push(*t);
        } else if s >= b_end {
            suf.push(*t);
        } else if !matches!(
            t,
            DiagToken::UnclosedQuote { .. }
                | DiagToken::Pad { .. }
                | DiagToken::DanglingStar { .. }
        ) {
            let add = match *t {
                DiagToken::Quoted { inner, .. } => {
                    // Count logical characters inside a quoted body fragment after unescaping `''`.
                    let (mut n, mut it) = (0usize, inner.chars().peekable());
                    while let Some(c) = it.next() {
                        if c == '\'' && it.peek() == Some(&'\'') {
                            let _ = it.next();
                        }
                        n = n.saturating_add(1);
                    }
                    n
                }
                // Virtual decimal (`V`) and scaling (`P`) markers occupy 0 output characters.
                DiagToken::Unquoted { ch: 'V' | 'P', .. } => 0,
                _ => 1,
            };
            body_target_len = body_target_len.saturating_add(add);
        }
    }

    let mut pad = None;
    let mut pre_raw = raw.get(..b_start).unwrap_or("");
    let mut suf_raw = raw.get(b_end..).unwrap_or("");
    // Extract a `*<ch>` pad specifier if positioned at the start or end of `pre`, or start/end of `suf`.
    // Only outer/inner boundary slots are valid ICU pad positions; any interior `*<ch>`
    // leaves `pad == None` so `diagnose_invalid_pattern` can flag it as misplaced.
    if let Some(idx) = pre.iter().position(|t| matches!(t, DiagToken::Pad { .. })) {
        if let Some(DiagToken::Pad { start, end, ch }) = pre.get(idx).copied() {
            if idx == 0 {
                // `*<ch>` before the prefix (`BeforePrefix`): trim `*<ch>` from `pre_raw` start.
                pad = Some((ch, PatternPadPos::BeforePrefix));
                let _ = pre.remove(0);
                pre_raw = raw.get(end..b_start).unwrap_or("");
            } else if idx.saturating_add(1) == pre.len() {
                // `*<ch>` between prefix and body (`AfterPrefix`): trim `*<ch>` from `pre_raw` end.
                pad = Some((ch, PatternPadPos::AfterPrefix));
                let _ = pre.pop();
                pre_raw = raw.get(..start).unwrap_or("");
            }
        }
    } else if let Some(idx) = suf.iter().position(|t| matches!(t, DiagToken::Pad { .. })) {
        if let Some(DiagToken::Pad { start, end, ch }) = suf.get(idx).copied() {
            if idx == 0 {
                // `*<ch>` between body and suffix (`BeforeSuffix`): trim `*<ch>` from `suf_raw` start.
                pad = Some((ch, PatternPadPos::BeforeSuffix));
                let _ = suf.remove(0);
                suf_raw = raw.get(end..).unwrap_or("");
            } else if idx.saturating_add(1) == suf.len() {
                // `*<ch>` after the suffix (`AfterSuffix`): trim `*<ch>` from `suf_raw` end.
                pad = Some((ch, PatternPadPos::AfterSuffix));
                let _ = suf.pop();
                suf_raw = raw.get(b_end..start).unwrap_or("");
            }
        }
    }

    let (prefix, _) = build_diag_affix(pre_raw, &pre);
    let (suffix, _) = build_diag_affix(suf_raw, &suf);
    CompiledNumberSubpattern {
        raw: String::from(raw),
        prefix,
        suffix,
        body: String::from(raw.get(b_start..b_end).unwrap_or("")),
        body_target_len,
        pad,
    }
}

/// Fallback diagnostic classifier run ONLY after `Rule::strict_pattern` fails, to emit exact SDE messages.
///
/// Inspects the pattern via `tokenize_diag` and checks error conditions in a
/// deterministic priority order so DFDL schema diagnostics identify the root
/// syntax violation.
///
/// # Error Priority Order
///
/// 1. Leading `;` (empty positive subpattern, with zoned `V` hint when `is_zoned`).
/// 2. Per-subpattern lexical errors on the first two subpatterns:
///    disallowed special (`\u{00A4}`, `_`), dangling `*`, multiple `*`, unclosed `'`,
///    misplaced `*`, `*` combined with `V`/`P`, `E`/`.`/`,` in affixes, or quotes in body.
/// 3. More than two `;`-delimited subpatterns.
/// 4. Grouping `,` combined with scientific `E` across the unquoted pattern.
/// 5. Positive body syntax: empty body, duplicate `.`/`V`/`E`, `@` violations,
///    `V` violations, `P` violations, `E` violations, or generic syntax fallback.
///
/// # Arguments
///
/// - `pat`: Invalid `textNumberPattern` string that failed `Rule::strict_pattern`.
/// - `is_zoned`: Whether the enclosing element uses `textNumberRep="zoned"`.
///
/// # Returns
///
/// A `DFDLError` of kind `DFDLErrorKind::SchemaDefinition` with a targeted message.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
pub(super) fn diagnose_invalid_pattern(pat: &str, is_zoned: bool) -> DFDLError {
    // Empty positive part (`;...`) is always invalid; zoned patterns also flag `'V'` presence.
    if pat.starts_with(';') {
        if is_zoned && pat.contains('V') {
            return DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Invalid textNumberPattern: A positive part is required in the pattern; zoned textNumberPattern must contain only digits 0-9",
            )
            .with_sde_kind(dfdl_core::SdeKind::InvalidZonedProperty);
        }
        return DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: Invalid textNumberPattern: A positive part is required in the pattern",
        )
        .with_sde_kind(if is_zoned {
            dfdl_core::SdeKind::InvalidZonedProperty
        } else {
            dfdl_core::SdeKind::InvalidNumberPattern
        });
    }

    let diag_subs = tokenize_diag(pat);
    // Concatenate unquoted characters across subpatterns to detect cross-subpattern `E`+`,` or `V` errors.
    let mut unquoted_full = String::new();
    for (idx, (raw, toks)) in diag_subs.iter().enumerate() {
        let mut pad_count = 0usize;
        let mut has_dangling_star = false;
        let mut has_unclosed = false;
        let mut has_vp = false;
        let mut unquoted = String::new();

        // Scan tokens in this subpattern for lexical anomalies before structural checks.
        for t in toks {
            match *t {
                DiagToken::Pad { .. } => pad_count = pad_count.saturating_add(1),
                DiagToken::DanglingStar { .. } => {
                    // Count dangling `*` toward `pad_count` so `*0*` triggers "multiple pad specifiers".
                    pad_count = pad_count.saturating_add(1);
                    has_dangling_star = true;
                }
                DiagToken::UnclosedQuote { .. } => has_unclosed = true,
                DiagToken::Special { ch, .. } => {
                    // Reject `\u{00A4}` (currency) or `_` in positive/negative subpatterns.
                    if idx < 2 {
                        return sde_invalid(
                            pat,
                            &alloc::format!("unquoted special character '{}' is not allowed", ch),
                        );
                    }
                }
                DiagToken::Unquoted { ch, .. } => {
                    if ch == 'V' || ch == 'P' {
                        has_vp = true;
                    }
                    unquoted.push(ch);
                }
                _ => {}
            }
        }

        // Validate subpattern-level rules for the positive (idx 0) and negative (idx 1) parts.
        // Excess subpatterns (`idx >= 2`) are reported separately below as multiple `;` separators.
        if idx < 2 {
            if has_dangling_star {
                // Report multiple `*` before dangling `*` when two pad escapes appear in one subpattern.
                if pad_count > 1 {
                    return sde_invalid(pat, "multiple pad specifiers '*' are not allowed");
                }
                return DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Invalid textNumberPattern: Malformed pattern: pad character missing after '*' in \"{}\"",
                        pat
                    ),
                );
            }
            if pad_count > 1 {
                return sde_invalid(pat, "multiple pad specifiers '*' are not allowed");
            }
            if has_unclosed {
                return sde_invalid(pat, "unclosed single quote in subpattern");
            }
            let comp = compile_diag_subpattern(raw, toks);
            // A pad specifier inside the body or without a body is misplaced.
            if pad_count > 0 && (comp.pad.is_none() || comp.body.is_empty()) {
                return sde_invalid(pat, "misplaced pad specifier '*' in subpattern");
            }
            // DFDL §13.6.1 forbids combining `*` padding with `V` or `P` scaling.
            if pad_count > 0 && has_vp {
                return sde_invalid(pat, "pad specifier '*' cannot be combined with 'V' or 'P'");
            }
            // Unquoted `E`, `.`, and `,` are only legal inside the numeric body, never in affixes.
            if comp.prefix.has_disallowed_affix_special || comp.suffix.has_disallowed_affix_special
            {
                return sde_invalid(
                    pat,
                    "unquoted special character ('E', '.', or ',') is not allowed in pattern affix",
                );
            }
            // Quotes inside the digit body (e.g. `0';'0`) are rejected under strict validation.
            if comp.body.contains('\'') {
                return sde_invalid(
                    pat,
                    "quoted literal is not allowed inside digit pattern body",
                );
            }
        }

        if idx > 0 {
            unquoted_full.push(';');
        }
        unquoted_full.push_str(&unquoted);
    }

    // At most two subpatterns (positive ; negative) are allowed.
    if diag_subs.len() > 2 {
        return sde_invalid(pat, "multiple ';' subpattern separators are not allowed");
    }
    // ICU forbids grouping separators alongside scientific exponent notation.
    if unquoted_full.contains('E') && unquoted_full.contains(',') {
        return DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!("Schema Definition Error: Invalid textNumberPattern: Cannot have grouping separator in scientific notation '{}'", pat),
        )
        .with_sde_kind(dfdl_core::SdeKind::InvalidNumberPattern);
    }

    // Inspect the positive subpattern body to pinpoint structural digit/marker errors.
    let pos_sub = diag_subs
        .first()
        .map(|(raw, toks)| compile_diag_subpattern(raw, toks))
        .unwrap_or_default();
    let body = pos_sub.body.as_str();
    // Positive subpattern must contain at least one digit or scaling slot.
    if body.is_empty() {
        return sde_invalid(pat, "missing digit pattern in positive subpattern");
    }
    // At most one `.`, `V`, or `E` marker may appear in the positive body.
    if body.bytes().filter(|&b| b == b'.').count() > 1
        || body.bytes().filter(|&b| b == b'V').count() > 1
        || body.bytes().filter(|&b| b == b'E').count() > 1
    {
        return sde_invalid(pat, "duplicate '.', 'V', or 'E' in pattern");
    }
    // `@` significant-digit patterns cannot mix with `0-9`, `.`, `V`, or `P`.
    if body.contains('@') {
        if body.contains(['.', 'V', 'P']) || body.bytes().any(|b| b.is_ascii_digit()) {
            return sde_invalid(
                pat,
                "significant-digit '@' cannot be combined with '0'-'9', '.', 'V', or 'P'",
            );
        }
        return sde_invalid(pat, "invalid significant-digit '@' pattern");
    }
    // `V` virtual decimal cannot mix with `.`, `E`, `P`, or non-digit slots after `V`.
    if unquoted_full.contains('V') {
        if body.contains(['.', 'E', 'P']) {
            return sde_invalid(pat, "'V' cannot be combined with '.', 'P', or 'E'");
        }
        return sde_invalid(
            pat,
            "In textNumberPattern with 'V', pattern must consist of '#', then digits 0-9 then 'V' then digits 0-9 (the portion after 'V' must contain only digits 0-9)",
        );
    }
    // Fall back to category-specific messages for remaining `P`, `E`, or general syntax errors.
    if body.contains('P') {
        return sde_invalid(pat, "invalid 'P' scaling pattern");
    }
    if body.contains('E') {
        return sde_invalid(pat, "invalid exponent pattern");
    }
    sde_invalid(pat, "invalid pattern syntax")
}

/// Validates a `textNumberPattern` for `textNumberRep="zoned"` against DFDL §13.6.2 using `Rule::zoned_pattern`.
///
/// # Arguments
///
/// - `pat`: Raw `textNumberPattern` string to validate for zoned numeric representation.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if `pat` contains both leading and
/// trailing `+` signs, or contains characters/constructs outside digits `0-9`,
/// optional `#`, a single leading or trailing `+`, `V`, or `P`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
pub fn validate_zoned_pattern(pat: &str) -> DFDLResult<()> {
    // Bound Pest input length and call budget before parsing (`AUD-F09`).
    const MAX_PEST_INPUT_BYTES: usize = 65_536;
    if pat.len() > MAX_PEST_INPUT_BYTES {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit: zoned textNumberPattern exceeds 65536 bytes",
        ));
    }
    dfdl_core::util::init_pest_call_limit();
    // Fast path: pattern satisfies the strict `zoned_pattern` PEG rule.
    if NumberPatternPestParser::parse(Rule::zoned_pattern, pat).is_ok() {
        return Ok(());
    }
    // Emit a specific message when `+` appears on both ends (e.g. `+000+`).
    if pat.starts_with('+') && pat.ends_with('+') && pat.len() > 1 {
        return Err(sde_invalid(
            pat,
            "zoned textNumberPattern may either begin or end with '+', not both",
        ));
    }
    Err(sde_invalid(
        pat,
        "zoned textNumberPattern must contain only digits 0-9 (plus optional '+', 'V', or 'P')",
    ))
}

/// Finalized structural summary passed from strict or fallback body compilation into `CompiledNumberPattern`.
pub(super) struct BodyMetrics {
    /// Integer `(primary, secondary)` grouping sizes, if valid.
    pub(super) grouping_sizes: Option<(usize, usize)>,
    /// Classified positive body variant.
    pub(super) body_kind: NumberBodyKind,
    /// Whether integer parsing permits an all-zero fractional part.
    pub(super) allows_zero_fraction: bool,
    /// Whether the positive body uses `V` or `P`.
    pub(super) has_vp: bool,
    /// Whether the positive body uses `E` scientific notation.
    pub(super) has_exp: bool,
    /// Whether the scientific exponent specifies `+` (`E+`).
    pub(super) exp_requires_plus: bool,
}
