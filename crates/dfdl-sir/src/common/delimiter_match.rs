//! Pure DFDL delimiter alternative selection and unparse piece decoding.
//!
//! Runtime delimiter string/token matchers live in `dfdl_kernel::shared::delimiters`.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

/// Returns the first delimiter alternative from a DFDL delimiter or literal list specification.
#[inline]
pub fn first_delimiter_alternative(s: &str) -> &str {
    dfdl_core::properties::entity_parser::first_delim_alternative(s)
}

/// Returns `true` when a single delimiter alternative can match zero characters (`%ES;` or `%WSP*;`).
#[inline]
pub fn delim_token_matches_empty(tok: &str) -> bool {
    if tok.is_empty() || tok == "%ES;" || tok == "%WSP*;" {
        return true;
    }
    let Ok(tokens) = super::delimiter::parse_single_delim_tokens(tok) else {
        return false;
    };
    !tokens.is_empty()
        && tokens
            .iter()
            .all(|t| matches!(t, super::delimiter::DelimToken::ES | super::delimiter::DelimToken::WSPStar))
}

/// Segment of a decoded unparse delimiter alternative.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnparseDelimPiece {
    /// Decoded Unicode text run to be encoded in the term's effective character encoding.
    Text(String),
    /// Single raw byte from a `%#rXX;` entity emitted directly regardless of character encoding.
    RawByte(u8),
}

/// Decodes DFDL character and raw-byte (`%#rXX;`) entities in a delimiter string for unparsing.
pub fn decode_unparse_delimiter_pieces(val: &str, output_new_line: &str) -> Vec<UnparseDelimPiece> {
    use dfdl_core::properties::entity_parser::{parse_delim_alt_tokens, RawEntityToken};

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
