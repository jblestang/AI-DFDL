//! Runtime unparse text-escaping engine for [`CompiledEscapeScheme`].
//!
//! Extracted from `dfdl-sir::common::escape` so `dfdl-sir` holds only the immutable
//! compiled IR descriptors while `dfdl-kernel` owns runtime escaping execution.

extern crate alloc;
use alloc::string::String;

use dfdl_sir::common::{
    CompiledEscapeScheme, EscapeCharacterPolicy, EscapeKind, EscapeTextOverrides,
    GenerateEscapeBlock,
};
use dfdl_types::error::{DFDLError, DFDLResult};

use super::delimiters::{strip_prefix_ignore_case, try_match_delim_prefix_str_with_encoding};

/// Computes the UTF-8 byte length of `delim` if it matches at the start of `text`.
///
/// Supports DFDL string-literal delimiter syntax including character/class entities (`%NL;`,
/// `%WSP+;`, `%#rXX;`, etc.), whitespace-separated delimiter alternatives, encoding-aware raw
/// byte patterns, and `ignore_case` folding. Zero-length matches (such as `%ES;` or `%WSP*;`
/// matching empty input) are filtered out because zero-width delimiters do not require escaping.
///
/// # Arguments
///
/// - `delim`: DFDL delimiter specification (literal or entity/alternative pattern).
/// - `ignore_case`: Whether Unicode case-insensitive matching (`dfdl:ignoreCase`) applies.
/// - `text`: Remaining logical text slice being inspected at the current unparse cursor.
/// - `encoding`: Optional active text encoding used to resolve `%#rXX;` raw-byte entities.
///
/// # Returns
///
/// `Some(byte_len)` with `byte_len > 0` when `delim` matches a non-empty prefix of `text`,
/// or `None` when `delim` is empty or does not match at the start of `text`.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184)
#[inline]
fn match_unparse_delim_at(
    delim: &str,
    ignore_case: bool,
    text: &str,
    encoding: Option<&dfdl_core::encoding::EncodingKind>,
) -> DFDLResult<Option<usize>> {
    // Empty delimiter specifications cannot match any non-empty prefix.
    if delim.is_empty() {
        return Ok(None);
    }
    // Delegate patterns containing DFDL `%` entities or whitespace-separated alternatives to the
    // fallible token-based delimiter matcher, rejecting zero-byte matches (`%ES;`, `%WSP*;`) (`SF-09`).
    if delim.contains('%') || delim.bytes().any(|b| b.is_ascii_whitespace()) {
        return try_match_delim_prefix_str_with_encoding(delim, text, ignore_case, encoding)
            .map(|opt| opt.filter(|&n| n > 0));
    }
    // Fast path for single literal delimiters without entities or alternatives.
    if ignore_case {
        Ok(strip_prefix_ignore_case(text, delim)
            .map(|tail| text.len().saturating_sub(tail.len()))
            .filter(|&n| n > 0))
    } else if text.starts_with(delim) {
        Ok(Some(delim.len()))
    } else {
        Ok(None)
    }
}

/// Checks whether `delim` matches at any character boundary anywhere within `text`.
///
/// Used by `EscapeKind::EscapeBlock` under `GenerateEscapeBlock::WhenNeeded` to determine
/// whether logical data contains an in-scope delimiter and therefore must be wrapped in an
/// escape block.
///
/// # Arguments
///
/// - `text`: Full logical value string to scan.
/// - `delim`: DFDL delimiter specification (may contain entities or whitespace-separated alternatives).
/// - `ignore_case`: Whether Unicode case-insensitive matching applies.
/// - `encoding`: Optional active text encoding for resolving `%#rXX;` raw-byte entities.
///
/// # Returns
///
/// `true` if `delim` produces a non-empty match starting at any UTF-8 character boundary of
/// `text`, or `false` if `delim` is empty or never matches.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184)
#[inline]
fn text_contains_unparse_delim(
    text: &str,
    delim: &str,
    ignore_case: bool,
    encoding: Option<&dfdl_core::encoding::EncodingKind>,
) -> DFDLResult<bool> {
    // Empty delimiter specifications never trigger escape-block generation.
    if delim.is_empty() {
        return Ok(false);
    }
    // Fast path: plain case-sensitive literal without entities or alternatives.
    if !delim.contains('%') && !delim.bytes().any(|b| b.is_ascii_whitespace()) && !ignore_case {
        return Ok(text.contains(delim));
    }
    // General path: probe every UTF-8 character boundary with entity/case-aware matching.
    for (idx, _) in text.char_indices() {
        if match_unparse_delim_at(delim, ignore_case, text.get(idx..).unwrap_or(""), encoding)?
            .is_some()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Runtime extension trait attaching `escape_text` and `escape_text_with_encoding`
/// onto [`CompiledEscapeScheme`].
pub trait CompiledEscapeSchemeExt {
    /// Applies this compiled escape scheme to `text` without encoding-specific raw-byte lookup.
    fn escape_text(
        &self,
        text: &str,
        eval_ec: Option<&str>,
        eval_eec: Option<&str>,
        eval_bs: Option<&str>,
        eval_be: Option<&str>,
        active_delims: &[(&str, bool)],
    ) -> DFDLResult<String>;

    /// Applies this compiled escape scheme to `text` with optional encoding-aware raw-byte matching.
    fn escape_text_with_encoding(
        &self,
        text: &str,
        overrides: &EscapeTextOverrides<'_>,
        active_delims: &[(&str, bool)],
        encoding: Option<&dfdl_core::encoding::EncodingKind>,
    ) -> DFDLResult<String>;
}

impl CompiledEscapeSchemeExt for CompiledEscapeScheme {
    /// Applies this compiled escape scheme to `text` without encoding-specific raw-byte lookup.
    ///
    /// Convenience wrapper around `CompiledEscapeScheme::escape_text_with_encoding` passing
    /// `encoding = None`. Any evaluated dynamic expression overrides (`eval_ec`, `eval_eec`,
    /// `eval_bs`, `eval_be`) take precedence over the corresponding compiled static fields.
    ///
    /// # Arguments
    ///
    /// - `text`: Logical string value to escape prior to framing and serialization.
    /// - `eval_ec`: Runtime-evaluated `escapeCharacter`, or `None` to use `self.escape_character`.
    /// - `eval_eec`: Runtime-evaluated `escapeEscapeCharacter`, or `None` to use `self.escape_escape_character`.
    /// - `eval_bs`: Runtime-evaluated `escapeBlockStart`, or `None` to use `self.escape_block_start`.
    /// - `eval_be`: Runtime-evaluated `escapeBlockEnd`, or `None` to use `self.escape_block_end`.
    /// - `delimiters`: Slice of active in-scope `(pattern, ignore_case)` delimiter pairs.
    ///
    /// # Returns
    ///
    /// The escaped representation of `text` ready to be written into the physical stream.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Unparse` if an `escapeCharacter` or `escapeBlockEnd` must be
    /// escaped and no `escapeEscapeCharacter` is defined.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
    fn escape_text(
        &self,
        text: &str,
        eval_ec: Option<&str>,
        eval_eec: Option<&str>,
        eval_bs: Option<&str>,
        eval_be: Option<&str>,
        delimiters: &[(&str, bool)],
    ) -> DFDLResult<String> {
        self.escape_text_with_encoding(
            text,
            &EscapeTextOverrides {
                eval_ec,
                eval_eec,
                eval_bs,
                eval_be,
            },
            delimiters,
            None,
        )
    }

    /// Applies this compiled escape scheme to `text` using active delimiters and `encoding`.
    ///
    /// Handles both `EscapeKind::EscapeCharacter` (with `EscapeCharacterPolicy::All` and
    /// `EscapeCharacterPolicy::Delimiters`, plus `escapeEscapeCharacter` run disambiguation) and
    /// `EscapeKind::EscapeBlock` (with `GenerateEscapeBlock::Always` / `WhenNeeded` and parity
    /// disambiguation for runs of `escapeEscapeCharacter` preceding `escapeBlockEnd` or end of
    /// block).
    ///
    /// # Arguments
    ///
    /// - `text`: Logical string value to escape.
    /// - `eval_ec`: Runtime-evaluated `escapeCharacter` override, if any.
    /// - `eval_eec`: Runtime-evaluated `escapeEscapeCharacter` override, if any.
    /// - `eval_bs`: Runtime-evaluated `escapeBlockStart` override, if any.
    /// - `eval_be`: Runtime-evaluated `escapeBlockEnd` override, if any.
    /// - `delimiters`: Active in-scope `(delimiter_pattern, ignore_case)` pairs.
    /// - `encoding`: Optional active character encoding for matching `%#rXX;` raw-byte entities.
    ///
    /// # Returns
    ///
    /// Escaped string value; returns `text` unchanged when required escape delimiters/characters
    /// are unset/empty or when `GenerateEscapeBlock::WhenNeeded` determines no escaping is needed.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Unparse` when:
    /// - In `EscapeCharacter` mode, a literal `escapeCharacter` must be escaped but
    ///   `escapeEscapeCharacter` is undefined or empty.
    /// - In `EscapeBlock` mode, the block body contains `escapeBlockEnd` while
    ///   `escapeEscapeCharacter` is undefined or empty.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160)
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184)
    fn escape_text_with_encoding(
        &self,
        text: &str,
        overrides: &EscapeTextOverrides<'_>,
        delimiters: &[(&str, bool)],
        encoding: Option<&dfdl_core::encoding::EncodingKind>,
    ) -> DFDLResult<String> {
        match self.escape_kind {
            EscapeKind::EscapeCharacter => {
                escape_character_mode(self, text, overrides, delimiters, encoding)
            }
            EscapeKind::EscapeBlock => {
                escape_block_mode(self, text, overrides, delimiters, encoding)
            }
        }
    }
}

/// Escapes `text` under `EscapeKind::EscapeCharacter` (`all` or `delimiters` policy).
fn escape_character_mode(
    scheme: &CompiledEscapeScheme,
    text: &str,
    overrides: &EscapeTextOverrides<'_>,
    delimiters: &[(&str, bool)],
    encoding: Option<&dfdl_core::encoding::EncodingKind>,
) -> DFDLResult<String> {
    use alloc::string::ToString;
    // Resolve effective `escapeCharacter`; an absent or empty value performs no escaping.
    let escape_char = match overrides.eval_ec.or(scheme.escape_character.as_deref()) {
        Some(s) if !s.is_empty() => s,
        _ => return Ok(text.to_string()),
    };
    // Resolve optional `escapeEscapeCharacter`, treating empty string as absent.
    let escape_escape = overrides
        .eval_eec
        .or(scheme.escape_escape_character.as_deref())
        .filter(|s| !s.is_empty());
    let extra_escaped = &scheme.extra_escaped_characters;

    // Pre-allocate 2x capacity as an upper-bound heuristic when characters are escaped.
    let mut result = String::with_capacity(text.len().saturating_mul(2));
    let mut rest = text;

    while !rest.is_empty() {
        // Case 1: Current position starts with `escape_char`.
        if rest.starts_with(escape_char) {
            let should_escape_ec = match scheme.escape_character_policy {
                // Under `all`, every literal `escapeCharacter` must be escaped.
                EscapeCharacterPolicy::All => true,
                // Under `delimiters`, only escape a run of `ec` if it immediately
                // precedes an active delimiter or an `extraEscapedCharacters` char.
                EscapeCharacterPolicy::Delimiters => {
                    let mut probe = rest;
                    while let Some(after_ec) = probe.strip_prefix(escape_char) {
                        probe = after_ec;
                    }
                    starts_with_delim_or_extra(probe, delimiters, extra_escaped, encoding)?
                }
            };
            if should_escape_ec {
                // Escaping `ec` requires `escapeEscapeCharacter` to be defined.
                let Some(esc_prefix) = escape_escape else {
                    return Err(DFDLError::unparse_static(
                        dfdl_types::UnparseKind::EscapeSchemeError,
                        "Unparse Error: Cannot escape dfdl:escapeCharacter when dfdl:escapeEscapeCharacter is not defined",
                    ));
                };
                result.push_str(esc_prefix);
            }
            result.push_str(escape_char);
            let advance = escape_char.len();
            rest = rest.get(advance..).unwrap_or("");
            continue;
        }

        // DFDL §13.2.1 (P0-3): When escapeEscapeCharacter != escapeCharacter, a run of
        // literal `eec` immediately followed by an emitted `ec` would otherwise parse as `eec + ec`.
        if let Some(esc_esc) = escape_escape {
            if esc_esc != escape_char && rest.starts_with(esc_esc) {
                let mut probe = rest;
                let mut eec_count = 0usize;
                while let Some(after_eec) = probe.strip_prefix(esc_esc) {
                    eec_count = eec_count.saturating_add(1);
                    probe = after_eec;
                }
                let next_emits_ec =
                    starts_with_delim_or_extra(probe, delimiters, extra_escaped, encoding)?
                        || (scheme.escape_character_policy == EscapeCharacterPolicy::Delimiters
                            && probe.starts_with(escape_char)
                            && {
                                let mut p2 = probe;
                                while let Some(after_ec) = p2.strip_prefix(escape_char) {
                                    p2 = after_ec;
                                }
                                !starts_with_delim_or_extra(
                                    p2,
                                    delimiters,
                                    extra_escaped,
                                    encoding,
                                )?
                            });
                if next_emits_ec {
                    for _ in 0..eec_count {
                        result.push_str(escape_char);
                        result.push_str(esc_esc);
                    }
                    rest = probe;
                    continue;
                }
            }
        }

        // Decode the next Unicode scalar value for single-character checks.
        let Some(first_ch) = rest.chars().next() else {
            break;
        };
        // Case 2: Character is listed in `extraEscapedCharacters` -> prefix with `ec`.
        if extra_escaped.contains(&first_ch) {
            result.push_str(escape_char);
            result.push(first_ch);
            rest = rest.get(first_ch.len_utf8()..).unwrap_or("");
            continue;
        }

        // Case 3: Longest active delimiter match at the current position.
        let mut best_len = 0usize;
        for &(d, ic) in delimiters {
            if let Some(m_len) = match_unparse_delim_at(d, ic, rest, encoding)? {
                if m_len > best_len {
                    best_len = m_len;
                }
            }
        }
        if best_len > 0 {
            if scheme.escape_character_policy == EscapeCharacterPolicy::Delimiters {
                let matched_delim = rest.get(..best_len).unwrap_or("");
                result.push_str(escape_char);
                result.push(first_ch);
                let mut t_rest = matched_delim.get(first_ch.len_utf8()..).unwrap_or("");
                while let Some(tc) = t_rest.chars().next() {
                    if t_rest.starts_with(escape_char) {
                        let Some(esc_prefix) = escape_escape else {
                            return Err(DFDLError::unparse_static(
                                dfdl_types::UnparseKind::DelimiterConflict,
                                "Unparse Error: Cannot escape dfdl:escapeCharacter when dfdl:escapeEscapeCharacter is not defined",
                            ));
                        };
                        result.push_str(esc_prefix);
                        result.push_str(escape_char);
                        t_rest = t_rest.get(escape_char.len()..).unwrap_or("");
                        continue;
                    }
                    if extra_escaped.contains(&tc) {
                        result.push_str(escape_char);
                    }
                    result.push(tc);
                    t_rest = t_rest.get(tc.len_utf8()..).unwrap_or("");
                }
                rest = rest.get(best_len..).unwrap_or("");
                continue;
            }
            result.push_str(escape_char);
            result.push(first_ch);
            rest = rest.get(first_ch.len_utf8()..).unwrap_or("");
            continue;
        }

        // Case 4: Plain character requiring no escaping.
        result.push(first_ch);
        rest = rest.get(first_ch.len_utf8()..).unwrap_or("");
    }
    Ok(result)
}

/// Escapes `text` under `EscapeKind::EscapeBlock` (`always` or `whenNeeded`).
fn escape_block_mode(
    scheme: &CompiledEscapeScheme,
    text: &str,
    overrides: &EscapeTextOverrides<'_>,
    delimiters: &[(&str, bool)],
    encoding: Option<&dfdl_core::encoding::EncodingKind>,
) -> DFDLResult<String> {
    use alloc::string::ToString;
    // Both `escapeBlockStart` and `escapeBlockEnd` must be non-empty to wrap data.
    let block_start = match overrides.eval_bs.or(scheme.escape_block_start.as_deref()) {
        Some(s) if !s.is_empty() => s,
        _ => return Ok(text.to_string()),
    };
    let block_end = match overrides.eval_be.or(scheme.escape_block_end.as_deref()) {
        Some(s) if !s.is_empty() => s,
        _ => return Ok(text.to_string()),
    };
    let escape_escape = overrides
        .eval_eec
        .or(scheme.escape_escape_character.as_deref())
        .filter(|s| !s.is_empty());
    let extra_escaped = &scheme.extra_escaped_characters;

    let needs_block = match scheme.generate_escape_block {
        GenerateEscapeBlock::Always => true,
        GenerateEscapeBlock::WhenNeeded => {
            let mut contains_delim = false;
            for &(d, ic) in delimiters {
                if text_contains_unparse_delim(text, d, ic, encoding)? {
                    contains_delim = true;
                    break;
                }
            }
            let starts_with_start = text.starts_with(block_start);
            let contains_end = escape_escape.is_some() && text.contains(block_end);
            let contains_extra = text.chars().any(|c| extra_escaped.contains(&c));
            contains_delim || starts_with_start || contains_end || contains_extra
        }
    };
    if !needs_block {
        return Ok(text.to_string());
    }

    let mut result = String::with_capacity(
        text.len()
            .saturating_add(block_start.len())
            .saturating_add(block_end.len())
            .saturating_add(8),
    );
    result.push_str(block_start);

    let mut rest = text;
    while !rest.is_empty() {
        if rest.starts_with(block_end) {
            let Some(esc_prefix) = escape_escape else {
                return Err(DFDLError::unparse_static(
                    dfdl_types::UnparseKind::EscapeSchemeError,
                    "Unparse Error: Cannot escape dfdl:escapeBlockEnd when dfdl:escapeEscapeCharacter is not defined",
                ));
            };
            result.push_str(esc_prefix);
            result.push_str(block_end);
            rest = rest.get(block_end.len()..).unwrap_or("");
            continue;
        }
        if let Some(esc_prefix) = escape_escape {
            if !block_end.starts_with(esc_prefix) && rest.starts_with(esc_prefix) {
                let mut eec_count: usize = 0;
                let mut after_run = rest;
                while let Some(next) = after_run.strip_prefix(esc_prefix) {
                    eec_count = eec_count.saturating_add(1);
                    after_run = next;
                }
                if after_run.is_empty() {
                    for _ in 0..eec_count.saturating_mul(2) {
                        result.push_str(esc_prefix);
                    }
                    break;
                }
                if let Some(after_be) = after_run.strip_prefix(block_end) {
                    for _ in 0..eec_count.saturating_mul(2).saturating_add(1) {
                        result.push_str(esc_prefix);
                    }
                    result.push_str(block_end);
                    rest = after_be;
                    continue;
                }
                for _ in 0..eec_count {
                    result.push_str(esc_prefix);
                }
                rest = after_run;
                continue;
            }
            if block_end != esc_prefix && rest.starts_with(esc_prefix) {
                let mut eec_count: usize = 0;
                let mut after_run = rest;
                while let Some(next) = after_run.strip_prefix(esc_prefix) {
                    eec_count = eec_count.saturating_add(1);
                    after_run = next;
                }
                if after_run.is_empty() {
                    for _ in 0..eec_count.saturating_mul(2) {
                        result.push_str(esc_prefix);
                    }
                    break;
                }
            }
            if rest == esc_prefix {
                result.push_str(esc_prefix);
                result.push_str(esc_prefix);
                break;
            }
        }
        let Some(first_ch) = rest.chars().next() else {
            break;
        };
        result.push(first_ch);
        rest = rest.get(first_ch.len_utf8()..).unwrap_or("");
    }
    result.push_str(block_end);
    Ok(result)
}

/// Returns `true` if `s` starts with an `extra_escaped` character or matches a positive-length
/// prefix of any delimiter in `delimiters`.
#[inline]
fn starts_with_delim_or_extra(
    s: &str,
    delimiters: &[(&str, bool)],
    extra_escaped: &[char],
    encoding: Option<&dfdl_core::encoding::EncodingKind>,
) -> DFDLResult<bool> {
    // Check single-character `extraEscapedCharacters` before running delimiter matching.
    if let Some(ch) = s.chars().next() {
        if extra_escaped.contains(&ch) {
            return Ok(true);
        }
    }
    // Fall back to checking each active in-scope delimiter at the start of `s`.
    for &(d, ic) in delimiters {
        if match_unparse_delim_at(d, ic, s, encoding)?.is_some_and(|l| l > 0) {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod aud020_escape_tests {
    use super::*;
    use dfdl_sir::common::{
        CompiledEscapeScheme, EscapeCharacterPolicy, EscapeKind, EscapeTextOverrides,
        GenerateEscapeBlock,
    };

    use dfdl_types::error::DFDLErrorKind;
    /// Verifies `EscapeCharacterPolicy::Delimiters` still escapes trailing
    /// `extraEscapedCharacters` and `escapeCharacter` inside multi-character delimiters.
    #[test]
    fn test_aud020_delimiters_policy_escapes_extra_chars_in_multi_char_delim() -> DFDLResult<()> {
        let scheme = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character: Some(alloc::string::String::from("\\")),
            escape_character_policy: EscapeCharacterPolicy::Delimiters,
            extra_escaped_characters: alloc::vec![';'],
            ..Default::default()
        };
        // Delimiter `::;` contains `;` in `extraEscapedCharacters`; leading `:` and trailing `;` must both be escaped.
        let out = scheme.escape_text_with_encoding(
            "a::;b",
            &EscapeTextOverrides::default(),
            &[("::;", false)],
            None,
        )?;
        assert_eq!(out, r"a\::\;b");
        Ok(())
    }

    /// Verifies `Delimiters` policy escapes `escapeCharacter` inside a multi-char delimiter tail
    /// using `eec + ec`, and rejects the case with `Unparse` error when `eec` is `None` (`AUD-05`).
    #[test]
    fn test_aud05_delimiters_tail_escape_char_requires_eec() -> DFDLResult<()> {
        let with_eec = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character: Some(alloc::string::String::from("\\")),
            escape_escape_character: Some(alloc::string::String::from("!")),
            escape_character_policy: EscapeCharacterPolicy::Delimiters,
            ..Default::default()
        };
        let out = with_eec.escape_text_with_encoding(
            "a:\\b",
            &EscapeTextOverrides::default(),
            &[(":\\", false)],
            None,
        )?;
        assert_eq!(out, r"a\:!\b");

        let without_eec = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character: Some(alloc::string::String::from("\\")),
            escape_escape_character: None,
            escape_character_policy: EscapeCharacterPolicy::Delimiters,
            ..Default::default()
        };
        let err = without_eec
            .escape_text_with_encoding(
                "a:\\b",
                &EscapeTextOverrides::default(),
                &[(":\\", false)],
                None,
            )
            .err()
            .map(|e| e.kind);
        assert_eq!(err, Some(DFDLErrorKind::Unparse));
        Ok(())
    }

    /// Verifies `EscapeBlock` doubles trailing `eec` runs even when `block_end` starts with
    /// `esc_prefix` (e.g. `eec="\\"`, `block_end="\\\""`) (`AUD-05`).
    #[test]
    fn test_aud05_escape_block_trailing_eec_when_block_end_shares_prefix() -> DFDLResult<()> {
        let scheme = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeBlock,
            escape_block_start: Some(alloc::string::String::from("\"")),
            escape_block_end: Some(alloc::string::String::from("\\\"")),
            escape_escape_character: Some(alloc::string::String::from("\\")),
            generate_escape_block: GenerateEscapeBlock::Always,
            ..Default::default()
        };
        let out = scheme.escape_text_with_encoding(
            r"abc\\",
            &EscapeTextOverrides::default(),
            &[],
            None,
        )?;
        assert_eq!(out, "\"abc\\\\\\\\\\\"");
        Ok(())
    }

    /// Migrated from `dfdl-hir::ir::tests`: verifies character and block escape unparsing,
    /// `EscapeCharacterPolicy::All` vs `Delimiters`, missing `escapeEscapeCharacter`, and
    /// `GenerateEscapeBlock::WhenNeeded` / `Always` behaviors.
    #[test]
    fn test_escape_scheme_unparsing_and_policy_suite() -> DFDLResult<()> {
        let char_scheme = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character: Some("/".into()),
            escape_escape_character: Some("\\".into()),
            escape_block_start: None,
            escape_block_end: None,
            extra_escaped_characters: alloc::vec![',', ';'],
            generate_escape_block: GenerateEscapeBlock::WhenNeeded,
            ..Default::default()
        };
        assert_eq!(
            char_scheme.escape_text("a,b/c", None, None, None, None, &[(",", false)])?,
            "a/,b\\/c"
        );

        let block_scheme = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeBlock,
            escape_character: None,
            escape_escape_character: Some("\"".into()),
            escape_block_start: Some("[".into()),
            escape_block_end: Some("]".into()),
            extra_escaped_characters: alloc::vec![],
            generate_escape_block: GenerateEscapeBlock::Always,
            ..Default::default()
        };
        assert_eq!(
            block_scheme.escape_text("data]end", None, None, None, None, &[(",", false)])?,
            "[data\"]end]"
        );

        let empty_scheme = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            ..Default::default()
        };
        assert_eq!(
            empty_scheme.escape_text("raw", None, None, None, None, &[])?,
            "raw"
        );
        let empty_block = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeBlock,
            ..Default::default()
        };
        assert_eq!(
            empty_block.escape_text("raw", None, None, None, None, &[])?,
            "raw"
        );

        let block_esc_esc = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeBlock,
            escape_escape_character: Some("#".into()),
            escape_block_start: Some("[".into()),
            escape_block_end: Some("]".into()),
            generate_escape_block: GenerateEscapeBlock::Always,
            ..Default::default()
        };
        assert_eq!(
            block_esc_esc.escape_text("a#b]c", None, None, None, None, &[])?,
            "[a#b#]c]"
        );
        assert_eq!(
            block_esc_esc.escape_text("a#]b", None, None, None, None, &[])?,
            "[a###]b]"
        );
        assert_eq!(
            block_esc_esc.escape_text("a#],b", None, None, None, None, &[(",", false)])?,
            "[a###],b]"
        );
        assert_eq!(
            block_esc_esc.escape_text("a##", None, None, None, None, &[])?,
            "[a####]"
        );

        let char_esc_esc = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character: Some("/".into()),
            escape_escape_character: Some("$".into()),
            ..Default::default()
        };
        assert_eq!(
            char_esc_esc.escape_text("foo$$$/a", None, None, None, None, &[(";", false)])?,
            "foo$$$$/a"
        );

        let no_eec = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character: Some("/".into()),
            ..Default::default()
        };
        assert!(no_eec
            .escape_text("a/b", None, None, None, None, &[("::", false)])
            .is_err());
        assert_eq!(
            no_eec.escape_text(":::x", None, None, None, None, &[("::", false)])?,
            "/:/::x"
        );

        let blk = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeBlock,
            escape_escape_character: Some("\\".into()),
            escape_block_start: Some("[".into()),
            escape_block_end: Some("]".into()),
            generate_escape_block: GenerateEscapeBlock::WhenNeeded,
            ..Default::default()
        };
        assert_eq!(
            blk.escape_text("plain", None, None, None, None, &[(",", false)])?,
            "plain"
        );
        assert_eq!(
            blk.escape_text("a]b", None, None, None, None, &[(",", false)])?,
            "[a\\]b]"
        );
        assert_eq!(
            blk.escape_text("[a]b\\", None, None, None, None, &[(",", false)])?,
            "[[a\\]b\\\\]"
        );

        let mut scheme_all = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character_policy: EscapeCharacterPolicy::All,
            escape_character: Some("/".into()),
            escape_escape_character: Some("%".into()),
            generate_escape_block: GenerateEscapeBlock::WhenNeeded,
            ..Default::default()
        };
        assert_eq!(
            scheme_all.escape_text("a%,", None, None, None, None, &[(",", false)])?,
            "a/%/,"
        );
        assert_eq!(
            scheme_all.escape_text("a%%,", None, None, None, None, &[(",", false)])?,
            "a/%/%/,"
        );
        assert_eq!(
            scheme_all.escape_text("a%/b", None, None, None, None, &[(",", false)])?,
            "a%%/b"
        );

        scheme_all.escape_character_policy = EscapeCharacterPolicy::Delimiters;
        assert_eq!(
            scheme_all.escape_text("a%,", None, None, None, None, &[(",", false)])?,
            "a/%/,"
        );
        assert_eq!(
            scheme_all.escape_text("a%/b", None, None, None, None, &[(",", false)])?,
            "a/%/b"
        );

        let scheme_delim_no_eec = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character_policy: EscapeCharacterPolicy::Delimiters,
            escape_character: Some("/".into()),
            ..Default::default()
        };
        assert_eq!(
            scheme_delim_no_eec.escape_text("a/b,c", None, None, None, None, &[(",", false)])?,
            "a/b/,c"
        );
        assert!(scheme_delim_no_eec
            .escape_text("a/,c", None, None, None, None, &[(",", false)])
            .is_err());
        Ok(())
    }
}
