//! Pure DFDL delimiter matching, case folding, whitespace classification, and unparse piece
//! decoding shared by `schema::common`, `schema::semantic`, and `kernel::shared::delimiters`.
//!
//! Lives below `kernel::shared` so `schema` never depends upward on `kernel`.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use super::delimiter::{parse_single_delim_tokens, split_delimiter_alternatives, DelimToken};

/// Returns the first delimiter alternative from a DFDL delimiter or literal list specification.
///
/// Unparsing and canonical nil/delimiter emission use the first declared alternative when a
/// schema property specifies a whitespace-separated list of candidate strings.
#[inline]
pub fn first_delimiter_alternative(s: &str) -> &str {
    dfdl_core::expr::properties::entity_parser::first_delim_alternative(s)
}

/// Compares two strings for equality using full Unicode case folding.
#[inline]
pub fn eq_unicode_ignore_case(a: &str, b: &str) -> bool {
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
pub fn strip_prefix_ignore_case<'s>(s: &'s str, prefix: &str) -> Option<&'s str> {
    if prefix.is_ascii() && s.is_ascii() {
        if s.len() < prefix.len() {
            return None;
        }
        let (head, tail) = s.split_at(prefix.len());
        return head.eq_ignore_ascii_case(prefix).then_some(tail);
    }
    let mut s_chars = s.char_indices();
    for p_ch in prefix.chars() {
        let (_, s_ch) = s_chars.next()?;
        if !s_ch.to_lowercase().eq(p_ch.to_lowercase()) {
            return None;
        }
    }
    let consumed_len = s_chars.next().map_or(s.len(), |(idx, _)| idx);
    s.get(consumed_len..)
}

/// Matches a complete in-memory string `s` against a single DFDL string literal `pattern`.
pub fn match_dfdl_string_literal(pattern: &str, s: &str, ignore_case: bool) -> bool {
    if !pattern.contains('%') {
        return if ignore_case {
            eq_unicode_ignore_case(s, pattern)
        } else {
            s == pattern
        };
    }
    let tokens = match parse_single_delim_tokens(pattern) {
        Ok(t) => t,
        Err(_) => {
            let unescaped = dfdl_core::expr::properties::decode_dfdl_character_entities(pattern);
            if ignore_case {
                return eq_unicode_ignore_case(s, pattern) || eq_unicode_ignore_case(s, &unescaped);
            } else {
                return s == pattern || s == unescaped;
            }
        }
    };
    match_delim_tokens_against_str(&tokens, s, ignore_case)
}

/// Matches a whitespace-separated list of DFDL string literals against an input string `s`.
pub fn match_dfdl_string_literal_list(pattern_list: &str, s: &str, ignore_case: bool) -> bool {
    if !pattern_list
        .bytes()
        .any(|b| b == b' ' || b == b'\t' || b == b'\r' || b == b'\n' || b == b'%')
    {
        return if ignore_case {
            eq_unicode_ignore_case(s, pattern_list)
        } else {
            s == pattern_list
        };
    }
    let alts = split_delimiter_alternatives(pattern_list);
    for alt in &alts {
        if match_dfdl_string_literal(alt, s, ignore_case) {
            return true;
        }
    }
    false
}

/// Matches a parsed slice of `DelimToken` values against the entirety of an in-memory string `s`.
pub fn match_delim_tokens_against_str(tokens: &[DelimToken], s: &str, ignore_case: bool) -> bool {
    match_delim_tokens_prefix_str(tokens, s, ignore_case, true, None).is_some()
}

/// Returns `true` when a single delimiter alternative can match zero characters (`%ES;` or `%WSP*;`).
#[inline]
pub fn delim_token_matches_empty(tok: &str) -> bool {
    if tok.is_empty() || tok == "%ES;" || tok == "%WSP*;" {
        return true;
    }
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
pub fn match_delim_prefix_str_with_encoding(
    delim: &str,
    s: &str,
    ignore_case: bool,
    encoding: Option<&dfdl_core::encoding::EncodingKind>,
) -> Option<usize> {
    if delim.is_empty() {
        return None;
    }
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
fn match_delim_tokens_prefix_str(
    tokens: &[DelimToken],
    s: &str,
    ignore_case: bool,
    require_full: bool,
    encoding: Option<&dfdl_core::encoding::EncodingKind>,
) -> Option<usize> {
    match_delim_tokens_prefix_inner(tokens, s, s.len(), ignore_case, require_full, encoding)
}

/// Recursively matches `tokens` against the current tail `s`, tracking `orig_len`.
fn match_delim_tokens_prefix_inner(
    tokens: &[DelimToken],
    s: &str,
    orig_len: usize,
    ignore_case: bool,
    require_full: bool,
    encoding: Option<&dfdl_core::encoding::EncodingKind>,
) -> Option<usize> {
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
            let Ok(lit_str) = core::str::from_utf8(bytes) else {
                return None;
            };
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
                let mut raw_bytes = alloc::vec![*raw_b];
                let mut run_len = 1usize;
                while let Some(DelimToken::RawByte(next_b)) = tokens.get(run_len) {
                    raw_bytes.push(*next_b);
                    run_len = run_len.saturating_add(1);
                }
                let after_raw = tokens.get(run_len..).unwrap_or(&[]);
                let mut acc = alloc::vec::Vec::new();
                for (char_idx, ch) in s.char_indices() {
                    let mut utf8_buf = [0u8; 4];
                    let ch_str = ch.encode_utf8(&mut utf8_buf);
                    if dfdl_core::encoding::find_unmappable_char(ch_str, enc).is_some() {
                        return None;
                    }
                    acc.extend_from_slice(&dfdl_core::encoding::encode_text_string(ch_str, enc));
                    if acc.len() >= raw_bytes.len() {
                        let char_end = char_idx.saturating_add(ch.len_utf8());
                        if acc.as_slice() == raw_bytes.as_slice() {
                            return match_delim_tokens_prefix_inner(
                                after_raw,
                                s.get(char_end..).unwrap_or(""),
                                orig_len,
                                ignore_case,
                                require_full,
                                encoding,
                            );
                        } else if after_raw.is_empty() && acc.starts_with(&raw_bytes) {
                            return if !require_full || char_end == s.len() {
                                Some(orig_len.saturating_sub(s.len().saturating_sub(char_end)))
                            } else {
                                None
                            };
                        } else {
                            return None;
                        }
                    }
                }
                None
            } else {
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
        DelimToken::ES => match_delim_tokens_prefix_inner(
            rest_tokens,
            s,
            orig_len,
            ignore_case,
            require_full,
            encoding,
        ),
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
            // Try `\r\n` first, backtracking to `\r` if `rest_tokens` fails (e.g. `%NL;%LF;` on `\r\n`).
            if let Some(tail) = s.strip_prefix("\r\n") {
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
            if let Some(tail) = s
                .strip_prefix('\n')
                .or_else(|| s.strip_prefix('\r'))
                .or_else(|| s.strip_prefix('\u{0085}'))
                .or_else(|| s.strip_prefix('\u{2028}'))
            {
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
            let wsp_count = s.chars().take_while(|&c| is_dfdl_whitespace(c)).count();
            if wsp_count == 0 {
                return None;
            }
            for k in (1..=wsp_count).rev() {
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
            let wsp_count = s.chars().take_while(|&c| is_dfdl_whitespace(c)).count();
            for k in (0..=wsp_count).rev() {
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

/// Returns `true` if Unicode scalar `c` is recognized as DFDL whitespace (DFDL 1.0 §6.3.1).
#[inline]
pub fn is_dfdl_whitespace(c: char) -> bool {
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
fn tokens_start_with_char(
    tokens: &[DelimToken],
    ch: char,
    ignore_case: bool,
    encoding: &dfdl_core::encoding::EncodingKind,
) -> bool {
    let chars_equal = |a: char, b: char| -> bool {
        if ignore_case {
            a.to_lowercase().eq(b.to_lowercase())
        } else {
            a == b
        }
    };
    for (idx, tok) in tokens.iter().enumerate() {
        match tok {
            DelimToken::ES => continue,
            DelimToken::Literal(bytes) => {
                let Ok(s) = core::str::from_utf8(bytes) else {
                    return false;
                };
                let Some(first) = s.chars().next() else {
                    continue;
                };
                return chars_equal(first, ch);
            }
            DelimToken::CharRef(cp) => {
                return char::from_u32(*cp).is_some_and(|c| chars_equal(c, ch));
            }
            DelimToken::RawByte(_) => {
                let mut ch_buf = [0u8; 4];
                let ch_str = ch.encode_utf8(&mut ch_buf);
                if dfdl_core::encoding::find_unmappable_char(ch_str, encoding).is_some() {
                    return false;
                }
                let enc_bytes = dfdl_core::encoding::encode_text_string(ch_str, encoding);
                if enc_bytes.is_empty() {
                    return false;
                }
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
            DelimToken::SP => return ch == ' ',
            DelimToken::HT => return ch == '\t',
            DelimToken::LF => return ch == '\n',
            DelimToken::CR => return ch == '\r',
            DelimToken::NEL => return ch == '\u{0085}',
            DelimToken::LS => return ch == '\u{2028}',
            DelimToken::FF => return ch == '\x0C',
            DelimToken::VT => return ch == '\x0B',
            DelimToken::NUL => return ch == '\0',
            DelimToken::NL => return matches!(ch, '\n' | '\r' | '\u{0085}' | '\u{2028}'),
            DelimToken::WSP | DelimToken::WSPPlus => return is_dfdl_whitespace(ch),
            DelimToken::WSPStar => {
                if is_dfdl_whitespace(ch) {
                    return true;
                }
            }
        }
    }
    false
}

/// Returns `true` if any non-empty alternative of DFDL delimiter `delim` can begin with `ch`.
pub fn delim_starts_with_char(
    delim: &str,
    ch: char,
    ignore_case: bool,
    encoding: &dfdl_core::encoding::EncodingKind,
) -> bool {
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
    false
}

/// Segment of a decoded unparse delimiter alternative.
pub enum UnparseDelimPiece {
    /// Decoded Unicode text run to be encoded in the term's effective character encoding.
    Text(String),
    /// Single raw byte from a `%#rXX;` entity emitted directly regardless of character encoding.
    RawByte(u8),
}

/// Decodes DFDL character and raw-byte (`%#rXX;`) entities in a delimiter string for unparsing.
pub fn decode_unparse_delimiter_pieces(val: &str, output_new_line: &str) -> Vec<UnparseDelimPiece> {
    use dfdl_core::expr::properties::entity_parser::{parse_delim_alt_tokens, RawEntityToken};

    let mut pieces: Vec<UnparseDelimPiece> = Vec::new();
    let mut text_buf = String::new();
    let flush_text = |pieces: &mut Vec<UnparseDelimPiece>, buf: &mut String| {
        if !buf.is_empty() {
            pieces.push(UnparseDelimPiece::Text(core::mem::take(buf)));
        }
    };

    for tok in parse_delim_alt_tokens(val) {
        match tok {
            RawEntityToken::Plain(s) => text_buf.push_str(s),
            RawEntityToken::EscapedPercent | RawEntityToken::DanglingPercent { .. } => {
                text_buf.push('%')
            }
            RawEntityToken::EscapedComma => text_buf.push_str("%,"),
            RawEntityToken::Named("NL") => text_buf.push_str(output_new_line),
            RawEntityToken::Named("ES" | "WSP*") => {}
            RawEntityToken::Named("WSP" | "WSP+") => text_buf.push(' '),
            RawEntityToken::RawByte { byte, .. } => {
                flush_text(&mut pieces, &mut text_buf);
                pieces.push(UnparseDelimPiece::RawByte(byte));
            }
            RawEntityToken::HexChar { raw_body, .. } | RawEntityToken::DecChar { raw_body, .. } => {
                if let Some(ch) = tok.decode_char(false) {
                    text_buf.push(ch);
                } else {
                    text_buf.push('%');
                    text_buf.push_str(raw_body);
                    text_buf.push(';');
                }
            }
            RawEntityToken::Named(name) => {
                if let Some(ch) = tok.decode_char(true) {
                    text_buf.push(ch);
                } else {
                    text_buf.push('%');
                    text_buf.push_str(name);
                    text_buf.push(';');
                }
            }
        }
    }

    flush_text(&mut pieces, &mut text_buf);
    pieces
}
