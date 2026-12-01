//! ICU DecimalFormat pattern affixes, normalization, scaling, and grouping helpers.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::schema::ir::TextTrimKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PatternPadPos {
    BeforePrefix,
    AfterPrefix,
    BeforeSuffix,
    AfterSuffix,
}

/// Helper to find the index of the first unescaped '*' pad escape character.
fn find_unescaped_star(s: &str) -> Option<usize> {
    let mut in_quote = false;
    let mut chars = s.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        if ch == '\'' {
            if chars.peek().map(|&(_, c)| c) == Some('\'') {
                chars.next();
            } else {
                in_quote = !in_quote;
            }
        } else if !in_quote && ch == '*' {
            return Some(idx);
        }
    }
    None
}

/// Unquotes an ICU pattern affix (prefix or suffix) per ICU DecimalFormat rules.
///
/// In ICU pattern syntax, single quotes (`'`) enclose literal characters.
/// Two consecutive single quotes (`''`) represent a single literal quote.
/// Any character inside `'...'` is treated as literal and unescaped.
pub(crate) fn unquote_icu_affix(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    let mut in_quote = false;
    while let Some(ch) = chars.next() {
        if ch == '\'' {
            if chars.peek() == Some(&'\'') {
                chars.next();
                out.push('\'');
            } else {
                in_quote = !in_quote;
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Result of [`extract_pattern_affixes`]: `(prefix, suffix, (primary, secondary) grouping, pad)`.
pub(crate) type PatternAffixes<'a> =
    (&'a str, &'a str, Option<(usize, usize)>, Option<(char, PatternPadPos)>);

/// Extracts prefix, suffix, integer grouping size, and optional padding specification
/// from an ICU decimal subpattern according to DFDL §13.6 and ICU DecimalFormat syntax.
///
/// Literals inside quotes (`'...'`) and pad escapes (`*<pad_char>`) are properly skipped
/// when identifying number pattern digits (`#`, `0`, `@`).
pub(crate) fn extract_pattern_affixes(
    subpattern: &str,
) -> PatternAffixes<'_> {
    let mut first_digit_idx = None;
    let mut last_digit_idx = None;

    let mut in_quote = false;
    let mut chars = subpattern.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        if ch == '\'' {
            if chars.peek().map(|&(_, c)| c) == Some('\'') {
                chars.next();
            } else {
                in_quote = !in_quote;
            }
        } else if !in_quote {
            if ch == '*' {
                // Pad escape: skip the following pad character
                chars.next();
            } else if ch == '#' || ch == '0' || ch == '@' || ch == 'P' || ch == 'p' || ch == 'V' || ch == 'v' {
                if first_digit_idx.is_none() {
                    first_digit_idx = Some(idx);
                }
                last_digit_idx = Some(idx);
            }
        }
    }

    if let (Some(mut start), Some(mut end)) = (first_digit_idx, last_digit_idx) {
        if start > 0 && subpattern.get(..start).is_some_and(|s| s.ends_with('.') && !s.ends_with("'.'")) {
            start = start.saturating_sub(1);
        }
        if subpattern.get(end.saturating_add(1)..).is_some_and(|s| s.starts_with('.')) {
            end = end.saturating_add(1);
        }
        let mut prefix = subpattern.get(..start).unwrap_or("");
        let mut suffix = subpattern.get(end.saturating_add(1)..).unwrap_or("");
        let body = subpattern.get(start..=end).unwrap_or("");
        let grouping_size = match extract_dual_grouping_sizes(body) {
            (Some(p), Some(s)) => Some((p, s)),
            _ => None,
        };

        let mut pad = None;
        if let Some(star_pos) = find_unescaped_star(prefix) {
            if let Some(ch) = prefix.get(star_pos.saturating_add(1)..).and_then(|s| s.chars().next()) {
                let spec_len = 1usize.saturating_add(ch.len_utf8());
                if star_pos == 0 {
                    pad = Some((ch, PatternPadPos::BeforePrefix));
                    prefix = prefix.get(spec_len..).unwrap_or("");
                } else if star_pos.saturating_add(spec_len) == prefix.len() {
                    pad = Some((ch, PatternPadPos::AfterPrefix));
                    prefix = prefix.get(..star_pos).unwrap_or("");
                }
            }
        }
        if pad.is_none() {
            if let Some(star_pos) = find_unescaped_star(suffix) {
                if let Some(ch) = suffix.get(star_pos.saturating_add(1)..).and_then(|s| s.chars().next()) {
                    let spec_len = 1usize.saturating_add(ch.len_utf8());
                    if star_pos == 0 {
                        pad = Some((ch, PatternPadPos::BeforeSuffix));
                        suffix = suffix.get(spec_len..).unwrap_or("");
                    } else if star_pos.saturating_add(spec_len) == suffix.len() {
                        pad = Some((ch, PatternPadPos::AfterSuffix));
                        suffix = suffix.get(..star_pos).unwrap_or("");
                    }
                }
            }
        }

        (prefix, suffix, grouping_size, pad)
    } else {
        (subpattern, "", None, None)
    }
}

/// Returns the digit/scaling body slice of an ICU decimal subpattern (excluding affixes and `*<pad>`).
pub(crate) fn extract_pattern_body(subpattern: &str) -> &str {
    let mut first_digit_idx = None;
    let mut last_digit_idx = None;
    let mut in_quote = false;
    let mut chars = subpattern.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        if ch == '\'' {
            if chars.peek().map(|&(_, c)| c) == Some('\'') {
                chars.next();
            } else {
                in_quote = !in_quote;
            }
        } else if !in_quote {
            if ch == '*' {
                chars.next();
            } else if matches!(ch, '#' | '0' | '@' | 'P' | 'p' | 'V' | 'v') {
                if first_digit_idx.is_none() {
                    first_digit_idx = Some(idx);
                }
                last_digit_idx = Some(idx);
            }
        }
    }
    if let (Some(mut start), Some(mut end)) = (first_digit_idx, last_digit_idx) {
        if start > 0 && subpattern.get(..start).is_some_and(|s| s.ends_with('.') && !s.ends_with("'.'")) {
            start = start.saturating_sub(1);
        }
        if subpattern.get(end.saturating_add(1)..).is_some_and(|s| s.starts_with('.')) {
            end = end.saturating_add(1);
        }
        subpattern.get(start..=end).unwrap_or("")
    } else {
        ""
    }
}

/// Strips pattern affixes and padding characters from a number string.
///
/// Order of stripping depends on [`PatternPadPos`]:
/// - BeforePrefix: pad characters stripped from head, then prefix stripped from head, then suffix from tail.
/// - AfterPrefix: prefix stripped from head, then pad characters from head, then suffix from tail.
/// - BeforeSuffix: suffix stripped from tail, then pad characters stripped from tail, then prefix from head.
/// - AfterSuffix: pad characters stripped from tail, then suffix from tail, then prefix from head.
pub(crate) fn strip_pattern_affixes_and_pad<'a>(
    input: &'a str,
    prefix: &str,
    suffix: &str,
    pad: Option<(char, PatternPadPos)>,
) -> Option<&'a str> {
    let pre_clean = unquote_icu_affix(prefix);
    let suf_clean = unquote_icu_affix(suffix);
    let mut s = input;

    match pad {
        Some((ch, PatternPadPos::BeforePrefix)) => {
            s = s.trim_start_matches(ch);
            if !pre_clean.is_empty() {
                s = s.strip_prefix(pre_clean.as_str())?;
            }
            if !suf_clean.is_empty() {
                s = s.strip_suffix(suf_clean.as_str())?;
            }
        }
        Some((ch, PatternPadPos::AfterPrefix)) => {
            if !pre_clean.is_empty() {
                s = s.strip_prefix(pre_clean.as_str())?;
            }
            s = s.trim_start_matches(ch);
            if !suf_clean.is_empty() {
                s = s.strip_suffix(suf_clean.as_str())?;
            }
        }
        Some((ch, PatternPadPos::BeforeSuffix)) => {
            if !suf_clean.is_empty() {
                s = s.strip_suffix(suf_clean.as_str())?;
            }
            s = s.trim_end_matches(ch);
            if !pre_clean.is_empty() {
                s = s.strip_prefix(pre_clean.as_str())?;
            }
        }
        Some((ch, PatternPadPos::AfterSuffix)) => {
            s = s.trim_end_matches(ch);
            if !suf_clean.is_empty() {
                s = s.strip_suffix(suf_clean.as_str())?;
            }
            if !pre_clean.is_empty() {
                s = s.strip_prefix(pre_clean.as_str())?;
            }
        }
        None => {
            if !pre_clean.is_empty() {
                s = s.strip_prefix(pre_clean.as_str())?;
            }
            if !suf_clean.is_empty() {
                s = s.strip_suffix(suf_clean.as_str())?;
            }
        }
    }
    Some(s)
}

pub(crate) fn normalize_text_number(
    s: &str,
    pattern: Option<&str>,
    decimal_sep: &str,
    grouping_sep: &str,
    pad_char: Option<&str>,
    trim_kind: TextTrimKind,
) -> Option<(bool, String)> {
    use alloc::string::ToString;
    let mut clean = s.trim();
    if clean.is_empty() {
        return None;
    }

    if trim_kind != TextTrimKind::None || pad_char.is_some() {
        if let Some(pad) = pad_char {
            if !pad.is_empty() {
                clean = match trim_kind {
                    TextTrimKind::Head => {
                        clean.trim_start_matches(|c: char| pad.contains(c)).trim()
                    }
                    TextTrimKind::Tail => {
                        clean.trim_end_matches(|c: char| pad.contains(c)).trim()
                    }
                    _ => clean.trim_matches(|c: char| pad.contains(c)).trim(),
                };
            }
        }
    }

    if clean.is_empty() {
        return None;
    }

    let (is_neg, body_str) = if let Some(pat) = pattern {
        let parts: Vec<&str> = pat.split(';').collect();
        let first_part = parts.first()?;
        let (pos_pre, pos_suf, _, pos_pad) = extract_pattern_affixes(first_part);

        if let Some(second_part) = parts.get(1).filter(|p| !p.is_empty()) {
            let (neg_pre, neg_suf, _, neg_pad) = extract_pattern_affixes(second_part);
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
                (true, inner)
            } else if clean.starts_with('-')
                && (neg_pre_clean.contains('(') || neg_suf_clean.contains(')'))
            {
                return None;
            } else if let Some(inner) = strip_pattern_affixes_and_pad(clean, pos_pre, pos_suf, pos_pad) {
                (false, inner)
            } else if let Some(stripped) = clean.strip_prefix('-') {
                (true, stripped)
            } else {
                (false, clean)
            }
        } else {
            let (is_negative, rest) = if let Some(stripped) = clean.strip_prefix('-') {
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
            let inner = strip_pattern_affixes_and_pad(rest, pos_pre, pos_suf, pos_pad).unwrap_or(rest);
            (is_negative, inner)
        }
    } else {
        let (is_negative, rest) = if let Some(stripped) = clean.strip_prefix('-') {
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
        (is_negative, rest)
    };

    let mut body = body_str.trim();
    if let Some(pad) = pad_char {
        if !pad.is_empty() {
            body = body.trim_matches(|c: char| pad.contains(c)).trim();
        }
    }
    if body.is_empty() {
        return None;
    }

    if let Some(pat) = pattern {
        let has_vp = pat.contains(['V', 'v', 'P', 'p']);
        if has_vp {
            // DFDL §13.7.1: It is a parse error if the data contains an explicit decimal point
            // character when 'V' or 'P' is specified in textNumberPattern.
            if body.contains('.') || (!decimal_sep.is_empty() && body.contains(decimal_sep)) {
                return None;
            }
        }
    }

    let sanitized_grp = if !grouping_sep.is_empty() && body.contains(grouping_sep) {
        body.replace(grouping_sep, "")
    } else {
        body.to_string()
    };

    // Strip internal whitespace only when pad_char itself is whitespace in lax trim_kind="none" mode.
    let sanitized_spaces = if let Some(pad) = pad_char {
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
    };

    if !decimal_sep.is_empty() && decimal_sep != "." && grouping_sep != "." && sanitized_spaces.contains('.') {
        return None;
    }
    let normalized_dec = if !decimal_sep.is_empty() && decimal_sep != "." && sanitized_spaces.contains(decimal_sep) {
        sanitized_spaces.replace(decimal_sep, ".")
    } else {
        sanitized_spaces
    };

    let scaled_dec = if let Some(pat) = pattern {
        if pat.contains(['V', 'v', 'P', 'p']) && !normalized_dec.contains('.') {
            apply_virtual_decimal_and_scaling(&normalized_dec, pat)
        } else {
            normalized_dec
        }
    } else {
        normalized_dec
    };

    Some((is_neg, scaled_dec))
}

/// Applies DFDL §13.7.1 virtual decimal point ('V' / 'v') and scaling factor ('P' / 'p')
/// to an unsigned digits string.
///
/// - 'V' or 'v': Virtual decimal point. The number of digit positions following 'V' defines
///   the scale factor (number of fraction digits).
/// - 'P' or 'p' at the start (left): Implied leading zeros between decimal point and digits ("0." + "0"*p + digits).
/// - 'P' or 'p' at the end (right): Implied trailing zeros between digits and decimal point (digits + "0"*p).
pub(crate) fn apply_virtual_decimal_and_scaling(digits: &str, pattern: &str) -> String {
    let first_part = pattern.split(';').next().unwrap_or(pattern);
    let (pos_pre, pos_suf, _, _) = extract_pattern_affixes(first_part);
    let body = first_part
        .strip_prefix(pos_pre)
        .unwrap_or(first_part)
        .strip_suffix(pos_suf)
        .unwrap_or(first_part);

    if let Some(v_idx) = body.find(['V', 'v']) {
        let after_v = body.get(v_idx.saturating_add(1)..).unwrap_or("");
        let v_scale = after_v.chars().take_while(|c| *c == '0' || *c == '#').count();
        if v_scale > 0 {
            if digits.len() <= v_scale {
                let mut s = alloc::string::String::from("0.");
                for _ in 0..(v_scale.saturating_sub(digits.len())) {
                    s.push('0');
                }
                s.push_str(digits);
                s
            } else {
                let split_pos = digits.len().saturating_sub(v_scale);
                let mut s = alloc::string::String::with_capacity(digits.len().saturating_add(1));
                s.push_str(digits.get(..split_pos).unwrap_or(""));
                s.push('.');
                s.push_str(digits.get(split_pos..).unwrap_or(""));
                s
            }
        } else {
            alloc::string::ToString::to_string(digits)
        }
    } else {
        let p_left = body.chars().take_while(|c| *c == 'P' || *c == 'p').count();
        let p_right = body.chars().rev().take_while(|c| *c == 'P' || *c == 'p').count();
        if p_left > 0 {
            let mut s = alloc::string::String::from("0.");
            for _ in 0..p_left {
                s.push('0');
            }
            s.push_str(digits);
            s
        } else if p_right > 0 {
            let mut s = alloc::string::String::with_capacity(digits.len().saturating_add(p_right));
            s.push_str(digits);
            for _ in 0..p_right {
                s.push('0');
            }
            s
        } else {
            alloc::string::ToString::to_string(digits)
        }
    }
}

/// Extracts (primary, secondary) grouping sizes from a pattern body.
/// Per DFDL §13.7.1, the secondary is the interval between the two rightmost commas.
/// If there is only one comma, secondary == primary.
pub(crate) fn extract_dual_grouping_sizes(body: &str) -> (Option<usize>, Option<usize>) {
    let int_body = if let Some(dot) = body.find('.') { &body[..dot] } else { body };
    let last_comma = match int_body.rfind(',') {
        Some(p) => p,
        None => return (None, None),
    };
    let primary = int_body.len().saturating_sub(last_comma).saturating_sub(1);
    if primary == 0 {
        return (None, None);
    }
    // Look for second-to-last comma in int_body[..last_comma]
    let secondary = if let Some(prev_comma) = int_body[..last_comma].rfind(',') {
        let sec = last_comma.saturating_sub(prev_comma).saturating_sub(1);
        if sec == 0 { Some(primary) } else { Some(sec) }
    } else {
        // Only one comma: secondary == primary
        Some(primary)
    };
    (Some(primary), secondary)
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

/// True when a pattern's literal prefix or suffix contains whitespace, in which case outer
/// whitespace in the data is part of the pattern (e.g. `"    0000    "`) rather than stray padding.
pub(crate) fn affix_has_whitespace(prefix: &str, suffix: &str) -> bool {
    unquote_icu_affix(prefix)
        .chars()
        .chain(unquote_icu_affix(suffix).chars())
        .any(char::is_whitespace)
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
