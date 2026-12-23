//! Compiled DFDL escape scheme representation and unparse text escaping logic.
//!
//! This module implements the compiled form of `dfdl:defineEscapeScheme` / `dfdl:escapeScheme`
//! (`CompiledEscapeScheme`) and the unparse-time escaping algorithms for text-represented simple
//! types. During schema compilation, both static literal properties and optional pre-compiled
//! XPath expression ASTs (for dynamic `dfdl:escapeCharacter` and `dfdl:escapeEscapeCharacter`)
//! are captured here. During unparsing, the runtime evaluates any dynamic expressions and passes
//! them alongside the active in-scope delimiters and character encoding to
//! `CompiledEscapeScheme::escape_text_with_encoding`.
//!
//! # Architecture & Modes
//!
//! DFDL supports two mutually exclusive escaping mechanisms selected by `EscapeKind`:
//! - `EscapeKind::EscapeCharacter`: Inserts a single escape character before delimiters,
//!   `extraEscapedCharacters`, and (depending on `EscapeCharacterPolicy`) literal occurrences of
//!   the escape character and `escapeEscapeCharacter`.
//! - `EscapeKind::EscapeBlock`: Wraps the value between `escapeBlockStart` and `escapeBlockEnd`
//!   when required by `GenerateEscapeBlock`, escaping internal occurrences of `escapeBlockEnd`
//!   and disambiguating runs of `escapeEscapeCharacter` using odd/even parity.
//!
//! # Key Invariants
//!
//! - `PartialEq`, `Eq`, and `Hash` compare only the raw/static scheme properties and exclude
//!   the pre-compiled `*_ast` fields so compiled schemes remain hashable and deduplicable.
//! - Empty (`""`) evaluated or static escape strings are treated as absent/no-op for the
//!   corresponding escape parameter.
//! - Delimiter matching during unparsing handles DFDL character entities (such as `%NL;`, `%WSP+;`,
//!   and `%#rXX;`), whitespace-separated delimiter alternatives, and `dfdl:ignoreCase`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — DFDL String Literals and character entities
//! - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) — `dfdl:defineEscapeScheme` annotation
//! - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) — `dfdl:escapeScheme` annotation
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — Escape scheme overview for text representation
//! - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) — Escape scheme properties and unparse rules
//! - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) — Delimiters and ignore-case matching
//! - [DFDL 1.0 Appendix A](https://daffodil.apache.org/docs/dfdl/#_Toc62570240) — Property reference summary

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

pub use crate::types::{EscapeCharacterPolicy, EscapeKind, GenerateEscapeBlock};

/// Compiled representation of a DFDL `escapeScheme` definition.
///
/// Stores both the static/raw DFDL escape properties from `<dfdl:escapeScheme>` and optional
/// pre-compiled expression ASTs for properties that support runtime DFDL expressions
/// (`escapeCharacter` and `escapeEscapeCharacter`). Used at unparse time to escape logical
/// text values before delimiter framing and character encoding.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083)
/// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085)
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
#[derive(Debug, Clone, Default)]
pub struct CompiledEscapeScheme {
    /// Selects between single-character escaping (`EscapeCharacter`) and block-delimiter
    /// wrapping (`EscapeBlock`) per `dfdl:escapeKind`.
    pub escape_kind: EscapeKind,
    /// Policy governing when a literal `escapeCharacter` triggers escaping itself during unparsing:
    /// `All` escapes every `escapeCharacter` (and `escapeEscapeCharacter` when adjacent), whereas
    /// `Delimiters` escapes `escapeCharacter` only when it immediately precedes an active
    /// delimiter or `extraEscapedCharacters` entry.
    pub escape_character_policy: EscapeCharacterPolicy,
    /// Raw `dfdl:escapeCharacter` value: either a single literal character/entity string or a
    /// raw `{ expr }` DFDL expression string when evaluated dynamically.
    pub escape_character: Option<String>,
    /// Pre-compiled expression AST for a dynamic `dfdl:escapeCharacter` (`{ ... }`), if the
    /// schema property was specified as a DFDL expression rather than a static literal.
    pub escape_character_ast: Option<alloc::boxed::Box<dfdl_core::expr::ast::ExprAst>>,
    /// Raw `dfdl:escapeEscapeCharacter` value used to escape `escapeCharacter` (in
    /// `EscapeCharacter` mode) or `escapeBlockEnd` (in `EscapeBlock` mode); may also hold a
    /// raw `{ expr }` DFDL expression string.
    pub escape_escape_character: Option<String>,
    /// Pre-compiled expression AST for a dynamic `dfdl:escapeEscapeCharacter` (`{ ... }`), if
    /// the schema property was specified as a DFDL expression.
    pub escape_escape_character_ast: Option<alloc::boxed::Box<dfdl_core::expr::ast::ExprAst>>,
    /// Opening delimiter string for `EscapeKind::EscapeBlock` (`dfdl:escapeBlockStart`).
    /// Must be non-empty at unparse time for block wrapping to occur.
    pub escape_block_start: Option<String>,
    /// Closing delimiter string for `EscapeKind::EscapeBlock` (`dfdl:escapeBlockEnd`).
    /// Must be non-empty at unparse time for block wrapping to occur.
    pub escape_block_end: Option<String>,
    /// Additional characters (`dfdl:extraEscapedCharacters`) that must always be escaped during
    /// unparsing (or trigger an escape block when `GenerateEscapeBlock::WhenNeeded` is active),
    /// even when they are not part of any in-scope delimiter.
    pub extra_escaped_characters: Vec<char>,
    /// Controls whether an escape block is always emitted (`Always`) or emitted only when the
    /// logical data requires protection (`WhenNeeded`) under `dfdl:generateEscapeBlock`.
    pub generate_escape_block: GenerateEscapeBlock,
}

/// Structural equality for `CompiledEscapeScheme` based on schema property values.
///
/// Intentionally excludes `escape_character_ast` and `escape_escape_character_ast` because the
/// raw expression strings in `escape_character` and `escape_escape_character` already capture
/// expression identity.
impl PartialEq for CompiledEscapeScheme {
    /// Compares all static/raw escape scheme fields, ignoring compiled expression ASTs.
    fn eq(&self, other: &Self) -> bool {
        self.escape_kind == other.escape_kind
            && self.escape_character_policy == other.escape_character_policy
            && self.escape_character == other.escape_character
            && self.escape_escape_character == other.escape_escape_character
            && self.escape_block_start == other.escape_block_start
            && self.escape_block_end == other.escape_block_end
            && self.extra_escaped_characters == other.extra_escaped_characters
            && self.generate_escape_block == other.generate_escape_block
    }
}

/// Marks `CompiledEscapeScheme` as having reflexive, symmetric, and transitive equality.
impl Eq for CompiledEscapeScheme {}

/// Hash implementation consistent with `PartialEq`, hashing only non-AST schema fields.
impl core::hash::Hash for CompiledEscapeScheme {
    /// Feeds each static/raw escape scheme property into `state`, omitting compiled AST fields
    /// to preserve the `Eq` / `Hash` contract.
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.escape_kind.hash(state);
        self.escape_character_policy.hash(state);
        self.escape_character.hash(state);
        self.escape_escape_character.hash(state);
        self.escape_block_start.hash(state);
        self.escape_block_end.hash(state);
        self.extra_escaped_characters.hash(state);
        self.generate_escape_block.hash(state);
    }
}

use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};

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
) -> Option<usize> {
    // Empty delimiter specifications cannot match any non-empty prefix.
    if delim.is_empty() {
        return None;
    }
    // Delegate patterns containing DFDL `%` entities or whitespace-separated alternatives to the
    // full token-based delimiter matcher, rejecting zero-byte matches (`%ES;`, `%WSP*;`).
    if delim.contains('%') || delim.bytes().any(|b| b.is_ascii_whitespace()) {
        return crate::common::match_delim_prefix_str_with_encoding(
            delim,
            text,
            ignore_case,
            encoding,
        )
        .filter(|&n| n > 0);
    }
    // Fast path for single literal delimiters without entities or alternatives.
    if ignore_case {
        // Derive consumed UTF-8 byte count from the remaining tail slice returned by case folding.
        crate::common::strip_prefix_ignore_case(text, delim)
            .map(|tail| text.len().saturating_sub(tail.len()))
            .filter(|&n| n > 0)
    } else if text.starts_with(delim) {
        Some(delim.len())
    } else {
        None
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
) -> bool {
    // Empty delimiter specifications never trigger escape-block generation.
    if delim.is_empty() {
        return false;
    }
    // Fast path: plain case-sensitive literal without entities or alternatives.
    if !delim.contains('%') && !delim.bytes().any(|b| b.is_ascii_whitespace()) && !ignore_case {
        return text.contains(delim);
    }
    // General path: probe every UTF-8 character boundary with entity/case-aware matching.
    text.char_indices().any(|(idx, _)| {
        match_unparse_delim_at(delim, ignore_case, text.get(idx..).unwrap_or(""), encoding)
            .is_some()
    })
}

/// Runtime-evaluated overrides for [`CompiledEscapeScheme::escape_text_with_encoding`].
#[derive(Debug, Clone, Copy, Default)]
pub struct EscapeTextOverrides<'a> {
    /// Dynamic `dfdl:escapeCharacter` value overriding the static scheme field.
    pub eval_ec: Option<&'a str>,
    /// Dynamic `dfdl:escapeEscapeCharacter` value overriding the static scheme field.
    pub eval_eec: Option<&'a str>,
    /// Dynamic `dfdl:escapeBlockStart` value overriding the static scheme field.
    pub eval_bs: Option<&'a str>,
    /// Dynamic `dfdl:escapeBlockEnd` value overriding the static scheme field.
    pub eval_be: Option<&'a str>,
}

impl CompiledEscapeScheme {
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
    pub fn escape_text(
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
    pub fn escape_text_with_encoding(
        &self,
        text: &str,
        overrides: &EscapeTextOverrides<'_>,
        delimiters: &[(&str, bool)],
        encoding: Option<&dfdl_core::encoding::EncodingKind>,
    ) -> DFDLResult<String> {
        let EscapeTextOverrides {
            eval_ec,
            eval_eec,
            eval_bs,
            eval_be,
        } = *overrides;
        use alloc::string::ToString;
        match self.escape_kind {
            EscapeKind::EscapeCharacter => {
                // Resolve effective `escapeCharacter`; an absent or empty value performs no escaping.
                let escape_char = match eval_ec.or(self.escape_character.as_deref()) {
                    Some(s) if !s.is_empty() => s,
                    _ => return Ok(text.to_string()),
                };
                // Resolve optional `escapeEscapeCharacter`, treating empty string as absent.
                let escape_escape = eval_eec
                    .or(self.escape_escape_character.as_deref())
                    .filter(|s| !s.is_empty());
                let extra_escaped = &self.extra_escaped_characters;

                // Pre-allocate 2x capacity as an upper-bound heuristic when characters are escaped.
                let mut result = String::with_capacity(text.len().saturating_mul(2));
                let mut rest = text;

                while !rest.is_empty() {
                    // Case 1: Current position starts with `escape_char`.
                    if rest.starts_with(escape_char) {
                        let should_escape_ec = match self.escape_character_policy {
                            // Under `all`, every literal `escapeCharacter` must be escaped.
                            EscapeCharacterPolicy::All => true,
                            // Under `delimiters`, only escape a run of `ec` if it immediately
                            // precedes an active delimiter or an `extraEscapedCharacters` char.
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
                            // Escaping `ec` requires `escapeEscapeCharacter` to be defined.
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
                            // Count the maximal contiguous run of literal `eec` occurrences.
                            let mut probe = rest;
                            let mut eec_count = 0usize;
                            while let Some(after_eec) = probe.strip_prefix(esc_esc) {
                                eec_count = eec_count.saturating_add(1);
                                probe = after_eec;
                            }
                            // Check whether whatever immediately follows the `eec` run will emit
                            // a leading `ec` (either an escaped delim/extra char, or an unescaped
                            // literal `ec` under `Delimiters` policy whose own tail is plain data).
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
                                // Emit `ec + eec` for every `eec` in the run so parsing recovers
                                // each literal `eec` instead of consuming the trailing `eec` as an
                                // escape prefix for the following `ec`.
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
                    let first_ch = match rest.chars().next() {
                        Some(c) => c,
                        None => break,
                    };
                    // Case 2: Character is listed in `extraEscapedCharacters` -> prefix with `ec`.
                    if extra_escaped.contains(&first_ch) {
                        result.push_str(escape_char);
                        result.push(first_ch);
                        let advance = first_ch.len_utf8();
                        rest = rest.get(advance..).unwrap_or("");
                        continue;
                    }

                    // Case 3: Longest active delimiter match at the current position.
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
                            // Under `delimiters`, escape the leading character of the matched delimiter,
                            // then still escape any trailing characters belonging to `extraEscapedCharacters`
                            // or matching `escapeCharacter` (`AUD-020`).
                            let matched_delim = rest.get(..best_len).unwrap_or("");
                            result.push_str(escape_char);
                            result.push(first_ch);
                            let tail = matched_delim.get(first_ch.len_utf8()..).unwrap_or("");
                            let mut t_rest = tail;
                            while let Some(tc) = t_rest.chars().next() {
                                if t_rest.starts_with(escape_char) {
                                    // Escaping a literal `escapeCharacter` inside a delimiter tail
                                    // requires `escapeEscapeCharacter` (`AUD-05`).
                                    let Some(esc_prefix) = escape_escape else {
                                        return Err(DFDLError::new_static(
                                            DFDLErrorKind::Unparse,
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
                            // Advance by `best_len` (not `first_ch.len_utf8()`): under `delimiters`
                            // policy, the parser (`dfdl-parser/src/text/escape.rs`) only strips `ec`
                            // when immediately followed by a complete active delimiter and consumes
                            // the full delimiter width. Advancing by one char would emit `ec` before
                            // an overlapping tail (e.g. `"/:/::"` for `":::"`), leaking a literal `ec`
                            // because `":/"` is not an active delimiter (`AUD-H14`).
                            rest = rest.get(best_len..).unwrap_or("");
                            continue;
                        }
                        // Under `all`, escape the leading character and advance by one char so any
                        // subsequent characters of the delimiter are evaluated individually.
                        result.push_str(escape_char);
                        result.push(first_ch);
                        let advance = first_ch.len_utf8();
                        rest = rest.get(advance..).unwrap_or("");
                        continue;
                    }

                    // Case 4: Plain character requiring no escaping.
                    result.push(first_ch);
                    let advance = first_ch.len_utf8();
                    rest = rest.get(advance..).unwrap_or("");
                }
                Ok(result)
            }
            EscapeKind::EscapeBlock => {
                // Both `escapeBlockStart` and `escapeBlockEnd` must be non-empty to wrap data.
                let block_start = match eval_bs.or(self.escape_block_start.as_deref()) {
                    Some(s) if !s.is_empty() => s,
                    _ => return Ok(text.to_string()),
                };
                let block_end = match eval_be.or(self.escape_block_end.as_deref()) {
                    Some(s) if !s.is_empty() => s,
                    _ => return Ok(text.to_string()),
                };
                // Resolve optional `escapeEscapeCharacter`, treating empty string as absent.
                let escape_escape = eval_eec
                    .or(self.escape_escape_character.as_deref())
                    .filter(|s| !s.is_empty());
                let extra_escaped = &self.extra_escaped_characters;

                // Determine whether an escape block must be generated for this value.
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

                // Fast exit when `whenNeeded` detects no ambiguity with delimiters or block markers.
                if !needs_block {
                    return Ok(text.to_string());
                }

                // Reserve space for the payload, block delimiters, and small escaping overhead.
                let mut result = String::with_capacity(
                    text.len()
                        .saturating_add(block_start.len())
                        .saturating_add(block_end.len())
                        .saturating_add(8),
                );
                result.push_str(block_start);

                let mut rest = text;
                while !rest.is_empty() {
                    // Internal occurrence of `escapeBlockEnd` must be prefixed by `eec`.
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
                        // When `block_end` does not begin with `eec`, resolve `eec` runs via parity
                        // so the parser can distinguish escaped `eec`s from an escaped `block_end`.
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
                            // Interior `eec` run not followed by `block_end` or EOF emits verbatim.
                            for _ in 0..eec_count {
                                result.push_str(esc_prefix);
                            }
                            rest = after_run;
                            continue;
                        }
                        // Escape trailing `eec` runs even when `block_end` starts with `esc_prefix`
                        // (e.g. `eec="\\"`, `block_end="\\\""`) so parsing recovers all `k` literals
                        // without consuming the closing `block_end` (`AUD-05`).
                        if block_end != esc_prefix && rest.starts_with(esc_prefix) {
                            let mut eec_count: usize = 0;
                            let mut after_run = rest;
                            while let Some(next) = after_run.strip_prefix(esc_prefix) {
                                eec_count = eec_count.saturating_add(1);
                                after_run = next;
                            }
                            if after_run.is_empty() {
                                // Trailing eec run immediately before closing block_end: emit 2*k eecs.
                                for _ in 0..eec_count.saturating_mul(2) {
                                    result.push_str(esc_prefix);
                                }
                                break;
                            }
                        }
                        if rest == esc_prefix {
                            // Escape a trailing escapeEscapeCharacter immediately before closing block_end.
                            result.push_str(esc_prefix);
                            result.push_str(esc_prefix);
                            break;
                        }
                    }

                    // Copy non-special characters verbatim into the block body.
                    let first_ch = match rest.chars().next() {
                        Some(c) => c,
                        None => break,
                    };
                    result.push(first_ch);
                    let advance = first_ch.len_utf8();
                    rest = rest.get(advance..).unwrap_or("");
                }
                // Append the closing `escapeBlockEnd` delimiter.
                result.push_str(block_end);
                Ok(result)
            }
        }
    }

    /// Returns `true` if `s` begins with a character in `extra_escaped` or any non-empty active
    /// delimiter in `delimiters`.
    ///
    /// Used by `EscapeCharacterPolicy::Delimiters` lookahead to decide whether a run of literal
    /// `escapeCharacter`s (or `escapeEscapeCharacter`s) precedes a delimiter or extra-escaped
    /// character and therefore needs escaping.
    ///
    /// # Arguments
    ///
    /// - `s`: Suffix slice immediately following the candidate escape-character run.
    /// - `delimiters`: Active in-scope `(delimiter_pattern, ignore_case)` pairs.
    /// - `extra_escaped`: Characters configured in `dfdl:extraEscapedCharacters`.
    /// - `encoding`: Optional active character encoding for resolving `%#rXX;` raw-byte entities.
    ///
    /// # Returns
    ///
    /// `true` if `s` starts with an `extra_escaped` character or matches a positive-length prefix
    /// of any delimiter in `delimiters`.
    #[inline]
    fn starts_with_delim_or_extra(
        s: &str,
        delimiters: &[(&str, bool)],
        extra_escaped: &[char],
        encoding: Option<&dfdl_core::encoding::EncodingKind>,
    ) -> bool {
        // Check single-character `extraEscapedCharacters` before running delimiter matching.
        if let Some(ch) = s.chars().next() {
            if extra_escaped.contains(&ch) {
                return true;
            }
        }
        // Fall back to checking each active in-scope delimiter at the start of `s`.
        delimiters
            .iter()
            .any(|&(d, ic)| match_unparse_delim_at(d, ic, s, encoding).is_some_and(|l| l > 0))
    }
}

// =============================================================================
// §13.6 Properties Specific to Number with Text Representation
// =============================================================================

#[cfg(test)]
#[allow(clippy::expect_used)]
mod aud020_escape_tests {
    use super::*;

    /// Verifies `EscapeCharacterPolicy::Delimiters` still escapes trailing
    /// `extraEscapedCharacters` and `escapeCharacter` inside multi-character delimiters.
    #[test]
    fn test_aud020_delimiters_policy_escapes_extra_chars_in_multi_char_delim() {
        let scheme = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character: Some(alloc::string::String::from("\\")),
            escape_character_policy: EscapeCharacterPolicy::Delimiters,
            extra_escaped_characters: alloc::vec![';'],
            ..Default::default()
        };
        // Delimiter `::;` contains `;` in `extraEscapedCharacters`; leading `:` and trailing `;` must both be escaped.
        let out = scheme
            .escape_text_with_encoding(
                "a::;b",
                &EscapeTextOverrides::default(),
                &[("::;", false)],
                None,
            )
            .expect("escape");
        assert_eq!(out, r"a\::\;b");
    }

    /// Verifies `Delimiters` policy escapes `escapeCharacter` inside a multi-char delimiter tail
    /// using `eec + ec`, and rejects the case with `Unparse` error when `eec` is `None` (`AUD-05`).
    #[test]
    fn test_aud05_delimiters_tail_escape_char_requires_eec() {
        let with_eec = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character: Some(alloc::string::String::from("\\")),
            escape_escape_character: Some(alloc::string::String::from("!")),
            escape_character_policy: EscapeCharacterPolicy::Delimiters,
            ..Default::default()
        };
        let out = with_eec
            .escape_text_with_encoding(
                "a:\\b",
                &EscapeTextOverrides::default(),
                &[(":\\", false)],
                None,
            )
            .expect("escape with eec");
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
            .expect_err("escape without eec must fail");
        assert_eq!(err.kind, DFDLErrorKind::Unparse);
    }

    /// Verifies `EscapeBlock` doubles trailing `eec` runs even when `block_end` starts with
    /// `esc_prefix` (e.g. `eec="\\"`, `block_end="\\\""`) (`AUD-05`).
    #[test]
    fn test_aud05_escape_block_trailing_eec_when_block_end_shares_prefix() {
        let scheme = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeBlock,
            escape_block_start: Some(alloc::string::String::from("\"")),
            escape_block_end: Some(alloc::string::String::from("\\\"")),
            escape_escape_character: Some(alloc::string::String::from("\\")),
            generate_escape_block: GenerateEscapeBlock::Always,
            ..Default::default()
        };
        let out = scheme
            .escape_text_with_encoding(r"abc\\", &EscapeTextOverrides::default(), &[], None)
            .expect("escape block");
        assert_eq!(out, "\"abc\\\\\\\\\\\"");
    }
}
