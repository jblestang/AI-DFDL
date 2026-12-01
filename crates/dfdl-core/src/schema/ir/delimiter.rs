//! DFDL delimiter tokenization and pre-compiled matching tables (§12.3).
//!
//! Pre-tokenizes delimiter alternatives and pre-encodes literal and newline byte sequences
//! at schema compilation / delimiter push time so parser hot paths perform zero string
//! splitting, entity decoding, or character encoding allocations.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::encoding::EncodingKind;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};

/// Returns `true` if `delimiter` is a non-empty literal ASCII/UTF-8 delimiter with no
/// whitespace alternatives, DFDL `%` entities, or escape backslashes.
#[inline]
#[must_use]
pub fn is_simple_ascii_delimiter(delimiter: &str) -> bool {
    !delimiter.is_empty()
        && !delimiter
            .bytes()
            .any(|b| b == b' ' || b == b'\t' || b == b'\r' || b == b'\n' || b == b'%' || b == b'\\')
}

/// Token representing an element of a parsed DFDL delimiter pattern (§6.3.1, §12.3).
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(clippy::upper_case_acronyms)]
pub enum DelimToken {
    /// Raw UTF-8 literal bytes.
    Literal(Vec<u8>),
    /// DFDL `%NL;` new-line entity.
    NL,
    /// DFDL `%CR;` carriage-return entity.
    CR,
    /// DFDL `%LF;` line-feed entity.
    LF,
    /// DFDL `%NEL;` next-line entity.
    NEL,
    /// DFDL `%LS;` line-separator entity.
    LS,
    /// DFDL `%FF;` form-feed entity.
    FF,
    /// DFDL `%VT;` vertical-tab entity.
    VT,
    /// DFDL `%SP;` ASCII space entity.
    SP,
    /// DFDL `%HT;` horizontal-tab entity.
    HT,
    /// DFDL `%NUL;` NUL byte entity.
    NUL,
    /// DFDL `%ES;` empty-string entity.
    ES,
    /// DFDL `%WSP;` single whitespace character entity.
    WSP,
    /// DFDL `%WSP*;` zero-or-more whitespace characters entity.
    WSPStar,
    /// DFDL `%WSP+;` one-or-more whitespace characters entity.
    WSPPlus,
    /// DFDL numeric character reference `%#...;`.
    CharRef(u32),
}

/// Splits a whitespace-separated DFDL delimiter specification into individual alternatives (§12.3).
#[must_use]
pub fn split_delimiter_alternatives(s: &str) -> Vec<String> {
    if s.is_empty() {
        return Vec::new();
    }
    if !s
        .bytes()
        .any(|b| b == b' ' || b == b'\t' || b == b'\r' || b == b'\n')
    {
        return alloc::vec![String::from(s)];
    }
    let mut alts = Vec::new();
    let mut current = String::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let rest = s.get(i..).unwrap_or("");
        if rest.starts_with('%') {
            if let Some(semi) = rest.find(';') {
                let end = i.saturating_add(semi).saturating_add(1);
                current.push_str(s.get(i..end).unwrap_or(""));
                i = end;
                continue;
            }
        }
        if rest.starts_with('\\') && i.saturating_add(1) < bytes.len() {
            let next_i = i.saturating_add(2);
            current.push_str(s.get(i..next_i).unwrap_or(""));
            i = next_i;
            continue;
        }
        let ch = rest.chars().next().unwrap_or(' ');
        let ch_len = ch.len_utf8();
        if ch.is_whitespace() {
            if !current.is_empty() {
                alts.push(core::mem::take(&mut current));
            }
        } else {
            current.push(ch);
        }
        i = i.saturating_add(ch_len);
    }
    if !current.is_empty() {
        alts.push(current);
    }
    alts
}

/// Parses a single DFDL delimiter alternative into a sequence of [`DelimToken`] values (§6.3.1).
pub fn parse_single_delim_tokens(s: &str) -> DFDLResult<Vec<DelimToken>> {
    let mut tokens = Vec::new();
    let mut current_lit = Vec::new();

    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let rest = s.get(i..).unwrap_or("");
        if rest.starts_with("%NL;") {
            if !current_lit.is_empty() {
                tokens.push(DelimToken::Literal(core::mem::take(&mut current_lit)));
            }
            tokens.push(DelimToken::NL);
            i = i.saturating_add(4);
        } else if rest.starts_with("%CR;") {
            if !current_lit.is_empty() {
                tokens.push(DelimToken::Literal(core::mem::take(&mut current_lit)));
            }
            tokens.push(DelimToken::CR);
            i = i.saturating_add(4);
        } else if rest.starts_with("%LF;") {
            if !current_lit.is_empty() {
                tokens.push(DelimToken::Literal(core::mem::take(&mut current_lit)));
            }
            tokens.push(DelimToken::LF);
            i = i.saturating_add(4);
        } else if rest.starts_with("%NEL;") {
            if !current_lit.is_empty() {
                tokens.push(DelimToken::Literal(core::mem::take(&mut current_lit)));
            }
            tokens.push(DelimToken::NEL);
            i = i.saturating_add(5);
        } else if rest.starts_with("%LS;") {
            if !current_lit.is_empty() {
                tokens.push(DelimToken::Literal(core::mem::take(&mut current_lit)));
            }
            tokens.push(DelimToken::LS);
            i = i.saturating_add(4);
        } else if rest.starts_with("%FF;") {
            if !current_lit.is_empty() {
                tokens.push(DelimToken::Literal(core::mem::take(&mut current_lit)));
            }
            tokens.push(DelimToken::FF);
            i = i.saturating_add(4);
        } else if rest.starts_with("%VT;") {
            if !current_lit.is_empty() {
                tokens.push(DelimToken::Literal(core::mem::take(&mut current_lit)));
            }
            tokens.push(DelimToken::VT);
            i = i.saturating_add(4);
        } else if rest.starts_with("%SP;") {
            if !current_lit.is_empty() {
                tokens.push(DelimToken::Literal(core::mem::take(&mut current_lit)));
            }
            tokens.push(DelimToken::SP);
            i = i.saturating_add(4);
        } else if rest.starts_with("%HT;") {
            if !current_lit.is_empty() {
                tokens.push(DelimToken::Literal(core::mem::take(&mut current_lit)));
            }
            tokens.push(DelimToken::HT);
            i = i.saturating_add(4);
        } else if rest.starts_with("%NUL;") {
            if !current_lit.is_empty() {
                tokens.push(DelimToken::Literal(core::mem::take(&mut current_lit)));
            }
            tokens.push(DelimToken::NUL);
            i = i.saturating_add(5);
        } else if rest.starts_with("%ES;") {
            if !current_lit.is_empty() {
                tokens.push(DelimToken::Literal(core::mem::take(&mut current_lit)));
            }
            tokens.push(DelimToken::ES);
            i = i.saturating_add(4);
        } else if rest.starts_with("%WSP*;") {
            if !current_lit.is_empty() {
                tokens.push(DelimToken::Literal(core::mem::take(&mut current_lit)));
            }
            tokens.push(DelimToken::WSPStar);
            i = i.saturating_add(6);
        } else if rest.starts_with("%WSP+;") {
            if !current_lit.is_empty() {
                tokens.push(DelimToken::Literal(core::mem::take(&mut current_lit)));
            }
            tokens.push(DelimToken::WSPPlus);
            i = i.saturating_add(6);
        } else if rest.starts_with("%WSP;") {
            if !current_lit.is_empty() {
                tokens.push(DelimToken::Literal(core::mem::take(&mut current_lit)));
            }
            tokens.push(DelimToken::WSP);
            i = i.saturating_add(5);
        } else if rest.starts_with("%%") {
            current_lit.push(b'%');
            i = i.saturating_add(2);
        } else if rest.starts_with("%,") {
            current_lit.push(b',');
            i = i.saturating_add(2);
        } else if rest.starts_with("%#") {
            if let Some(semi_pos) = rest.find(';') {
                let entity = rest.get(2..semi_pos).unwrap_or("");
                let val_opt = if let Some(hex_part) = entity
                    .strip_prefix('x')
                    .or_else(|| entity.strip_prefix('r'))
                {
                    u32::from_str_radix(hex_part, 16).ok()
                } else if let Some(dec_part) = entity.strip_prefix('d') {
                    dec_part.parse::<u32>().ok()
                } else if entity.chars().all(|c| c.is_ascii_digit()) {
                    entity.parse::<u32>().ok()
                } else {
                    None
                };
                if let Some(val) = val_opt {
                    if !current_lit.is_empty() {
                        tokens.push(DelimToken::Literal(core::mem::take(&mut current_lit)));
                    }
                    tokens.push(DelimToken::CharRef(val));
                    i = i.saturating_add(semi_pos).saturating_add(1);
                    continue;
                }
            }
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Invalid DFDL entity reference or unescaped '%' character",
            ));
        } else if rest.starts_with('%') {
            if let Some(semi_pos) = rest.find(';') {
                let ent_span = rest.get(..=semi_pos).unwrap_or("");
                let decoded = crate::expr::properties::decode_dfdl_character_entities(ent_span);
                if decoded != ent_span {
                    current_lit.extend_from_slice(decoded.as_bytes());
                    i = i.saturating_add(semi_pos).saturating_add(1);
                    continue;
                }
            }
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Invalid DFDL entity reference or unescaped '%' character",
            ));
        } else if let Some(&b) = bytes.get(i) {
            current_lit.push(b);
            i = i.saturating_add(1);
        } else {
            break;
        }
    }
    if !current_lit.is_empty() {
        tokens.push(DelimToken::Literal(current_lit));
    }
    Ok(tokens)
}

/// Pre-compiled delimiter token with literal bytes already encoded in the target encoding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompiledDelimToken {
    /// Pre-encoded byte sequence ready for direct bitstream matching.
    PreEncodedBytes(Vec<u8>),
    /// Character bytes matched through sub-byte character decoding.
    SubByteLiteral(Vec<u8>),
    /// Control / whitespace / character-ref token.
    Control(DelimToken),
}

/// Pre-compiled delimiter table eliminating repeated parsing and character encoding on probe paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledDelimiter {
    /// Compiled alternatives in order.
    pub alternatives: Vec<Vec<CompiledDelimToken>>,
    /// Direct byte sequence when this delimiter is a simple single-alternative UTF-8/ASCII literal.
    pub simple_ascii: Option<Vec<u8>>,
    /// Pre-encoded `%NL;` candidates when matching under multi-byte/non-standard encodings.
    pub nl_candidates: Option<Vec<Vec<u8>>>,
}

impl CompiledDelimiter {
    /// Compiles a DFDL delimiter specification for `encoding`.
    ///
    /// Returns `None` if `text` is empty or contains invalid entity syntax.
    #[must_use]
    pub fn compile(text: &str, encoding: &EncodingKind) -> Option<Self> {
        if text.is_empty() {
            return None;
        }
        if matches!(encoding, EncodingKind::Utf8 | EncodingKind::Ascii)
            && is_simple_ascii_delimiter(text)
        {
            let raw = text.as_bytes().to_vec();
            return Some(Self {
                simple_ascii: Some(raw.clone()),
                alternatives: alloc::vec![alloc::vec![CompiledDelimToken::PreEncodedBytes(raw)]],
                nl_candidates: None,
            });
        }

        let is_sub_byte = crate::encoding::encoding_char_bits(encoding).is_some();
        let is_utf8_or_ascii = matches!(encoding, EncodingKind::Utf8 | EncodingKind::Ascii);
        let is_standard_single_byte = matches!(
            encoding,
            EncodingKind::Utf8 | EncodingKind::Ascii | EncodingKind::Iso8859_1
        );

        let mut compiled_alts = Vec::new();
        let mut nl_candidates: Option<Vec<Vec<u8>>> = None;

        let compile_alt = |alt: &str,
                           nl_cands: &mut Option<Vec<Vec<u8>>>|
         -> Option<Vec<CompiledDelimToken>> {
            let tokens = parse_single_delim_tokens(alt).ok()?;
            let mut out = Vec::with_capacity(tokens.len());
            for tok in tokens {
                match tok {
                    DelimToken::Literal(expected_bytes) => {
                        if is_sub_byte {
                            out.push(CompiledDelimToken::SubByteLiteral(expected_bytes));
                        } else if !is_utf8_or_ascii {
                            let encoded = match core::str::from_utf8(&expected_bytes) {
                                Ok(s) => crate::encoding::encode_text_string(s, encoding),
                                Err(_) => expected_bytes,
                            };
                            out.push(CompiledDelimToken::PreEncodedBytes(encoded));
                        } else {
                            out.push(CompiledDelimToken::PreEncodedBytes(expected_bytes));
                        }
                    }
                    DelimToken::NL => {
                        if !is_standard_single_byte && nl_cands.is_none() {
                            let candidates = ["\r\n", "\n", "\r", "\u{0085}", "\u{2028}"];
                            let mut enc_cands = Vec::with_capacity(candidates.len());
                            for cand in candidates {
                                enc_cands.push(crate::encoding::encode_text_string(cand, encoding));
                            }
                            *nl_cands = Some(enc_cands);
                        }
                        out.push(CompiledDelimToken::Control(DelimToken::NL));
                    }
                    other => out.push(CompiledDelimToken::Control(other)),
                }
            }
            Some(out)
        };

        if !text
            .bytes()
            .any(|b| b == b' ' || b == b'\t' || b == b'\r' || b == b'\n')
        {
            compiled_alts.push(compile_alt(text, &mut nl_candidates)?);
        } else {
            let alts = split_delimiter_alternatives(text);
            if alts.is_empty() {
                return None;
            }
            for alt in &alts {
                compiled_alts.push(compile_alt(alt, &mut nl_candidates)?);
            }
        }

        Some(Self {
            alternatives: compiled_alts,
            simple_ascii: None,
            nl_candidates,
        })
    }
}
