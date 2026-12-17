//! DFDL delimiter tokenization and pre-compiled matching tables (§12.3).
//!
//! Pre-tokenizes delimiter alternatives and pre-encodes literal and newline byte sequences
//! at schema compilation / delimiter push time so parser hot paths perform zero string
//! splitting, entity decoding, or character encoding allocations.
//!
//! Normative reference: [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072), [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149), [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::encoding::traits::Encoding;
use crate::encoding::EncodingKind;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};

/// Returns `true` if `delimiter` is a non-empty literal ASCII delimiter with no
/// whitespace alternatives or DFDL `%` entities.
#[inline]
#[must_use]
pub fn is_simple_ascii_delimiter(delimiter: &str) -> bool {
    !delimiter.is_empty()
        && delimiter.bytes().all(|b| {
            b.is_ascii()
                && b != b' '
                && b != b'\t'
                && b != b'\r'
                && b != b'\n'
                && b != b'%'
                && b != b'\\'
        })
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
    /// DFDL numeric character reference `%#x...;` or `%#...;`.
    CharRef(u32),
    /// DFDL raw byte entity `%#rXX;` (encoding-independent raw byte match).
    RawByte(u8),
}

/// Splits a whitespace-separated DFDL delimiter specification into individual alternatives (§12.3).
#[must_use]
pub fn split_delimiter_alternatives(s: &str) -> Vec<String> {
    crate::expr::properties::entity_parser::parse_delim_alternatives(s)
        .into_iter()
        .map(String::from)
        .collect()
}

/// Parses a single DFDL delimiter alternative into a sequence of [`DelimToken`] values (§6.3.1).
pub fn parse_single_delim_tokens(s: &str) -> DFDLResult<Vec<DelimToken>> {
    use crate::expr::properties::entity_parser::{
        RawEntityToken, lookup_named_single_char_entity, parse_delim_alt_tokens,
    };

    let mut tokens = Vec::new();
    let mut current_lit = Vec::new();
    let flush_lit = |toks: &mut Vec<DelimToken>, lit: &mut Vec<u8>| {
        if !lit.is_empty() {
            toks.push(DelimToken::Literal(core::mem::take(lit)));
        }
    };

    for item in parse_delim_alt_tokens(s) {
        match item {
            RawEntityToken::Plain(text) => current_lit.extend_from_slice(text.as_bytes()),
            RawEntityToken::EscapedPercent => current_lit.push(b'%'),
            RawEntityToken::EscapedComma => current_lit.push(b','),
            RawEntityToken::RawByte { byte, .. } => {
                flush_lit(&mut tokens, &mut current_lit);
                tokens.push(DelimToken::RawByte(byte));
            }
            tok @ (RawEntityToken::HexChar { .. } | RawEntityToken::DecChar { .. }) => {
                if let Some(ch) = tok.decode_char(true) {
                    flush_lit(&mut tokens, &mut current_lit);
                    tokens.push(DelimToken::CharRef(ch as u32));
                } else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Invalid DFDL entity reference or unescaped '%' character",
                    ));
                }
            }
            RawEntityToken::Named(name) => {
                let special = match name {
                    "NL" => Some(DelimToken::NL),
                    "CR" => Some(DelimToken::CR),
                    "LF" => Some(DelimToken::LF),
                    "NEL" => Some(DelimToken::NEL),
                    "LS" => Some(DelimToken::LS),
                    "FF" => Some(DelimToken::FF),
                    "VT" => Some(DelimToken::VT),
                    "SP" => Some(DelimToken::SP),
                    "HT" => Some(DelimToken::HT),
                    "NUL" => Some(DelimToken::NUL),
                    "ES" => Some(DelimToken::ES),
                    "WSP*" => Some(DelimToken::WSPStar),
                    "WSP+" => Some(DelimToken::WSPPlus),
                    "WSP" => Some(DelimToken::WSP),
                    _ => None,
                };
                if let Some(tok) = special {
                    flush_lit(&mut tokens, &mut current_lit);
                    tokens.push(tok);
                } else if let Some(ch) = lookup_named_single_char_entity(name) {
                    let mut buf = [0u8; 4];
                    current_lit.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                } else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Invalid DFDL entity reference or unescaped '%' character",
                    ));
                }
            }
            RawEntityToken::DanglingPercent { .. } => {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Invalid DFDL entity reference or unescaped '%' character",
                ));
            }
        }
    }
    flush_lit(&mut tokens, &mut current_lit);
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
    /// Literal delimiter token containing characters unmappable in the target non-UTF-8 encoding.
    Unmatchable,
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
        if text == "%NL;"
            && matches!(
                encoding,
                EncodingKind::Utf8
                    | EncodingKind::Ascii
                    | EncodingKind::Iso8859_1
                    | EncodingKind::Cp1252
            )
        {
            return Some(Self {
                simple_ascii: None,
                alternatives: alloc::vec![alloc::vec![CompiledDelimToken::Control(DelimToken::NL)]],
                nl_candidates: None,
            });
        }

        let is_sub_byte = crate::encoding::encoding_char_bits(encoding).is_some();
        let is_utf8_or_ascii = matches!(encoding, EncodingKind::Utf8 | EncodingKind::Ascii);
        let is_standard_single_byte = matches!(
            encoding,
            EncodingKind::Utf8
                | EncodingKind::Ascii
                | EncodingKind::Iso8859_1
                | EncodingKind::Cp1252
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
                        } else if !matches!(encoding, EncodingKind::Utf8) {
                            match core::str::from_utf8(&expected_bytes) {
                                Ok(s) if encoding.find_unmappable_char(s).is_some() => {
                                    out.push(CompiledDelimToken::Unmatchable);
                                }
                                Ok(s) if !is_utf8_or_ascii => {
                                    let encoded = crate::encoding::encode_text_string(s, encoding);
                                    out.push(CompiledDelimToken::PreEncodedBytes(encoded));
                                }
                                _ => {
                                    out.push(CompiledDelimToken::PreEncodedBytes(expected_bytes));
                                }
                            }
                        } else {
                            out.push(CompiledDelimToken::PreEncodedBytes(expected_bytes));
                        }
                    }
                    DelimToken::NL => {
                        if !is_standard_single_byte && nl_cands.is_none() {
                            let candidates = ["\r\n", "\n", "\r", "\u{0085}", "\u{2028}"];
                            let mut enc_cands = Vec::with_capacity(candidates.len());
                            for cand in candidates {
                                // Skip newlines unrepresentable in the target charset (e.g. U+2028 in EBCDIC).
                                if encoding.find_unmappable_char(cand).is_none() {
                                    enc_cands.push(crate::encoding::encode_text_string(cand, encoding));
                                }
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
