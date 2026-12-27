//! DFDL delimiter tokenization and pre-compiled matching tables (§12.3).
//!
//! Pre-tokenizes delimiter alternatives and pre-encodes literal and newline byte sequences
//! at schema compilation and delimiter-push time so parser and unparser hot paths perform
//! zero string splitting, entity decoding, or character-encoding allocations.
//!
//! # Architecture & Key Invariants
//! - Raw DFDL delimiter strings are split on unescaped whitespace into ordered alternatives
//!   via `split_delimiter_alternatives`.
//! - Each alternative is parsed into encoding-independent `DelimToken` elements via
//!   `parse_single_delim_tokens`, coalescing adjacent plain text, `%%`, `%,`, and standard
//!   single-character named entities into UTF-8 `DelimToken::Literal` chunks.
//! - `CompiledDelimiter::compile` specializes those tokens for a concrete `EncodingKind`:
//!   - `CompiledDelimiter::simple_ascii` is populated (`Some`) only for single-alternative,
//!     non-empty 7-bit ASCII literals under UTF-8 or ASCII encodings.
//!   - `CompiledDelimiter::nl_candidates` is populated (`Some`) only when `%NL;` appears
//!     under multi-byte, EBCDIC, or sub-byte encodings where newline matching uses
//!     pre-encoded candidate byte sequences.
//!   - Literal characters that cannot be represented in the target encoding compile to
//!     `CompiledDelimToken::Unmatchable` rather than failing compilation.
//!
//! # Normative References
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (DFDL String Literals and Entities)
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Properties for Delimiters)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Properties for Specifying Lengths and Delimiters)
//! - [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248) (DFDL Character Entities)

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::encoding::traits::Encoding;
use dfdl_core::encoding::EncodingKind;
use dfdl_types::error::{DFDLError, DFDLResult};

/// Returns `true` if `delimiter` is a non-empty literal ASCII delimiter with no
/// whitespace alternatives, backslash escapes, or DFDL `%` entities.
///
/// When this predicate holds under UTF-8 or ASCII encodings, the delimiter consists of
/// a single literal alternative whose UTF-8 bytes equal its encoded wire bytes, enabling
/// direct raw slice matching without tokenization or entity expansion.
///
/// # Arguments
/// - `delimiter`: Raw DFDL delimiter property string (e.g., `","`, `"|"`, `"::"`).
///
/// # Returns
/// `true` if `delimiter` is non-empty and every byte is 7-bit ASCII excluding `' '`,
/// `'\t'`, `'\r'`, `'\n'`, `'%'`, and `'\\'`; `false` otherwise.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
#[inline]
#[must_use]
pub fn is_simple_ascii_delimiter(delimiter: &str) -> bool {
    // Reject empty strings and inspect raw bytes; any non-ASCII or special delimiter syntax falls back to full compilation.
    !delimiter.is_empty()
        && delimiter.bytes().all(|b| {
            // Require 7-bit ASCII and exclude delimiter-list whitespace, DFDL '%' entities, and conservative '\\' escapes.
            b.is_ascii()
                && b != b' '
                && b != b'\t'
                && b != b'\r'
                && b != b'\n'
                && b != b'%'
                && b != b'\\'
        })
}

/// Encoding-independent token representing an element of a parsed DFDL delimiter alternative.
///
/// Produced by `parse_single_delim_tokens` prior to encoding specialization in
/// `CompiledDelimiter::compile`. Adjacent plain characters, escaped percents (`%%`),
/// escaped commas (`%,`), and standard single-character named entities (such as `%BEL;` or
/// `%DEL;`) are coalesced into `DelimToken::Literal` UTF-8 byte vectors, while character-class
/// entities, structural whitespace/newline entities, numeric character references, and raw-byte
/// entities retain dedicated variants so downstream matching can apply encoding-specific rules.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
/// - [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248)
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(clippy::upper_case_acronyms)]
pub enum DelimToken {
    /// Raw UTF-8 literal bytes coalesced from plain text, `%%`, `%,`, and standard named single-character entities.
    Literal(Vec<u8>),
    /// DFDL `%NL;` abstract new-line character-class entity (matches CRLF, LF, CR, NEL, or LS per encoding).
    NL,
    /// DFDL `%CR;` carriage-return entity (U+000D).
    CR,
    /// DFDL `%LF;` line-feed entity (U+000A).
    LF,
    /// DFDL `%NEL;` Unicode next-line entity (U+0085).
    NEL,
    /// DFDL `%LS;` Unicode line-separator entity (U+2028).
    LS,
    /// DFDL `%FF;` form-feed entity (U+000C).
    FF,
    /// DFDL `%VT;` vertical-tab entity (U+000B).
    VT,
    /// DFDL `%SP;` ASCII space entity (U+0020).
    SP,
    /// DFDL `%HT;` horizontal-tab entity (U+0009).
    HT,
    /// DFDL `%NUL;` NUL control character entity (U+0000).
    NUL,
    /// DFDL `%ES;` empty-string entity representing a zero-length match.
    ES,
    /// DFDL `%WSP;` single whitespace character-class entity.
    WSP,
    /// DFDL `%WSP*;` zero-or-more whitespace characters class entity.
    WSPStar,
    /// DFDL `%WSP+;` one-or-more whitespace characters class entity.
    WSPPlus,
    /// DFDL numeric character reference `%#x...;`, `%#...;`, or `%#d...;` storing the Unicode scalar value (`u32`).
    CharRef(u32),
    /// DFDL raw byte entity `%#rXX;` matching an exact `0x00..=0xFF` octet independently of character encoding.
    RawByte(u8),
}

/// Splits a whitespace-separated DFDL delimiter specification into individual alternatives.
///
/// Uses the DFDL entity grammar (`parse_delim_alternatives`) so spaces inside `%...;`
/// entity constructs are preserved while unescaped ASCII whitespace separates distinct
/// delimiter alternatives in schema-declared order.
///
/// # Arguments
/// - `s`: Raw DFDL delimiter property string (e.g., `", ; %NL;"`).
///
/// # Returns
/// Owned `Vec<String>` of individual delimiter alternatives; empty if `s` is empty or
/// contains only separator whitespace.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
#[must_use]
pub fn split_delimiter_alternatives(s: &str) -> Vec<String> {
    // Delegate to the Pest-backed delimiter list splitter and convert borrowed slices into owned strings.
    dfdl_core::properties::entity_parser::parse_delim_alternatives(s)
        .into_iter()
        .map(String::from)
        .collect()
}

/// Parses a single DFDL delimiter alternative into an ordered sequence of `DelimToken` values.
///
/// Adjacent plain text, `%%` escapes, `%,` escapes, and standard named single-character entities
/// (resolved via `lookup_named_single_char_entity`) are accumulated into a single UTF-8
/// `DelimToken::Literal` buffer and flushed whenever a structural, whitespace-class,
/// numeric character reference, or raw-byte token is encountered.
///
/// # Arguments
/// - `s`: A single delimiter alternative string (already split from any whitespace-separated list).
///
/// # Returns
/// `Ok(Vec<DelimToken>)` containing the tokenized sequence (empty if `s` is empty).
///
/// # Errors
/// Returns `DFDLErrorKind::SchemaDefinition` if `s` contains an out-of-range or malformed
/// numeric character reference, an unknown named entity, or an unescaped dangling `'%'`.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248)
pub fn parse_single_delim_tokens(s: &str) -> DFDLResult<Vec<DelimToken>> {
    use dfdl_core::properties::entity_parser::{
        lookup_named_single_char_entity, parse_delim_alt_tokens, RawEntityToken,
    };

    let mut tokens = Vec::new();
    let mut current_lit = Vec::new();
    // Flush accumulated literal UTF-8 bytes as one `DelimToken::Literal` before emitting a non-literal token.
    let flush_lit = |toks: &mut Vec<DelimToken>, lit: &mut Vec<u8>| {
        if !lit.is_empty() {
            toks.push(DelimToken::Literal(core::mem::take(lit)));
        }
    };

    for item in parse_delim_alt_tokens(s) {
        match item {
            // Plain text and single-byte escapes (`%%`, `%,`) extend the pending literal UTF-8 buffer.
            RawEntityToken::Plain(text) => current_lit.extend_from_slice(text.as_bytes()),
            RawEntityToken::EscapedPercent => current_lit.push(b'%'),
            RawEntityToken::EscapedComma => {
                return Err(DFDLError::sde_static(
                    dfdl_types::SdeKind::InvalidPropertyValue,
                    "Invalid DFDL entity '%,' in delimiter literal (use literal ',' or '%%')",
                ));
            }
            // Raw byte entities (`%#rXX;`) break any pending literal run so byte matching bypasses character encoding.
            RawEntityToken::RawByte { byte, .. } => {
                flush_lit(&mut tokens, &mut current_lit);
                tokens.push(DelimToken::RawByte(byte));
            }
            // Numeric character references (`%#x...;`, `%#...;`) decode to a Unicode scalar (`allow_d_prefix = false` per DFDL §6.3.1).
            tok @ (RawEntityToken::HexChar { .. } | RawEntityToken::DecChar { .. }) => {
                if let Some(ch) = tok.decode_char(false) {
                    flush_lit(&mut tokens, &mut current_lit);
                    tokens.push(DelimToken::CharRef(ch as u32));
                } else {
                    // Reject invalid code points (e.g., surrogates, overflow, or uppercase `%#X...;`).
                    return Err(DFDLError::sde_static(
                        dfdl_types::SdeKind::InvalidEscapeScheme,
                        "Invalid DFDL entity reference or unescaped '%' character",
                    ));
                }
            }
            RawEntityToken::Named(name) => {
                // Map structural, whitespace-class, and empty-string entities to dedicated control tokens.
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
                    // Coalesce remaining standard named single-character entities (e.g. `%BEL;`, `%DEL;`, `%NBSP;`) as UTF-8.
                    let mut buf = [0u8; 4];
                    current_lit.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                } else {
                    // Reject unrecognized `%NAME;` entities per DFDL schema definition rules.
                    return Err(DFDLError::sde_static(
                        dfdl_types::SdeKind::InvalidEscapeScheme,
                        "Invalid DFDL entity reference or unescaped '%' character",
                    ));
                }
            }
            // Any bare `%` not followed by `%`, `,`, or a valid `;`-terminated entity is a schema error.
            RawEntityToken::DanglingPercent { .. } => {
                return Err(DFDLError::sde_static(
                    dfdl_types::SdeKind::InvalidEscapeScheme,
                    "Invalid DFDL entity reference or unescaped '%' character",
                ));
            }
        }
    }
    // Flush any trailing literal bytes after the final entity token.
    flush_lit(&mut tokens, &mut current_lit);
    Ok(tokens)
}

/// Encoding-specialized delimiter token ready for runtime bitstream matching.
///
/// Produced by `CompiledDelimiter::compile` from `DelimToken` values for a specific
/// `EncodingKind` so hot-path delimiter probes avoid re-encoding literal strings or
/// checking character-set mappability on every byte/bit position.
///
/// # Normative References
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompiledDelimToken {
    /// Pre-encoded byte sequence in the target byte-aligned encoding, ready for direct byte comparison.
    PreEncodedBytes(Vec<u8>),
    /// UTF-8 literal bytes matched via character decoding under sub-byte/bit-packed encodings (`encoding_char_bits().is_some()`).
    SubByteLiteral(Vec<u8>),
    /// Structural, whitespace-class, numeric character-ref, or raw-byte `DelimToken` evaluated dynamically by the scanner.
    Control(DelimToken),
    /// Sentinel for a literal containing at least one character unmappable in the target non-UTF-8 encoding; never matches input.
    Unmatchable,
}

/// Pre-compiled delimiter table eliminating repeated parsing and character encoding on probe paths.
///
/// Attached to `InScopeDelimiter::compiled` when a delimiter is pushed onto the active
/// delimiter stack or resolved from a schema property.
///
/// # Normative References
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledDelimiter {
    /// Compiled token sequences for each whitespace-separated delimiter alternative, in schema order.
    pub alternatives: Vec<Vec<CompiledDelimToken>>,
    /// Direct raw byte sequence when `alternatives` is a single simple 7-bit ASCII literal under UTF-8 or ASCII.
    pub simple_ascii: Option<Vec<u8>>,
    /// Pre-encoded `%NL;` candidate byte sequences (`"\r\n"`, `"\n"`, `"\r"`, `"\u{0085}"`, `"\u{2028}"` as representable) for non-standard encodings.
    pub nl_candidates: Option<Vec<Vec<u8>>>,
}

impl CompiledDelimiter {
    /// Compiles a DFDL delimiter specification for `encoding`.
    ///
    /// Performs fast-path recognition for simple ASCII literals (under UTF-8/ASCII) and
    /// standalone `"%NL;"` (under standard single-byte-compatible encodings), and otherwise
    /// Compiles a DFDL delimiter specification strictly, propagating invalid entity syntax (`SF-09`).
    ///
    /// Returns `Ok(None)` only for empty or whitespace-only specifications.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
    pub fn try_compile(text: &str, encoding: &EncodingKind) -> DFDLResult<Option<Self>> {
        if text.is_empty() {
            return Ok(None);
        }
        if matches!(encoding, EncodingKind::Utf8 | EncodingKind::Ascii)
            && is_simple_ascii_delimiter(text)
        {
            let raw = text.as_bytes().to_vec();
            return Ok(Some(Self {
                simple_ascii: Some(raw.clone()),
                alternatives: alloc::vec![alloc::vec![CompiledDelimToken::PreEncodedBytes(raw)]],
                nl_candidates: None,
            }));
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
            return Ok(Some(Self {
                simple_ascii: None,
                alternatives: alloc::vec![alloc::vec![CompiledDelimToken::Control(DelimToken::NL)]],
                nl_candidates: None,
            }));
        }

        let is_sub_byte = dfdl_core::encoding::encoding_char_bits(encoding).is_some();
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
         -> DFDLResult<Vec<CompiledDelimToken>> {
            let tokens = parse_single_delim_tokens(alt)?;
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
                                    let encoded =
                                        dfdl_core::encoding::try_encode_text_string(s, encoding)?;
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
                                if encoding.find_unmappable_char(cand).is_none() {
                                    enc_cands.push(dfdl_core::encoding::try_encode_text_string(
                                        cand, encoding,
                                    )?);
                                }
                            }
                            *nl_cands = Some(enc_cands);
                        }
                        out.push(CompiledDelimToken::Control(DelimToken::NL));
                    }
                    other => out.push(CompiledDelimToken::Control(other)),
                }
            }
            Ok(out)
        };

        if !text
            .bytes()
            .any(|b| b == b' ' || b == b'\t' || b == b'\r' || b == b'\n')
        {
            compiled_alts.push(compile_alt(text, &mut nl_candidates)?);
        } else {
            let alts = split_delimiter_alternatives(text);
            if alts.is_empty() {
                return Ok(None);
            }
            for alt in &alts {
                compiled_alts.push(compile_alt(alt, &mut nl_candidates)?);
            }
        }

        Ok(Some(Self {
            alternatives: compiled_alts,
            simple_ascii: None,
            nl_candidates,
        }))
    }

    /// Compiles a DFDL delimiter specification for `encoding`, returning `None` on empty or
    /// invalid syntax. Prefer [`Self::try_compile`] whenever errors must be propagated.
    #[must_use]
    pub fn compile(text: &str, encoding: &EncodingKind) -> Option<Self> {
        Self::try_compile(text, encoding).ok().flatten()
    }
}

/// Returns the first delimiter alternative from a DFDL delimiter or literal list specification.
///
/// Unparsing and canonical nil/delimiter emission use the first declared alternative when a
/// schema property specifies a whitespace-separated list of candidate strings.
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
    let Ok(tokens) = parse_single_delim_tokens(tok) else {
        return false;
    };
    !tokens.is_empty()
        && tokens
            .iter()
            .all(|t| matches!(t, DelimToken::ES | DelimToken::WSPStar))
}

/// Segment of a decoded unparse delimiter alternative.
pub enum UnparseDelimPiece {
    /// Decoded Unicode text run to be encoded in the term's effective character encoding.
    Text(String),
    /// Single raw byte from a `%#rXX;` entity emitted directly regardless of character encoding.
    RawByte(u8),
}

/// Returns `true` when delimiter alternative `alt` contains an unescaped `%#rXX;` raw-byte entity.
///
/// Performs a quick substring guard on `"%#r"` before invoking [`decode_unparse_delimiter_pieces`],
/// ensuring escaped sequences like `%%#r0A;` return `false`.
///
/// # Arguments
///
/// - `alt`: Single delimiter alternative string.
///
/// # Returns
///
/// `true` if at least one [`UnparseDelimPiece::RawByte`] token is present.
#[inline]
#[must_use]
pub fn delimiter_has_raw_byte_entity(alt: &str) -> bool {
    // Fast rejection when the `%#r` prefix cannot appear anywhere in `alt`.
    if !alt.contains("%#r") {
        return false;
    }
    // Parse entities properly so escaped `%%#rXX;` does not falsely report a raw byte.
    decode_unparse_delimiter_pieces(alt, "\n")
        .into_iter()
        .any(|p| matches!(p, UnparseDelimPiece::RawByte(_)))
}

/// Returns `true` when `s` contains an unescaped `%NL;` entity (`%%` escapes literal `%`).
///
/// Used when compiling static delimiters, stop values, and nil values to decide whether
/// `%NL;` expansion depends on runtime `dfdl:outputNewLine`.
///
/// # Arguments
///
/// - `s`: Single delimiter/literal alternative string.
///
/// # Returns
///
/// `true` if an unescaped `%NL;` entity sequence is present anywhere in `s`, `false` otherwise.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) — `%%` escape and `%NL;` entity syntax
#[must_use]
pub fn contains_unescaped_nl_entity(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0;
    // Scan UTF-8 bytes left-to-right because `%` (`0x25`) cannot appear inside multi-byte sequences.
    while i < bytes.len() {
        if bytes.get(i) == Some(&b'%') {
            // Skip escaped literal `%%` pairs so `%%NL;` is not treated as an `%NL;` entity.
            if bytes.get(i.saturating_add(1)) == Some(&b'%') {
                i = i.saturating_add(2);
                continue;
            }
            if s.get(i..).is_some_and(|rest| rest.starts_with("%NL;")) {
                return true;
            }
        }
        i = i.saturating_add(1);
    }
    false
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

/// Compares two strings for equality using full Unicode case folding.
#[inline]
pub fn eq_unicode_ignore_case(a: &str, b: &str) -> bool {
    if a.is_ascii() && b.is_ascii() {
        a.eq_ignore_ascii_case(b)
    } else {
        a.chars()
            .flat_map(char::to_lowercase)
            .eq(b.chars().flat_map(char::to_lowercase))
    }
}
