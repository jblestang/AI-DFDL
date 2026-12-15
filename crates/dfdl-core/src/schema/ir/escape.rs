//! Compiled escape scheme representation and unparse text escaping logic (DFDL §13.2).
//!
//! Normative reference: [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083), [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085), [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161), [DFDL 1.0 Appendix A](https://daffodil.apache.org/docs/dfdl/#_Toc62570240).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

/// DFDL escapeKind property (§13.2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum EscapeKind {
    /// Single escape character escaping.
    #[default]
    EscapeCharacter,
    /// Block delimiters escaping.
    EscapeBlock,
}

impl EscapeKind {
    /// Returns the canonical normative DFDL string value for this escape kind.
    #[inline]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::EscapeCharacter => "escapeCharacter",
            Self::EscapeBlock => "escapeBlock",
        }
    }
}

/// DFDL generateEscapeBlock property (§13.2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum GenerateEscapeBlock {
    /// Escape block generated only when needed.
    #[default]
    WhenNeeded,
    /// Escape block generated always.
    Always,
}

impl GenerateEscapeBlock {
    /// Returns the canonical normative DFDL string value for this policy.
    #[inline]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WhenNeeded => "whenNeeded",
            Self::Always => "always",
        }
    }
}

/// Policy controlling which characters are escaped by `escapeCharacter` during unparsing (§13.2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum EscapeCharacterPolicy {
    /// Escape delimiters, `extraEscapedCharacters`, `escapeCharacter`, and `escapeEscapeCharacter`.
    #[default]
    All,
    /// Escape only active in-scope delimiters and `extraEscapedCharacters`.
    Delimiters,
}

impl EscapeCharacterPolicy {
    /// Returns the canonical normative DFDL string value for this policy.
    #[inline]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Delimiters => "delimiters",
        }
    }
}

/// Compiled DFDL escapeScheme definition (§13.2.1).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct CompiledEscapeScheme {
    /// Escape kind (escapeCharacter or escapeBlock).
    pub escape_kind: EscapeKind,
    /// Policy governing when `escapeCharacter` triggers escaping (`all` or `delimiters`).
    pub escape_character_policy: EscapeCharacterPolicy,
    /// Single escape character.
    pub escape_character: Option<String>,
    /// Single escape escape character.
    pub escape_escape_character: Option<String>,
    /// Escape block start string.
    pub escape_block_start: Option<String>,
    /// Escape block end string.
    pub escape_block_end: Option<String>,
    /// Extra characters requiring escaping.
    pub extra_escaped_characters: Vec<char>,
    /// When to generate escape block.
    pub generate_escape_block: GenerateEscapeBlock,
}

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};

/// Returns the byte prefix length of `delim` matching at the start of `text`,
/// supporting DFDL delimiter entities (`%NL;`, `%WSP+;`, `%#rXX;`, etc.),
/// whitespace-separated alternatives, `encoding`, and `ignoreCase`.
#[inline]
fn match_unparse_delim_at(
    delim: &str,
    ignore_case: bool,
    text: &str,
    encoding: Option<&crate::encoding::EncodingKind>,
) -> Option<usize> {
    if delim.is_empty() {
        return None;
    }
    if delim.contains('%') || delim.bytes().any(|b| b.is_ascii_whitespace()) {
        return crate::kernel::shared::delimiters::match_delim_prefix_str_with_encoding(
            delim,
            text,
            ignore_case,
            encoding,
        )
        .filter(|&n| n > 0);
    }
    if ignore_case {
        crate::kernel::shared::delimiters::strip_prefix_ignore_case(text, delim)
            .map(|tail| text.len().saturating_sub(tail.len()))
            .filter(|&n| n > 0)
    } else if text.starts_with(delim) {
        Some(delim.len())
    } else {
        None
    }
}

/// Returns `true` if `delim` matches anywhere within `text`.
#[inline]
fn text_contains_unparse_delim(
    text: &str,
    delim: &str,
    ignore_case: bool,
    encoding: Option<&crate::encoding::EncodingKind>,
) -> bool {
    if delim.is_empty() {
        return false;
    }
    if !delim.contains('%')
        && !delim.bytes().any(|b| b.is_ascii_whitespace())
        && !ignore_case
    {
        return text.contains(delim);
    }
    text.char_indices().any(|(idx, _)| {
        match_unparse_delim_at(delim, ignore_case, text.get(idx..).unwrap_or(""), encoding)
            .is_some()
    })
}

impl CompiledEscapeScheme {
    /// Applies this escape scheme to `text` using provided evaluated escape characters and delimiters.
    ///
    /// Each entry in `delimiters` is `(delimiter_pattern_with_entities, ignore_case)`.
    pub fn escape_text(
        &self,
        text: &str,
        eval_ec: Option<&str>,
        eval_eec: Option<&str>,
        eval_bs: Option<&str>,
        eval_be: Option<&str>,
        delimiters: &[(&str, bool)],
    ) -> DFDLResult<String> {
        self.escape_text_with_encoding(text, eval_ec, eval_eec, eval_bs, eval_be, delimiters, None)
    }

    /// Applies this escape scheme to `text`, using `encoding` when matching `%#rXX;` raw-byte delimiters.
    #[allow(clippy::too_many_arguments)]
    pub fn escape_text_with_encoding(
        &self,
        text: &str,
        eval_ec: Option<&str>,
        eval_eec: Option<&str>,
        eval_bs: Option<&str>,
        eval_be: Option<&str>,
        delimiters: &[(&str, bool)],
        encoding: Option<&crate::encoding::EncodingKind>,
    ) -> DFDLResult<String> {
        use alloc::string::ToString;
        match self.escape_kind {
            EscapeKind::EscapeCharacter => {
                let escape_char = match eval_ec.or(self.escape_character.as_deref()) {
                    Some(s) if !s.is_empty() => s,
                    _ => return Ok(text.to_string()),
                };
                let escape_escape = eval_eec
                    .or(self.escape_escape_character.as_deref())
                    .filter(|s| !s.is_empty());
                let extra_escaped = &self.extra_escaped_characters;

                let mut result = String::with_capacity(text.len().saturating_mul(2));
                let mut rest = text;

                while !rest.is_empty() {
                    if rest.starts_with(escape_char) {
                        let should_escape_ec = match self.escape_character_policy {
                            EscapeCharacterPolicy::All => true,
                            EscapeCharacterPolicy::Delimiters => {
                                let mut probe = rest;
                                while let Some(after_ec) = probe.strip_prefix(escape_char) {
                                    probe = after_ec;
                                }
                                Self::starts_with_delim_or_extra(
                                    probe,
                                    delimiters,
                                    extra_escaped,
                                    encoding,
                                )
                            }
                        };
                        if should_escape_ec {
                            let Some(esc_prefix) = escape_escape else {
                                return Err(DFDLError::new_static(
                                    DFDLErrorKind::Unparse,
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
                    // literal `eec` immediately followed by an emitted `ec` (delimiter,
                    // extraEscapedCharacters, or unescaped literal `ec` under Delimiters policy)
                    // would otherwise parse as `eec + ec`. Escape each `eec` in that run as `ec + eec`.
                    if let Some(esc_esc) = escape_escape {
                        if esc_esc != escape_char && rest.starts_with(esc_esc) {
                            let mut probe = rest;
                            let mut eec_count = 0usize;
                            while let Some(after_eec) = probe.strip_prefix(esc_esc) {
                                eec_count = eec_count.saturating_add(1);
                                probe = after_eec;
                            }
                            let next_emits_ec = Self::starts_with_delim_or_extra(
                                probe,
                                delimiters,
                                extra_escaped,
                                encoding,
                            ) || (self.escape_character_policy
                                == EscapeCharacterPolicy::Delimiters
                                && probe.starts_with(escape_char)
                                && {
                                    let mut p2 = probe;
                                    while let Some(after_ec) = p2.strip_prefix(escape_char) {
                                        p2 = after_ec;
                                    }
                                    !Self::starts_with_delim_or_extra(
                                        p2,
                                        delimiters,
                                        extra_escaped,
                                        encoding,
                                    )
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

                    let first_ch = match rest.chars().next() {
                        Some(c) => c,
                        None => break,
                    };
                    if extra_escaped.contains(&first_ch) {
                        result.push_str(escape_char);
                        result.push(first_ch);
                        let advance = first_ch.len_utf8();
                        rest = rest.get(advance..).unwrap_or("");
                        continue;
                    }

                    let mut best_len = 0usize;
                    for &(d, ic) in delimiters {
                        if let Some(m_len) = match_unparse_delim_at(d, ic, rest, encoding) {
                            if m_len > best_len {
                                best_len = m_len;
                            }
                        }
                    }
                    if best_len > 0 {
                        if self.escape_character_policy == EscapeCharacterPolicy::Delimiters {
                            let matched_delim = rest.get(..best_len).unwrap_or("");
                            result.push_str(escape_char);
                            result.push_str(matched_delim);
                            rest = rest.get(best_len..).unwrap_or("");
                            continue;
                        }
                        result.push_str(escape_char);
                        result.push(first_ch);
                        let advance = first_ch.len_utf8();
                        rest = rest.get(advance..).unwrap_or("");
                        continue;
                    }

                    result.push(first_ch);
                    let advance = first_ch.len_utf8();
                    rest = rest.get(advance..).unwrap_or("");
                }
                Ok(result)
            }
            EscapeKind::EscapeBlock => {
                let block_start = match eval_bs.or(self.escape_block_start.as_deref()) {
                    Some(s) if !s.is_empty() => s,
                    _ => return Ok(text.to_string()),
                };
                let block_end = match eval_be.or(self.escape_block_end.as_deref()) {
                    Some(s) if !s.is_empty() => s,
                    _ => return Ok(text.to_string()),
                };
                let escape_escape = eval_eec
                    .or(self.escape_escape_character.as_deref())
                    .filter(|s| !s.is_empty());
                let extra_escaped = &self.extra_escaped_characters;

                let needs_block = match self.generate_escape_block {
                    GenerateEscapeBlock::Always => true,
                    GenerateEscapeBlock::WhenNeeded => {
                        let contains_delim = delimiters
                            .iter()
                            .any(|&(d, ic)| text_contains_unparse_delim(text, d, ic, encoding));
                        let starts_with_start = text.starts_with(block_start);
                        // TDML-governed (escapeSchemeUnparse.tdml unparseDelimitedEscapedString12/13/14):
                        // wrap when data contains escapeBlockEnd even outside escapeBlockStart.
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
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::Unparse,
                                "Unparse Error: Cannot escape dfdl:escapeBlockEnd when dfdl:escapeEscapeCharacter is not defined",
                            ));
                        };
                        result.push_str(esc_prefix);
                        result.push_str(block_end);
                        let advance = block_end.len();
                        rest = rest.get(advance..).unwrap_or("");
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
                                // Trailing eec run immediately before closing block_end: emit 2*k eecs (even).
                                for _ in 0..eec_count.saturating_mul(2) {
                                    result.push_str(esc_prefix);
                                }
                                break;
                            }
                            if let Some(after_be) = after_run.strip_prefix(block_end) {
                                // eec run before internal block_end: emit 2*k+1 eecs + block_end (odd)
                                // so parity disambiguates from closing block_end before active delimiters/pad.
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
                        if rest == esc_prefix {
                            // Escape a trailing escapeEscapeCharacter immediately before closing block_end.
                            result.push_str(esc_prefix);
                            result.push_str(esc_prefix);
                            break;
                        }
                    }

                    let first_ch = match rest.chars().next() {
                        Some(c) => c,
                        None => break,
                    };
                    result.push(first_ch);
                    let advance = first_ch.len_utf8();
                    rest = rest.get(advance..).unwrap_or("");
                }
                result.push_str(block_end);
                Ok(result)
            }
        }
    }

    #[inline]
    fn starts_with_delim_or_extra(
        s: &str,
        delimiters: &[(&str, bool)],
        extra_escaped: &[char],
        encoding: Option<&crate::encoding::EncodingKind>,
    ) -> bool {
        if let Some(ch) = s.chars().next() {
            if extra_escaped.contains(&ch) {
                return true;
            }
        }
        delimiters
            .iter()
            .any(|&(d, ic)| match_unparse_delim_at(d, ic, s, encoding).is_some_and(|l| l > 0))
    }
}

// =============================================================================
// §13.6 Properties Specific to Number with Text Representation
// =============================================================================

