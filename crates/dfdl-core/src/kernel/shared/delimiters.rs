//! Direction-agnostic DFDL delimiter tokenization, literal matching, and lookahead helpers.
//!
//! # Architecture Role
//! This module provides shared, direction-independent delimiter primitives consumed by both
//! the parser and unparser kernels, schema semantic analysis, and coercion routines:
//! - Re-exporting `DelimToken`, `parse_single_delim_tokens`, and `split_delimiter_alternatives`
//!   from `crate::schema::semantic`.
//! - Selecting canonical first delimiter alternatives (`first_delimiter_alternative`) for
//!   unparsing and nil/default serialization.
//! - Case-sensitive and Unicode case-folded string equality and prefix stripping
//!   (`eq_unicode_ignore_case`, `strip_prefix_ignore_case`).
//! - Full-string matching for DFDL string literals and whitespace-separated literal lists
//!   (`match_dfdl_string_literal`, `match_dfdl_string_literal_list`,
//!   `match_delim_tokens_against_str`), used for properties such as `dfdl:nilValue` and
//!   `dfdl:textStandardZeroRep`.
//! - Prefix matching with optional encoding-aware `%#rXX;` raw-byte resolution
//!   (`match_delim_prefix_str_with_encoding`), empty-delimiter classification
//!   (`delim_token_matches_empty`), DFDL whitespace classification (`is_dfdl_whitespace`), and
//!   first-character lookahead (`delim_starts_with_char`).
//!
//! # Key Invariants
//! - All UTF-8 slice boundaries are derived from `char_indices()`, `strip_prefix()`, or
//!   `chars()`, preventing splits inside multi-byte UTF-8 sequences.
//! - Delimiter alternatives matching zero characters (`""`, `%ES;`, `%WSP*;`) are recognized
//!   by `delim_token_matches_empty` and skipped during non-empty first-character lookahead in
//!   `delim_starts_with_char`.
//! - `%NL;` matches `"\r\n"` before single-character newline code points (`\n`, `\r`, `\u{0085}`,
//!   `\u{2028}`) so CRLF sequences are consumed atomically.
//! - Variable-length whitespace classes (`%WSP+;` and `%WSP*;`) match greedily and backtrack
//!   one character at a time if subsequent tokens require part of the whitespace run.
//!
//! # Normative References
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
//! - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
//! - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
//! - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179)
//! - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184)
//! - [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248)

extern crate alloc;

// Re-export the shared delimiter AST and parser helpers so parser, unparser, and shared
// kernel modules import one consistent delimiter tokenization API.
pub(crate) use crate::schema::semantic::{
    parse_single_delim_tokens, split_delimiter_alternatives, DelimToken,
};

/// Returns the first delimiter alternative from a DFDL delimiter or literal list specification.
///
/// Unparsing and canonical nil/delimiter emission use the first declared alternative when a
/// schema property specifies a whitespace-separated list of candidate strings. Delegates to
/// `crate::expr::properties::entity_parser::first_delim_alternative`, which fast-paths strings
/// without unescaped ASCII whitespace and otherwise uses the Pest `delim_list` grammar so
/// spaces inside `%...;` entities are preserved.
///
/// # Arguments
/// - `s`: Raw DFDL delimiter or string-literal list property value (e.g., `", ; %NL;"`).
///
/// # Returns
/// Borrowed slice referencing the first non-whitespace alternative in `s`, or `""` if `s` is
/// empty or contains only separator whitespace.
///
/// # Normative References
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179)
pub(crate) fn first_delimiter_alternative(s: &str) -> &str {
    crate::expr::properties::entity_parser::first_delim_alternative(s)
}

/// Compares two strings for equality using full Unicode case folding.
///
/// Used when `dfdl:ignoreCase="yes"` applies to delimiter, nil-value, or standard-representation
/// comparisons.
///
/// # Arguments
/// - `a`: Left-hand UTF-8 string slice.
/// - `b`: Right-hand UTF-8 string slice.
///
/// # Returns
/// `true` if `a` and `b` are equal after case folding; `false` otherwise.
///
/// # Normative References
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
#[inline]
pub(crate) fn eq_unicode_ignore_case(a: &str, b: &str) -> bool {
    // Fast path: avoid Unicode iterator/case-mapping overhead when both inputs are pure ASCII.
    if a.is_ascii() && b.is_ascii() {
        a.eq_ignore_ascii_case(b)
    } else {
        // Expand each scalar via `char::to_lowercase` so multi-char mappings (e.g. U+0130) match.
        a.chars()
            .flat_map(char::to_lowercase)
            .eq(b.chars().flat_map(char::to_lowercase))
    }
}

/// Strips `prefix` from the start of `s` using Unicode case folding, returning the remaining tail.
///
/// Unlike `str::strip_prefix`, matching is case-insensitive and never splits inside a multi-byte
/// UTF-8 scalar.
///
/// # Arguments
/// - `s`: Input UTF-8 string slice to inspect.
/// - `prefix`: Expected leading substring to match case-insensitively.
///
/// # Returns
/// `Some(tail)` with the matched prefix removed when `s` starts with `prefix` ignoring case, or
/// `None` if `s` is shorter than `prefix` or differs at any character position.
///
/// # Normative References
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
pub(crate) fn strip_prefix_ignore_case<'s>(s: &'s str, prefix: &str) -> Option<&'s str> {
    // Fast path: when both slices are ASCII, byte length equals char count and slicing is O(1).
    if prefix.is_ascii() && s.is_ascii() {
        // Guard against out-of-bounds panic in `split_at` when `s` is shorter than `prefix`.
        if s.len() < prefix.len() {
            return None;
        }
        let (head, tail) = s.split_at(prefix.len());
        return head.eq_ignore_ascii_case(prefix).then_some(tail);
    }
    // Unicode path: walk `s` by `char_indices` in lockstep with `prefix.chars()`.
    // Note: compares one Unicode scalar at a time via `char::to_lowercase` equality.
    let mut s_chars = s.char_indices();
    for p_ch in prefix.chars() {
        // Return `None` immediately if `s` has fewer Unicode scalars than `prefix`.
        let (_, s_ch) = s_chars.next()?;
        if !s_ch.to_lowercase().eq(p_ch.to_lowercase()) {
            return None;
        }
    }
    // The byte index of the next unconsumed char in `s` marks the exact end of the prefix;
    // when `s_chars` is exhausted, the entire string `s` was consumed (`s.len()`).
    let consumed_len = s_chars.next().map_or(s.len(), |(idx, _)| idx);
    s.get(consumed_len..)
}

/// Matches a complete in-memory string `s` against a single DFDL string literal `pattern`.
///
/// Supports DFDL single-character entities (`%SP;`, `%HT;`, `%LF;`, `%CR;`, `%NL;`, `%NEL;`,
/// `%LS;`, `%FF;`, `%VT;`, `%NUL;`, `%ES;`, `%%`, `%,`, numeric `%#...;`, raw `%#rXX;`) as well
/// as character class entities (`%WSP;`, `%WSP+;`, `%WSP*;`).
///
/// # Arguments
/// - `pattern`: Single DFDL string literal pattern (without outer list-separator splitting).
/// - `s`: Candidate decoded UTF-8 string to match in full.
/// - `ignore_case`: When `true`, performs Unicode case-insensitive comparison (`dfdl:ignoreCase="yes"`).
///
/// # Returns
/// `true` if `pattern` matches the entirety of `s`; `false` otherwise.
///
/// # Edge Cases
/// - An empty `pattern` (`""`) hits the no-`'%'` fast path and matches only `s == ""`.
/// - If `parse_single_delim_tokens` rejects `pattern`, both the raw `pattern` text and its
///   `decode_dfdl_character_entities` expansion are checked so non-delimiter character entities
///   still match cleanly.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184)
/// - [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248)
pub(crate) fn match_dfdl_string_literal(pattern: &str, s: &str, ignore_case: bool) -> bool {
    // Fast-path: if pattern has no '%' entity introducer, compare directly without tokenizing.
    if !pattern.contains('%') {
        return if ignore_case {
            eq_unicode_ignore_case(s, pattern)
        } else {
            s == pattern
        };
    }
    // Parse the pattern into `DelimToken` values; on syntax fallback, try raw and entity-decoded forms.
    let tokens = match parse_single_delim_tokens(pattern) {
        Ok(t) => t,
        Err(_) => {
            // Non-delimiter or malformed entity expressions fall back to comparing against both
            // the literal pattern text and its decoded character-entity expansion.
            let unescaped = crate::expr::properties::decode_dfdl_character_entities(pattern);
            if ignore_case {
                return eq_unicode_ignore_case(s, pattern) || eq_unicode_ignore_case(s, &unescaped);
            } else {
                return s == pattern || s == unescaped;
            }
        }
    };
    // Require full-string consumption so partial prefixes do not pass as literal matches.
    match_delim_tokens_against_str(&tokens, s, ignore_case)
}

/// Matches a whitespace-separated list of DFDL string literals against an input string `s`.
///
/// Used for DFDL properties defined as a DFDL String Literal List, such as `dfdl:nilValue` and
/// `dfdl:textStandardZeroRep`, where each alternative may contain DFDL character or character-class
/// entities.
///
/// # Arguments
/// - `pattern_list`: Space-separated list of DFDL string literals.
/// - `s`: Candidate decoded UTF-8 string to match in full against at least one alternative.
/// - `ignore_case`: When `true`, enables Unicode case folding (`dfdl:ignoreCase="yes"`).
///
/// # Returns
/// `true` if any alternative in `pattern_list` matches `s` completely; `false` otherwise.
///
/// # Edge Cases
/// - An empty `pattern_list` (`""`) enters the fast path and returns `true` iff `s.is_empty()`.
/// - A whitespace-only `pattern_list` produces zero alternatives from `split_delimiter_alternatives`
///   and returns `false`.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179)
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184)
pub(crate) fn match_dfdl_string_literal_list(pattern_list: &str, s: &str, ignore_case: bool) -> bool {
    // Fast-path: single literal without ASCII list-separator whitespace or '%' entities.
    if !pattern_list.bytes().any(|b| b == b' ' || b == b'\t' || b == b'\r' || b == b'\n' || b == b'%') {
        return if ignore_case {
            eq_unicode_ignore_case(s, pattern_list)
        } else {
            s == pattern_list
        };
    }
    // Split alternatives while respecting `%...;` spans, then test each alternative in order.
    let alts = split_delimiter_alternatives(pattern_list);
    for alt in &alts {
        if match_dfdl_string_literal(alt, s, ignore_case) {
            return true;
        }
    }
    // No alternative matched the full string `s`.
    false
}

/// Matches a parsed slice of `DelimToken` values against the entirety of an in-memory string `s`.
///
/// Runs the recursive token matcher with `require_full = true` and `encoding = None` (so any
/// `DelimToken::RawByte` is compared directly against the Unicode scalar code point in `0..=255`).
///
/// # Arguments
/// - `tokens`: Ordered sequence of `DelimToken` elements for a single alternative.
/// - `s`: Complete UTF-8 input string that must be consumed from start to end.
/// - `ignore_case`: When `true`, performs Unicode case-insensitive matching on literals and char refs.
///
/// # Returns
/// `true` if `tokens` consumes all bytes of `s`; `false` otherwise.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
pub(crate) fn match_delim_tokens_against_str(tokens: &[DelimToken], s: &str, ignore_case: bool) -> bool {
    match_delim_tokens_prefix_str(tokens, s, ignore_case, true, None).is_some()
}

/// Returns `true` when a single delimiter alternative can match zero characters (`%ES;` or `%WSP*;`).
///
/// Used by schema validation and delimiter lookahead to detect empty-matching alternatives that
/// cannot serve as non-empty initiator/terminator boundaries or must trigger empty-separator
/// handling.
///
/// # Arguments
/// - `tok`: Single delimiter alternative string (already split from any alternative list).
///
/// # Returns
/// `true` if `tok` is empty, `"%ES;"`, `"%WSP*;"`, or parses into a non-empty token sequence
/// consisting solely of `DelimToken::ES` and `DelimToken::WSPStar`; `false` otherwise (including
/// on malformed entity syntax).
///
/// # Normative References
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
#[inline]
pub(crate) fn delim_token_matches_empty(tok: &str) -> bool {
    // Fast path for the canonical empty-matching forms.
    if tok.is_empty() || tok == "%ES;" || tok == "%WSP*;" {
        return true;
    }
    // Parse compound alternatives such as `%ES;%WSP*;` and ensure every token is zero-width-capable.
    let Ok(tokens) = parse_single_delim_tokens(tok) else {
        return false;
    };
    !tokens.is_empty()
        && tokens
            .iter()
            .all(|t| matches!(t, DelimToken::ES | DelimToken::WSPStar))
}

/// Matches a DFDL delimiter specification at the start of `s`, optionally resolving `%#rXX;` raw
/// bytes under `encoding`, and returning the longest matched UTF-8 byte length in `s`.
///
/// Evaluates all whitespace-separated alternatives in `delim` in prefix mode (`require_full =
/// false`) and picks the alternative consuming the largest number of UTF-8 bytes from `s` (longest-match
/// rule per DFDL 1.0 §12.3.2).
///
/// # Arguments
/// - `delim`: DFDL delimiter property string (possibly containing multiple space-separated alternatives).
/// - `s`: Input UTF-8 string whose prefix is tested.
/// - `ignore_case`: When `true`, matches literal text and character references case-insensitively.
/// - `encoding`: Optional wire `EncodingKind` used to re-encode characters of `s` when matching
///   `DelimToken::RawByte` (`%#rXX;`) runs.
///
/// # Returns
/// `Some(byte_len)` with the longest matched prefix length in UTF-8 bytes of `s` (which may be `0`
/// if only an empty-matching alternative such as `%ES;` or `%WSP*;` matches), or `None` if `delim`
/// is empty or no alternative matches the start of `s`.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
pub(crate) fn match_delim_prefix_str_with_encoding(
    delim: &str,
    s: &str,
    ignore_case: bool,
    encoding: Option<&crate::encoding::EncodingKind>,
) -> Option<usize> {
    if delim.is_empty() {
        return None;
    }
    // Split alternatives and retain the maximum UTF-8 byte length matched across valid alternatives.
    let alts = split_delimiter_alternatives(delim);
    let mut best: Option<usize> = None;
    for alt in &alts {
        if let Ok(tokens) = parse_single_delim_tokens(alt) {
            if let Some(len) =
                match_delim_tokens_prefix_str(&tokens, s, ignore_case, false, encoding)
            {
                if best.is_none_or(|b| len > b) {
                    best = Some(len);
                }
            }
        }
    }
    best
}

/// Matches `tokens` at the start of `s`, returning the consumed UTF-8 byte length.
///
/// Captures `s.len()` as `orig_len` and delegates to `match_delim_tokens_prefix_inner`.
///
/// # Arguments
/// - `tokens`: Parsed `DelimToken` sequence for a single alternative.
/// - `s`: UTF-8 input slice to match against.
/// - `ignore_case`: Enables Unicode case folding for literals and `CharRef` tokens.
/// - `require_full`: When `true`, succeeds only if all bytes of `s` are consumed.
/// - `encoding`: Optional wire `EncodingKind` for `DelimToken::RawByte` matching.
///
/// # Returns
/// `Some(consumed_utf8_bytes)` on match, or `None` otherwise.
fn match_delim_tokens_prefix_str(
    tokens: &[DelimToken],
    s: &str,
    ignore_case: bool,
    require_full: bool,
    encoding: Option<&crate::encoding::EncodingKind>,
) -> Option<usize> {
    match_delim_tokens_prefix_inner(tokens, s, s.len(), ignore_case, require_full, encoding)
}

/// Recursively matches `tokens` against the current tail `s`, tracking `orig_len` to compute total
/// consumed UTF-8 bytes at completion.
///
/// # Arguments
/// - `tokens`: Remaining `DelimToken` slice to match.
/// - `s`: Unconsumed tail of the original UTF-8 input string.
/// - `orig_len`: Byte length of the initial string passed to `match_delim_tokens_prefix_str`.
/// - `ignore_case`: Enables Unicode case folding on `Literal` and `CharRef` tokens.
/// - `require_full`: When `true`, the base case requires `s.is_empty()`.
/// - `encoding`: Optional `EncodingKind` used to encode characters of `s` when matching consecutive
///   `DelimToken::RawByte` tokens.
///
/// # Returns
/// `Some(consumed_utf8_bytes)` relative to `orig_len` on success, or `None` on mismatch.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
fn match_delim_tokens_prefix_inner(
    tokens: &[DelimToken],
    s: &str,
    orig_len: usize,
    ignore_case: bool,
    require_full: bool,
    encoding: Option<&crate::encoding::EncodingKind>,
) -> Option<usize> {
    // Base case: all tokens matched; succeed if prefix mode or `s` was completely consumed.
    let Some(first) = tokens.first() else {
        return if !require_full || s.is_empty() {
            Some(orig_len.saturating_sub(s.len()))
        } else {
            None
        };
    };
    let rest_tokens = tokens.get(1..).unwrap_or(&[]);

    match first {
        DelimToken::Literal(bytes) => {
            // Literal tokens store validated UTF-8 bytes; non-UTF-8 bytes cannot match a `&str`.
            let Ok(lit_str) = core::str::from_utf8(bytes) else {
                return None;
            };
            // Empty literal consumes zero bytes; advance directly to the remaining tokens.
            if lit_str.is_empty() {
                return match_delim_tokens_prefix_inner(
                    rest_tokens,
                    s,
                    orig_len,
                    ignore_case,
                    require_full,
                    encoding,
                );
            }
            // Strip exact or case-folded prefix at a valid char boundary, then recurse on `tail`.
            let tail = if !ignore_case {
                s.strip_prefix(lit_str)?
            } else {
                strip_prefix_ignore_case(s, lit_str)?
            };
            match_delim_tokens_prefix_inner(
                rest_tokens,
                tail,
                orig_len,
                ignore_case,
                require_full,
                encoding,
            )
        }
        DelimToken::RawByte(raw_b) => {
            if let Some(enc) = encoding {
                // Coalesce consecutive `%#rXX;` tokens into a single raw byte sequence so multi-byte
                // encoded characters (e.g. UTF-8 or UTF-16BE) match as one unit.
                let mut raw_bytes = alloc::vec![*raw_b];
                let mut run_len = 1usize;
                while let Some(DelimToken::RawByte(next_b)) = tokens.get(run_len) {
                    raw_bytes.push(*next_b);
                    run_len = run_len.saturating_add(1);
                }
                let after_raw = tokens.get(run_len..).unwrap_or(&[]);
                let mut acc = alloc::vec::Vec::new();
                // Encode `s` one character at a time into `enc` until `acc` reaches `raw_bytes.len()`.
                for (char_idx, ch) in s.char_indices() {
                    let mut utf8_buf = [0u8; 4];
                    let ch_str = ch.encode_utf8(&mut utf8_buf);
                    // Unmappable characters cannot match raw wire bytes in `enc`.
                    if crate::encoding::find_unmappable_char(ch_str, enc).is_some() {
                        return None;
                    }
                    // Append `ch`'s wire-encoded bytes in `enc` to the accumulator.
                    acc.extend_from_slice(&crate::encoding::encode_text_string(ch_str, enc));
                    // Wait until at least `raw_bytes.len()` wire bytes are accumulated before checking.
                    if acc.len() >= raw_bytes.len() {
                        let char_end = char_idx.saturating_add(ch.len_utf8());
                        if acc.as_slice() == raw_bytes.as_slice() {
                            // Exact encoded byte match: resume matching `after_raw` at `char_end`.
                            return match_delim_tokens_prefix_inner(
                                after_raw,
                                s.get(char_end..).unwrap_or(""),
                                orig_len,
                                ignore_case,
                                require_full,
                                encoding,
                            );
                        } else if after_raw.is_empty() && acc.starts_with(&raw_bytes) {
                            // Leading raw-byte prefix matched inside a single encoded multi-byte char
                            // when no tokens follow the `%#rXX;` run.
                            return if !require_full || char_end == s.len() {
                                // Convert consumed prefix of `s` into total consumed bytes from `orig_len`.
                                Some(orig_len.saturating_sub(s.len().saturating_sub(char_end)))
                            } else {
                                None
                            };
                        } else {
                            // Encoded bytes diverged from the expected `%#rXX;` byte run.
                            return None;
                        }
                    }
                }
                // Input `s` ended before producing `raw_bytes.len()` encoded bytes.
                None
            } else {
                // Without a wire encoding, compare the next Unicode scalar value against `*raw_b`.
                let mut chars = s.chars();
                let sc = chars.next()?;
                (sc as u32 == u32::from(*raw_b))
                    .then_some(chars.as_str())
                    .and_then(|tail| {
                        match_delim_tokens_prefix_inner(
                            rest_tokens,
                            tail,
                            orig_len,
                            ignore_case,
                            require_full,
                            encoding,
                        )
                    })
            }
        }
        DelimToken::CharRef(cp) => {
            // Decode Unicode scalar value `%#...;` and compare with optional case folding.
            let ch = char::from_u32(*cp)?;
            let mut chars = s.chars();
            let sc = chars.next()?;
            let matches = if ignore_case {
                sc.to_lowercase().eq(ch.to_lowercase())
            } else {
                sc == ch
            };
            matches.then_some(chars.as_str()).and_then(|tail| {
                match_delim_tokens_prefix_inner(
                    rest_tokens,
                    tail,
                    orig_len,
                    ignore_case,
                    require_full,
                    encoding,
                )
            })
        }
        // `%ES;` matches the empty string without consuming any characters from `s`.
        DelimToken::ES => match_delim_tokens_prefix_inner(
            rest_tokens,
            s,
            orig_len,
            ignore_case,
            require_full,
            encoding,
        ),
        // `%SP;` matches ASCII space (U+0020).
        DelimToken::SP => s.strip_prefix(' ').and_then(|tail| {
            match_delim_tokens_prefix_inner(
                rest_tokens,
                tail,
                orig_len,
                ignore_case,
                require_full,
                encoding,
            )
        }),
        // `%HT;` matches horizontal tab (U+0009).
        DelimToken::HT => s.strip_prefix('\t').and_then(|tail| {
            match_delim_tokens_prefix_inner(
                rest_tokens,
                tail,
                orig_len,
                ignore_case,
                require_full,
                encoding,
            )
        }),
        // `%LF;` matches line feed (U+000A).
        DelimToken::LF => s.strip_prefix('\n').and_then(|tail| {
            match_delim_tokens_prefix_inner(
                rest_tokens,
                tail,
                orig_len,
                ignore_case,
                require_full,
                encoding,
            )
        }),
        // `%CR;` matches carriage return (U+000D).
        DelimToken::CR => s.strip_prefix('\r').and_then(|tail| {
            match_delim_tokens_prefix_inner(
                rest_tokens,
                tail,
                orig_len,
                ignore_case,
                require_full,
                encoding,
            )
        }),
        // `%NEL;` matches Unicode next line (U+0085).
        DelimToken::NEL => s.strip_prefix('\u{0085}').and_then(|tail| {
            match_delim_tokens_prefix_inner(
                rest_tokens,
                tail,
                orig_len,
                ignore_case,
                require_full,
                encoding,
            )
        }),
        // `%LS;` matches Unicode line separator (U+2028).
        DelimToken::LS => s.strip_prefix('\u{2028}').and_then(|tail| {
            match_delim_tokens_prefix_inner(
                rest_tokens,
                tail,
                orig_len,
                ignore_case,
                require_full,
                encoding,
            )
        }),
        // `%FF;` matches form feed (U+000C).
        DelimToken::FF => s.strip_prefix('\x0C').and_then(|tail| {
            match_delim_tokens_prefix_inner(
                rest_tokens,
                tail,
                orig_len,
                ignore_case,
                require_full,
                encoding,
            )
        }),
        // `%VT;` matches vertical tab (U+000B).
        DelimToken::VT => s.strip_prefix('\x0B').and_then(|tail| {
            match_delim_tokens_prefix_inner(
                rest_tokens,
                tail,
                orig_len,
                ignore_case,
                require_full,
                encoding,
            )
        }),
        // `%NUL;` matches NUL (U+0000).
        DelimToken::NUL => s.strip_prefix('\0').and_then(|tail| {
            match_delim_tokens_prefix_inner(
                rest_tokens,
                tail,
                orig_len,
                ignore_case,
                require_full,
                encoding,
            )
        }),
        DelimToken::NL => {
            // Try `"\r\n"` first so CRLF is consumed atomically as a single `%NL;` occurrence
            // instead of matching `\r` alone and leaving `\n` behind.
            if let Some(tail) = s.strip_prefix("\r\n") {
                return match_delim_tokens_prefix_inner(
                    rest_tokens,
                    tail,
                    orig_len,
                    ignore_case,
                    require_full,
                    encoding,
                );
            } else if let Some(tail) = s
                .strip_prefix('\n')
                .or_else(|| s.strip_prefix('\r'))
                .or_else(|| s.strip_prefix('\u{0085}'))
                .or_else(|| s.strip_prefix('\u{2028}'))
            {
                // Single-code-point newline alternatives: LF, CR, NEL, or LS.
                return match_delim_tokens_prefix_inner(
                    rest_tokens,
                    tail,
                    orig_len,
                    ignore_case,
                    require_full,
                    encoding,
                );
            }
            None
        }
        DelimToken::WSP => {
            // `%WSP;` consumes exactly one DFDL whitespace character.
            let mut chars = s.chars();
            let c = chars.next()?;
            if is_dfdl_whitespace(c) {
                match_delim_tokens_prefix_inner(
                    rest_tokens,
                    chars.as_str(),
                    orig_len,
                    ignore_case,
                    require_full,
                    encoding,
                )
            } else {
                None
            }
        }
        DelimToken::WSPPlus => {
            // `%WSP+;` requires at least 1 DFDL whitespace character; try longest match first and
            // backtrack down to 1 so trailing tokens (e.g. `%WSP+;%SP;`) can succeed.
            // Compute the maximal contiguous DFDL whitespace prefix count (`>= 1`).
            let wsp_count = s.chars().take_while(|&c| is_dfdl_whitespace(c)).count();
            if wsp_count == 0 {
                return None;
            }
            for k in (1..=wsp_count).rev() {
                // Sum UTF-8 byte lengths of the first `k` whitespace scalars to slice safely.
                let split_idx: usize = s.chars().take(k).map(|c| c.len_utf8()).sum();
                let tail = s.get(split_idx..).unwrap_or("");
                if let Some(res) = match_delim_tokens_prefix_inner(
                    rest_tokens,
                    tail,
                    orig_len,
                    ignore_case,
                    require_full,
                    encoding,
                ) {
                    return Some(res);
                }
            }
            None
        }
        DelimToken::WSPStar => {
            // `%WSP*;` matches 0 or more DFDL whitespace characters; try longest match first and
            // backtrack down to 0 so empty matches and trailing tokens both succeed.
            let wsp_count = s.chars().take_while(|&c| is_dfdl_whitespace(c)).count();
            for k in (0..=wsp_count).rev() {
                // When `k == 0`, `split_idx` is `0` and `tail` equals `s` (zero-width match).
                let split_idx: usize = s.chars().take(k).map(|c| c.len_utf8()).sum();
                let tail = s.get(split_idx..).unwrap_or("");
                if let Some(res) = match_delim_tokens_prefix_inner(
                    rest_tokens,
                    tail,
                    orig_len,
                    ignore_case,
                    require_full,
                    encoding,
                ) {
                    return Some(res);
                }
            }
            None
        }
    }
}

/// Returns `true` if Unicode scalar `c` is recognized as DFDL whitespace.
///
/// Covers all code points listed in DFDL 1.0 §6.3.1 (Table 2 — DFDL Character Class Entities
/// `%WSP;`, `%WSP+;`, `%WSP*;`):
/// - ASCII control/space whitespace: `U+0009..=U+000D` (`HT`, `LF`, `VT`, `FF`, `CR`) and `U+0020` (`SP`)
/// - `U+0085` (`NEL`), `U+00A0` (`NBSP`), `U+1680`, `U+180E`
/// - `U+2000..=U+200A`, `U+2028` (`LS`), `U+2029` (`PS`), `U+202F`, `U+205F`, `U+3000`
///
/// # Arguments
/// - `c`: Unicode scalar value to test.
///
/// # Returns
/// `true` if `c` belongs to the DFDL whitespace class; `false` otherwise.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248)
#[inline]
pub(crate) fn is_dfdl_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'..='\u{000D}'
            | '\u{0020}'
            | '\u{0085}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{180E}'
            | '\u{2000}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
    )
}


/// Returns `true` if a single parsed delimiter alternative `tokens` can match `ch` as its first
/// consumed character.
///
/// Zero-width tokens (`DelimToken::ES`, or `DelimToken::WSPStar` when `ch` is non-whitespace) are
/// skipped so subsequent tokens determine the first character. For `DelimToken::RawByte`, `ch` is
/// encoded in `encoding` and compared against the contiguous `RawByte` run starting at `idx`.
///
/// # Arguments
/// - `tokens`: Parsed `DelimToken` slice representing one delimiter alternative.
/// - `ch`: Candidate leading Unicode character from the input stream.
/// - `ignore_case`: Enables Unicode case folding for `Literal` and `CharRef` tokens.
/// - `encoding`: Wire `EncodingKind` used to encode `ch` when checking leading `RawByte` tokens.
///
/// # Returns
/// `true` if `tokens` can begin by consuming `ch`; `false` otherwise.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
fn tokens_start_with_char(
    tokens: &[DelimToken],
    ch: char,
    ignore_case: bool,
    encoding: &crate::encoding::EncodingKind,
) -> bool {
    // Helper closure for exact vs Unicode case-folded single-character comparison.
    let chars_equal = |a: char, b: char| -> bool {
        if ignore_case {
            a.to_lowercase().eq(b.to_lowercase())
        } else {
            a == b
        }
    };
    for (idx, tok) in tokens.iter().enumerate() {
        match tok {
            // `%ES;` consumes nothing, so inspect the following token.
            DelimToken::ES => continue,
            DelimToken::Literal(bytes) => {
                let Ok(s) = core::str::from_utf8(bytes) else {
                    return false;
                };
                // Empty literal consumes nothing; advance to the next token.
                let Some(first) = s.chars().next() else {
                    continue;
                };
                return chars_equal(first, ch);
            }
            DelimToken::CharRef(cp) => {
                return char::from_u32(*cp).is_some_and(|c| chars_equal(c, ch));
            }
            DelimToken::RawByte(_) => {
                // Encode `ch` under `encoding` and compare its bytes against the leading `RawByte` run.
                let mut ch_buf = [0u8; 4];
                let ch_str = ch.encode_utf8(&mut ch_buf);
                if crate::encoding::find_unmappable_char(ch_str, encoding).is_some() {
                    return false;
                }
                let enc_bytes = crate::encoding::encode_text_string(ch_str, encoding);
                if enc_bytes.is_empty() {
                    return false;
                }
                // Match the contiguous `%#rXX;` run starting at `idx` against `enc_bytes`.
                // Note: `.zip()` pairs up to `min(run_len, enc_bytes.len())`, checking the leading
                // encoded bytes of `ch` when a single `%#rXX;` initiates a multi-byte character.
                return tokens
                    .get(idx..)
                    .unwrap_or(&[])
                    .iter()
                    .take_while(|t| matches!(t, DelimToken::RawByte(_)))
                    .filter_map(|t| match t {
                        DelimToken::RawByte(b) => Some(*b),
                        _ => None,
                    })
                    .zip(enc_bytes.iter())
                    .all(|(rb, &eb)| rb == eb);
            }
            // Fixed single-character DFDL entities: compare directly against the exact scalar.
            DelimToken::SP => return ch == ' ',
            DelimToken::HT => return ch == '\t',
            DelimToken::LF => return ch == '\n',
            DelimToken::CR => return ch == '\r',
            DelimToken::NEL => return ch == '\u{0085}',
            DelimToken::LS => return ch == '\u{2028}',
            DelimToken::FF => return ch == '\x0C',
            DelimToken::VT => return ch == '\x0B',
            DelimToken::NUL => return ch == '\0',
            // `%NL;` can begin with LF, CR (alone or starting CRLF), NEL, or LS.
            DelimToken::NL => return matches!(ch, '\n' | '\r' | '\u{0085}' | '\u{2028}'),
            // `%WSP;` and `%WSP+;` require at least one leading DFDL whitespace character.
            DelimToken::WSP | DelimToken::WSPPlus => return is_dfdl_whitespace(ch),
            DelimToken::WSPStar => {
                // If `ch` is whitespace, `%WSP*;` itself can consume it; otherwise `%WSP*;` can
                // match 0 characters and we continue to the next token.
                if is_dfdl_whitespace(ch) {
                    return true;
                }
            }
        }
    }
    // Reached end of tokens without finding a token capable of consuming `ch` (e.g., all `%ES;`/`%WSP*;`).
    false
}

/// Returns `true` if any non-empty alternative of DFDL delimiter `delim` can begin with `ch`.
///
/// Used for fast single-character lookahead in escape-scheme and delimiter scanning (for example
/// checking whether a character can begin an initiator, separator, or terminator). Empty and
/// `%ES;` alternatives are skipped because they do not consume a leading character.
///
/// # Arguments
/// - `delim`: DFDL delimiter property string (possibly whitespace-separated alternatives).
/// - `ch`: Candidate leading Unicode character to test.
/// - `ignore_case`: Enables Unicode case folding for literal and numeric character tokens.
/// - `encoding`: Wire `EncodingKind` used to evaluate `%#rXX;` raw-byte prefixes.
///
/// # Returns
/// `true` if at least one non-empty alternative in `delim` can start with `ch`; `false` otherwise.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
pub(crate) fn delim_starts_with_char(
    delim: &str,
    ch: char,
    ignore_case: bool,
    encoding: &crate::encoding::EncodingKind,
) -> bool {
    // Walk each alternative in order; skip empty/`%ES;` because they consume no leading char,
    // and ignore malformed alternatives so valid siblings still participate in lookahead.
    for alt in split_delimiter_alternatives(delim) {
        if alt.is_empty() || alt == "%ES;" {
            continue;
        }
        if let Ok(tokens) = parse_single_delim_tokens(&alt) {
            if tokens_start_with_char(&tokens, ch, ignore_case, encoding) {
                return true;
            }
        }
    }
    // No non-empty alternative could begin with `ch`.
    false
}

