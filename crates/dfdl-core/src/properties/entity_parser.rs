//! Canonical zero-copy scanner, delimiter-list splitter, and named-entity lookup
//! for DFDL character/byte entities and delimiter alternative specifications.
//!
//! # Architecture Role
//!
//! This module sits in the `no_std`-compatible core property layer (using `alloc::vec::Vec`)
//! and provides the single shared lexical representation (`RawEntityToken`) consumed by DFDL
//! property decoding, delimiter alternative extraction, and string-literal entity evaluation.
//! A single deterministic O(n) byte scanner replaces the former `dfdl_entities.pest` PEG grammar,
//! eliminating any dependency on `pest` / `pest_derive` in `properties` and `--no-default-features`
//! builds while preserving identical token boundaries, escape precedence, and malformed-entity
//! fallback semantics.
//!
//! # Key Invariants
//!
//! - **Zero-copy tokenization**: All slice fields on `RawEntityToken<'a>` borrow directly from
//!   the caller's `&str` input without intermediate string allocation.
//! - **Standard vs. delimiter mode**: `parse_entity_tokens` treats `%,` as plain text and keeps
//!   whitespace literal, whereas `parse_delim_alt_tokens` emits `RawEntityToken::EscapedComma`.
//! - **Whitespace protection inside entities**: `parse_delim_alternatives` and
//!   `first_delim_alternative` split on unescaped ASCII whitespace (` `, `\t`, `\r`, `\n`) while
//!   preserving whitespace enclosed inside `%...;` entity references (e.g. `%#x 20;`).
//! - **Non-failing tokenization**: Malformed numeric bodies (such as `%#x12G;`, `%#12a;`, or
//!   `%#r41Z;`) fall through to `RawEntityToken::Named`, while an unclosed `%` produces
//!   `RawEntityToken::DanglingPercent` with its 0-based byte offset.
//! - **Bounded input (`AUD-F09`)**: Inputs exceeding `MAX_ENTITY_INPUT_BYTES` (65 536 bytes)
//!   return empty vectors (or `trimmed` in `first_delim_alternative`) cleanly without panicking.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) — Syntax of DFDL String Literals
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — DFDL Character Entities
//! - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) — DFDL Character Classes
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Framing Properties
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Delimiters
//! - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) — DFDL Expression Language
//! - [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248) — DFDL Character Entities Table
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) — XML Character References (`&#...;` / `&#x...;`)

extern crate alloc;

use alloc::vec::Vec;

/// Maximum input byte length accepted by entity and delimiter scanners (`AUD-F09`).
const MAX_ENTITY_INPUT_BYTES: usize = 65_536;

/// Zero-copy lexical token produced by parsing a DFDL entity-bearing string or
/// delimiter alternative.
///
/// Lifetime `'a` borrows directly from the input `&str` passed to `parse_entity_tokens`
/// or `parse_delim_alt_tokens`.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — DFDL Character Entities
/// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) — DFDL Character Classes
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Delimiters (`%,` escape)
/// - [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248) — DFDL Character Entities
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RawEntityToken<'a> {
    /// Literal unescaped text segment containing no `%` characters.
    Plain(&'a str),
    /// Escaped literal percent sign (`%%`), representing a single `%` character.
    EscapedPercent,
    /// Escaped literal comma (`%,`), recognized only in delimiter alternative mode
    /// where unescaped commas can serve as list separators in higher-level property syntax.
    EscapedComma,
    /// Named entity, character-class entity, unrecognized identifier, or malformed numeric/raw-byte
    /// entity body enclosed in `%...;` (for example `"SP"`, `"NL"`, `"WSP*"`, `"ES"`, or `"#x12G"`).
    ///
    /// Note that the outer `%` and `;` delimiters are stripped from the borrowed slice.
    Named(&'a str),
    /// Hexadecimal Unicode character reference (`%#x...;` or `%#X...;`).
    HexChar {
        /// Hexadecimal digit slice with the `#x` or `#X` prefix removed (at least one ASCII hex digit).
        digits: &'a str,
        /// Raw entity body slice between `%` and `;`, including the `#x` or `#X` prefix.
        raw_body: &'a str,
        /// `true` when the entity used an uppercase `#X` prefix; `false` when it used `#x`.
        uppercase_x: bool,
    },
    /// Decimal Unicode character reference (`%#...;` or `%#d...;`).
    DecChar {
        /// Decimal digit slice with the `#` or `#d` prefix removed (at least one ASCII decimal digit).
        digits: &'a str,
        /// Raw entity body slice between `%` and `;`, including the `#` or `#d` prefix.
        raw_body: &'a str,
        /// `true` when the `#d` prefix was present; `false` for bare `#` numeric references.
        has_d_prefix: bool,
    },
    /// Raw single-byte entity (`%#rXX;`) representing an unencoded byte in `[0x00..=0xFF]`.
    RawByte {
        /// Decoded 8-bit unsigned byte value parsed from the two hex digits after `#r`.
        byte: u8,
        /// Raw entity body slice between `%` and `;` (e.g. `"#r41"`).
        raw_body: &'a str,
    },
    /// Unescaped `%` character without a valid closing `;` entity terminator.
    DanglingPercent {
        /// 0-based byte offset of the `%` character within the tokenized input `&str`.
        offset: usize,
    },
}

impl<'a> RawEntityToken<'a> {
    /// Decodes this token into a single Unicode scalar value (`char`) when applicable.
    ///
    /// # Arguments
    ///
    /// * `allow_d_prefix` — Controls whether `DecChar` tokens with a `#d` prefix (`%#d...;`)
    ///   are accepted. When `false`, only bare `#` decimal references (`%#...;`) decode.
    ///
    /// # Returns
    ///
    /// * `Some(char)` for lowercase `#x` `HexChar` tokens with a valid Unicode scalar value,
    ///   allowed `DecChar` tokens with a valid Unicode scalar value, and the 37 standard
    ///   single-character `Named` entities resolved by `lookup_named_single_char_entity`.
    /// * `None` for uppercase `#X` `HexChar` tokens, disallowed `#d` `DecChar` tokens, numeric
    ///   code points outside valid Unicode scalar range (including surrogates or `u32` overflow),
    ///   multi-character/character-class/empty `Named` entities (`NL`, `ES`, `WSP`, `WSP*`,
    ///   `WSP+`), `Plain`, `EscapedPercent`, `EscapedComma`, `RawByte`, and `DanglingPercent`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — Numeric and Named Character Entities
    /// - [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248) — DFDL Character Entities Table
    #[inline]
    pub fn decode_char(&self, allow_d_prefix: bool) -> Option<char> {
        match *self {
            // Only lowercase `%#x...;` is decoded here; `#X` is intentionally rejected by callers
            // that require canonical lowercase hex character references.
            Self::HexChar {
                digits,
                uppercase_x: false,
                ..
            } => u32::from_str_radix(digits, 16)
                .ok()
                .and_then(char::from_u32),
            // Enforce caller policy on `%#d...;` before parsing decimal code point digits.
            Self::DecChar {
                digits,
                has_d_prefix,
                ..
            } if allow_d_prefix || !has_d_prefix => {
                digits.parse::<u32>().ok().and_then(char::from_u32)
            }
            // Delegate single-character named entities (SP, HT, LF, CR, etc.) to the table.
            Self::Named(name) => lookup_named_single_char_entity(name),
            // Escapes, raw bytes, plain slices, multi-char/class entities, and dangling `%`
            // do not represent a single decoded Unicode scalar via this helper.
            _ => None,
        }
    }
}

/// Looks up the single Unicode scalar character for any of the 37 standard named DFDL
/// single-character entities.
///
/// # Arguments
///
/// * `name` — Entity identifier without surrounding `%` and `;` (case-sensitive, e.g. `"SP"`).
///
/// # Returns
///
/// * `Some(char)` for the 37 single-character ASCII/Unicode control and whitespace entities
///   defined by DFDL 1.0.
/// * `None` for unrecognized names as well as multi-character, empty, or character-class
///   entities (`ES`, `NL`, `WSP`, `WSP*`, `WSP+`), which require context-specific handling by
///   callers rather than collapsing to a single `char`.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — DFDL Character Entities
/// - [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248) — DFDL Character Entities Table
#[inline]
pub fn lookup_named_single_char_entity(name: &str) -> Option<char> {
    Some(match name {
        // Common ASCII whitespace, line terminators, and NUL/DEL controls.
        "SP" => ' ',
        "HT" => '\t',
        "LF" => '\n',
        "CR" => '\r',
        "NUL" => '\0',
        "DEL" => '\x7F',
        // Unicode line separator (U+2028), next line (U+0085), and non-breaking space (U+00A0).
        "LS" => '\u{2028}',
        "NEL" => '\u{0085}',
        "NBSP" => '\u{00A0}',
        // Remaining C0 ASCII control characters (0x01..=0x1F) by standard mnemonic.
        "ESC" => '\x1B',
        "BEL" => '\x07',
        "BS" => '\x08',
        "FF" => '\x0C',
        "VT" => '\x0B',
        "CAN" => '\x18',
        "ACK" => '\x06',
        "NAK" => '\x15',
        "ENQ" => '\x05',
        "EOT" => '\x04',
        "ETX" => '\x03',
        "STX" => '\x02',
        "SOH" => '\x01',
        "SO" => '\x0E',
        "SI" => '\x0F',
        "SYN" => '\x16',
        "ETB" => '\x17',
        "EM" => '\x19',
        "SUB" => '\x1A',
        "FS" => '\x1C',
        "GS" => '\x1D',
        "RS" => '\x1E',
        "US" => '\x1F',
        "DLE" => '\x10',
        "DC1" => '\x11',
        "DC2" => '\x12',
        "DC3" => '\x13',
        "DC4" => '\x14',
        // Unrecognized or non-single-character entity (e.g. NL, ES, WSP, WSP*, WSP+).
        _ => return None,
    })
}

/// Returns `true` if `b` is an ASCII whitespace separator in DFDL delimiter lists (§12.3).
#[inline]
const fn is_ascii_delim_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}

/// Finds the byte index of the closing `;` of a `%...;` entity starting after `%`.
///
/// Stops and returns `None` if another `%` or end-of-slice is reached before `;`.
/// Safe on arbitrary UTF-8 because `%` (0x25) and `;` (0x3B) are single-byte ASCII delimiters
/// that can never appear inside a multi-byte UTF-8 sequence.
#[inline]
fn find_entity_end(bytes: &[u8], start_after_percent: usize) -> Option<usize> {
    let mut j = start_after_percent;
    while let Some(&b) = bytes.get(j) {
        if b == b';' {
            return Some(j);
        }
        if b == b'%' {
            return None;
        }
        j = j.saturating_add(1);
    }
    None
}

/// Classifies the slice between `%` and `;` into a typed `RawEntityToken`, matching the exact
/// precedence order of the former `dfdl_entities.pest` grammar:
/// 1. `raw_byte_body`: `#r` followed by exactly 2 ASCII hex digits.
/// 2. `hex_body`: `#x` or `#X` followed by 1+ ASCII hex digits.
/// 3. `dec_body`: `#d` or `#` followed by 1+ ASCII decimal digits.
/// 4. `ident_body`: everything else (including empty `""` for `%;` and malformed numeric bodies).
#[inline]
fn classify_entity_body(body: &str) -> RawEntityToken<'_> {
    // 1. Raw single-byte entity: `%#rXX;`.
    if body.len() == 4 {
        if let Some(hex) = body.strip_prefix("#r") {
            if hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                if let Ok(byte) = u8::from_str_radix(hex, 16) {
                    return RawEntityToken::RawByte {
                        byte,
                        raw_body: body,
                    };
                }
            }
        }
    }
    // 2. Hexadecimal character reference: `%#x...;` or `%#X...;`.
    if let Some(digits) = body.strip_prefix("#x") {
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return RawEntityToken::HexChar {
                digits,
                raw_body: body,
                uppercase_x: false,
            };
        }
    } else if let Some(digits) = body.strip_prefix("#X") {
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return RawEntityToken::HexChar {
                digits,
                raw_body: body,
                uppercase_x: true,
            };
        }
    }
    // 3. Decimal character reference: `%#d...;` or `%#...;`.
    if let Some(digits) = body.strip_prefix("#d") {
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            return RawEntityToken::DecChar {
                digits,
                raw_body: body,
                has_d_prefix: true,
            };
        }
    } else if let Some(digits) = body.strip_prefix('#') {
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            return RawEntityToken::DecChar {
                digits,
                raw_body: body,
                has_d_prefix: false,
            };
        }
    }
    // 4. Fallback: named entity, character class, empty body (`%;`), or malformed numeric body.
    RawEntityToken::Named(body)
}

/// Deterministic O(n) zero-copy scanner converting a DFDL entity string into `RawEntityToken`s.
///
/// Mirrors the exact precedence rules of `entity_string` (`allow_escaped_comma = false`) and
/// `delim_entity_string` (`allow_escaped_comma = true`): `%%`, optional `%,`, `%...;`,
/// dangling `%`, and maximal runs of plain text.
fn scan_entity_tokens(input: &str, allow_escaped_comma: bool) -> Vec<RawEntityToken<'_>> {
    if input.len() > MAX_ENTITY_INPUT_BYTES {
        return Vec::new();
    }
    let bytes = input.as_bytes();
    let mut out = Vec::new();
    let mut i: usize = 0;

    while let Some(&b) = bytes.get(i) {
        if b == b'%' {
            let next_idx = i.saturating_add(1);
            let next = bytes.get(next_idx).copied();
            // Priority 1: `%%` escaped literal percent.
            if next == Some(b'%') {
                out.push(RawEntityToken::EscapedPercent);
                i = i.saturating_add(2);
                continue;
            }
            // Priority 2: `%,` escaped comma (delimiter alternative mode only).
            if allow_escaped_comma && next == Some(b',') {
                out.push(RawEntityToken::EscapedComma);
                i = i.saturating_add(2);
                continue;
            }
            // Priority 3: `%body;` entity reference (must terminate before next `%` or EOF).
            if let Some(semi) = find_entity_end(bytes, next_idx) {
                let body = input.get(next_idx..semi).unwrap_or("");
                out.push(classify_entity_body(body));
                i = semi.saturating_add(1);
                continue;
            }
            // Priority 4: dangling unclosed `%`.
            out.push(RawEntityToken::DanglingPercent { offset: i });
            i = next_idx;
        } else {
            // Maximal run of non-`%` bytes forms a single borrowed `Plain` slice.
            let mut end = i.saturating_add(1);
            while let Some(&nb) = bytes.get(end) {
                if nb == b'%' {
                    break;
                }
                end = end.saturating_add(1);
            }
            out.push(RawEntityToken::Plain(input.get(i..end).unwrap_or("")));
            i = end;
        }
    }
    out
}

/// Scans forward from `start` to the end of the current delimiter alternative, stopping at
/// the first unshielded ASCII delimiter whitespace byte or EOF.
///
/// Escapes (`%%`, `%,`) and closed `%...;` entity bodies shield enclosed whitespace (e.g.
/// `%#x 20;`) from splitting the alternative.
#[inline]
fn scan_delim_alt_end(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    while let Some(&b) = bytes.get(i) {
        if b == b'%' {
            let next_idx = i.saturating_add(1);
            if matches!(bytes.get(next_idx), Some(b'%' | b',')) {
                i = i.saturating_add(2);
            } else if let Some(semi) = find_entity_end(bytes, next_idx) {
                i = semi.saturating_add(1);
            } else {
                i = next_idx;
            }
        } else if is_ascii_delim_ws(b) {
            break;
        } else {
            i = i.saturating_add(1);
        }
    }
    i
}

/// Tokenizes a standard DFDL entity-bearing string.
///
/// Unlike `parse_delim_alt_tokens`, `%,` is treated as literal plain text (`Plain`) and
/// ASCII whitespace outside `%...;` is preserved verbatim inside `Plain` tokens.
///
/// # Arguments
///
/// * `input` — Raw DFDL string literal or expression string value to tokenize.
///
/// # Returns
///
/// Ordered `Vec<RawEntityToken<'_>>` covering the full `input` slice. Returns an empty vector
/// when `input` is empty or exceeds `MAX_ENTITY_INPUT_BYTES`.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — DFDL Character Entities
/// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) — `fn:decodeDFDLEntities` String Handling
pub fn parse_entity_tokens(input: &str) -> Vec<RawEntityToken<'_>> {
    // Fast path: strings without `%` contain no escapes or entities at all.
    if !input.contains('%') {
        return if input.is_empty() {
            Vec::new()
        } else {
            alloc::vec![RawEntityToken::Plain(input)]
        };
    }
    scan_entity_tokens(input, false)
}

/// Splits a whitespace-separated DFDL delimiter specification into individual alternative
/// slices, preserving whitespace enclosed inside `%...;` entity references.
///
/// # Arguments
///
/// * `input` — Raw DFDL delimiter property value (e.g. `dfdl:initiator`, `dfdl:terminator`,
///   or `dfdl:separator` containing one or more whitespace-separated alternatives).
///
/// # Returns
///
/// `Vec<&str>` of non-empty delimiter alternative slices in source order, with surrounding
/// and separating ASCII whitespace (` `, `\t`, `\r`, `\n`) stripped. Returns an empty vector
/// when `input` is empty, whitespace-only, or exceeds `MAX_ENTITY_INPUT_BYTES`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Framing Delimiter Properties
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Whitespace-Separated Delimiter Alternatives
pub fn parse_delim_alternatives(input: &str) -> Vec<&str> {
    if input.is_empty() {
        return Vec::new();
    }
    // Fast path: without ASCII whitespace, the entire non-empty input is a single alternative.
    if !input.bytes().any(is_ascii_delim_ws) {
        return alloc::vec![input];
    }
    if input.len() > MAX_ENTITY_INPUT_BYTES {
        return Vec::new();
    }
    let bytes = input.as_bytes();
    let mut alts = Vec::new();
    let mut i: usize = 0;

    while i < bytes.len() {
        // Skip separating ASCII whitespace between alternatives.
        while bytes.get(i).is_some_and(|&b| is_ascii_delim_ws(b)) {
            i = i.saturating_add(1);
        }
        if i >= bytes.len() {
            break;
        }
        let end = scan_delim_alt_end(bytes, i);
        if let Some(alt) = input.get(i..end) {
            if !alt.is_empty() {
                alts.push(alt);
            }
        }
        i = end;
    }
    alts
}

/// Returns the first whitespace-separated delimiter alternative from `input` without
/// allocating a `Vec<&str>`, preserving any whitespace enclosed inside `%...;` entity
/// references.
///
/// # Arguments
///
/// * `input` — Raw DFDL delimiter property value.
///
/// # Returns
///
/// Borrowed slice of the first delimiter alternative, or `""` when `input` is empty or
/// contains only ASCII whitespace. Returns `trimmed` unchanged if `trimmed` exceeds
/// `MAX_ENTITY_INPUT_BYTES`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Delimiter Alternative Lists
pub fn first_delim_alternative(input: &str) -> &str {
    // Strip leading whitespace so the first alternative begins at byte 0 of `trimmed`.
    let trimmed = input.trim_start();
    if trimmed.is_empty() {
        return "";
    }
    // Fast path: if no ASCII whitespace remains, `trimmed` is the sole alternative.
    if !trimmed.bytes().any(is_ascii_delim_ws) {
        return trimmed;
    }
    if trimmed.len() > MAX_ENTITY_INPUT_BYTES {
        return trimmed;
    }
    let end = scan_delim_alt_end(trimmed.as_bytes(), 0);
    trimmed.get(..end).unwrap_or(trimmed)
}

/// Tokenizes a single DFDL delimiter alternative.
///
/// Unlike `parse_entity_tokens`, this recognizes `%,` as `RawEntityToken::EscapedComma` in
/// addition to `%%`, named/numeric/raw-byte entities, dangling `%`, and literal plain text.
///
/// # Arguments
///
/// * `input` — Single delimiter alternative slice (typically produced by
///   `parse_delim_alternatives` or `first_delim_alternative`).
///
/// # Returns
///
/// Ordered `Vec<RawEntityToken<'_>>` representing the tokens in `input`. Returns an empty
/// vector when `input` is empty or exceeds `MAX_ENTITY_INPUT_BYTES`.
///
/// # Performance
///
/// Avoids scanning when `input` contains no `%` or when `input` matches one of the 15
/// most frequent standard delimiter entity patterns (`%NL;`, `%CR;`, `%LF;`, `%SP;`, `%HT;`,
/// `%NUL;`, `%ES;`, `%WSP;`, `%WSP*;`, `%WSP+;`, `%NEL;`, `%LS;`, `%FF;`, `%VT;`, `"%CR;%LF;"`).
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — DFDL Character Entities
/// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) — DFDL Character Classes (`WSP`, `WSP*`, `WSP+`)
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Delimiters (`%,` escape)
pub fn parse_delim_alt_tokens(input: &str) -> Vec<RawEntityToken<'_>> {
    // Fast path 1: inputs without `%` have no entities or escapes.
    if !input.contains('%') {
        return if input.is_empty() {
            Vec::new()
        } else {
            alloc::vec![RawEntityToken::Plain(input)]
        };
    }
    // Fast path 2: exact match for the 15 most common standard delimiter entity strings.
    match input {
        "%NL;" => return alloc::vec![RawEntityToken::Named("NL")],
        "%CR;" => return alloc::vec![RawEntityToken::Named("CR")],
        "%LF;" => return alloc::vec![RawEntityToken::Named("LF")],
        "%SP;" => return alloc::vec![RawEntityToken::Named("SP")],
        "%HT;" => return alloc::vec![RawEntityToken::Named("HT")],
        "%NUL;" => return alloc::vec![RawEntityToken::Named("NUL")],
        "%ES;" => return alloc::vec![RawEntityToken::Named("ES")],
        "%WSP;" => return alloc::vec![RawEntityToken::Named("WSP")],
        "%WSP*;" => return alloc::vec![RawEntityToken::Named("WSP*")],
        "%WSP+;" => return alloc::vec![RawEntityToken::Named("WSP+")],
        "%NEL;" => return alloc::vec![RawEntityToken::Named("NEL")],
        "%LS;" => return alloc::vec![RawEntityToken::Named("LS")],
        "%FF;" => return alloc::vec![RawEntityToken::Named("FF")],
        "%VT;" => return alloc::vec![RawEntityToken::Named("VT")],
        "%CR;%LF;" => {
            return alloc::vec![RawEntityToken::Named("CR"), RawEntityToken::Named("LF")];
        }
        _ => {}
    }
    scan_entity_tokens(input, true)
}

/// Returns `true` when a single delimiter alternative can match zero characters (`%ES;` or `%WSP*;`).
#[inline]
pub(crate) fn is_empty_matching_delim_token(tok: &str) -> bool {
    if tok.is_empty() || tok == "%ES;" || tok == "%WSP*;" {
        return true;
    }
    let tokens = parse_delim_alt_tokens(tok);
    !tokens.is_empty()
        && tokens
            .iter()
            .all(|t| matches!(t, RawEntityToken::Named("ES" | "WSP*")))
}

/// Unit tests verifying zero-copy entity scanning, delimiter alternative splitting,
/// malformed-entity fallback, scalar decoding, fast-path parity, and edge cases.
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies that `parse_entity_tokens` emits the expected token sequence for mixed plain
    /// text, `%%` escapes, named entities, hex/decimal character references, raw byte entities,
    /// and a trailing unclosed `%` with its exact 0-based byte offset.
    #[test]
    fn parses_standard_entities_and_escapes() {
        let toks = parse_entity_tokens("a%%b%SP;%#x0A;%#13;%#r41;%");
        assert_eq!(
            toks,
            alloc::vec![
                RawEntityToken::Plain("a"),
                RawEntityToken::EscapedPercent,
                RawEntityToken::Plain("b"),
                RawEntityToken::Named("SP"),
                RawEntityToken::HexChar {
                    digits: "0A",
                    raw_body: "#x0A",
                    uppercase_x: false,
                },
                RawEntityToken::DecChar {
                    digits: "13",
                    raw_body: "#13",
                    has_d_prefix: false,
                },
                RawEntityToken::RawByte {
                    byte: 0x41,
                    raw_body: "#r41",
                },
                RawEntityToken::DanglingPercent { offset: 25 },
            ]
        );
    }

    /// Verifies that `parse_delim_alternatives` splits on unescaped whitespace while preserving
    /// spaces inside `%#x 20;`, and that `parse_delim_alt_tokens` recognizes `%,` alongside
    /// plain text (including embedded spaces) and named entities.
    #[test]
    fn splits_delimiter_alternatives_preserving_entity_whitespace() {
        assert_eq!(
            parse_delim_alternatives("%NL; %WSP*; %, ; %#x 20;"),
            alloc::vec!["%NL;", "%WSP*;", "%,", ";", "%#x 20;"]
        );
        assert_eq!(
            parse_delim_alt_tokens("%,%CR;"),
            alloc::vec![RawEntityToken::EscapedComma, RawEntityToken::Named("CR"),]
        );
        assert_eq!(
            parse_delim_alt_tokens("a b%,%CR;"),
            alloc::vec![
                RawEntityToken::Plain("a b"),
                RawEntityToken::EscapedComma,
                RawEntityToken::Named("CR"),
            ]
        );
    }

    /// Verifies that malformed raw-byte, hex, and decimal entity bodies (`#r41Z`, `#x12G`,
    /// `#12a`) do not fail parsing and instead fall through as `Named` tokens.
    #[test]
    fn malformed_numeric_bodies_fall_through_to_named() {
        assert_eq!(
            parse_entity_tokens("%#r41Z;%#x12G;%#12a;"),
            alloc::vec![
                RawEntityToken::Named("#r41Z"),
                RawEntityToken::Named("#x12G"),
                RawEntityToken::Named("#12a"),
            ]
        );
    }

    /// Verifies `RawEntityToken::decode_char` for hex and `#d`-prefixed decimal tokens under
    /// both `allow_d_prefix = false` and `true`, plus `first_delim_alternative` edge cases.
    #[test]
    fn decodes_chars_and_extracts_first_delimiter_alternative() {
        assert_eq!(
            RawEntityToken::HexChar {
                digits: "41",
                raw_body: "#x41",
                uppercase_x: false,
            }
            .decode_char(false),
            Some('A')
        );
        assert_eq!(
            RawEntityToken::DecChar {
                digits: "66",
                raw_body: "#d66",
                has_d_prefix: true,
            }
            .decode_char(false),
            None
        );
        assert_eq!(
            RawEntityToken::DecChar {
                digits: "66",
                raw_body: "#d66",
                has_d_prefix: true,
            }
            .decode_char(true),
            Some('B')
        );
        assert_eq!(first_delim_alternative("  %#x 20; , "), "%#x 20;");
        assert_eq!(first_delim_alternative("%%%NL; :"), "%%%NL;");
    }

    /// Verifies that all 15 exact-match fast-path arms in `parse_delim_alt_tokens` produce
    /// identical token vectors to the general `scan_entity_tokens` scanner.
    #[test]
    fn fast_path_matches_standard_delimiter_entities() {
        for pat in [
            "%NL;", "%CR;", "%LF;", "%SP;", "%HT;", "%NUL;", "%ES;", "%WSP;", "%WSP*;", "%WSP+;",
            "%NEL;", "%LS;", "%FF;", "%VT;", "%CR;%LF;",
        ] {
            let expected = scan_entity_tokens(pat, true);
            assert!(!expected.is_empty(), "scanner returned empty for {pat}");
            assert_eq!(parse_delim_alt_tokens(pat), expected, "mismatch for {pat}");
        }
    }

    /// Verifies edge-case parity with the former `dfdl_entities.pest` PEG priority rules:
    /// empty `%;`, dangling `%` before a valid entity, `%%;`, `%,;` mode distinction,
    /// uppercase `#X`, `#d` prefix, raw bytes (`%#rFF;`, `%#r0;`), UTF-8 text, and multi-whitespace
    /// delimiter lists.
    #[test]
    fn scanner_edge_cases_and_peg_parity() {
        // Empty entity body `%;` -> Named("").
        assert_eq!(
            parse_entity_tokens("%;"),
            alloc::vec![RawEntityToken::Named("")]
        );
        // `%` followed by non-`;` text and another `%SP;` -> DanglingPercent(0), Plain, Named.
        assert_eq!(
            parse_entity_tokens("%foo%SP;"),
            alloc::vec![
                RawEntityToken::DanglingPercent { offset: 0 },
                RawEntityToken::Plain("foo"),
                RawEntityToken::Named("SP"),
            ]
        );
        // `%%;` consumes `%%` as EscapedPercent leaving literal `;`.
        assert_eq!(
            parse_entity_tokens("%%;"),
            alloc::vec![RawEntityToken::EscapedPercent, RawEntityToken::Plain(";")]
        );
        // `%,;` in standard mode parses as Named(","), vs EscapedComma + Plain(";") in delim mode.
        assert_eq!(
            parse_entity_tokens("%,;"),
            alloc::vec![RawEntityToken::Named(",")]
        );
        assert_eq!(
            parse_delim_alt_tokens("%,;"),
            alloc::vec![RawEntityToken::EscapedComma, RawEntityToken::Plain(";")]
        );
        // Uppercase `#X`, `#d`, valid raw byte `#rFF`, and 1-digit malformed raw byte `#r0`.
        assert_eq!(
            parse_entity_tokens("%#X41;%#d65;%#rFF;%#r0;"),
            alloc::vec![
                RawEntityToken::HexChar {
                    digits: "41",
                    raw_body: "#X41",
                    uppercase_x: true,
                },
                RawEntityToken::DecChar {
                    digits: "65",
                    raw_body: "#d65",
                    has_d_prefix: true,
                },
                RawEntityToken::RawByte {
                    byte: 0xFF,
                    raw_body: "#rFF",
                },
                RawEntityToken::Named("#r0"),
            ]
        );
        // Multi-byte UTF-8 inside plain text and entity bodies preserves offsets cleanly.
        assert_eq!(
            parse_entity_tokens("é%α;%"),
            alloc::vec![
                RawEntityToken::Plain("é"),
                RawEntityToken::Named("α"),
                RawEntityToken::DanglingPercent { offset: 6 },
            ]
        );
        // Multi-whitespace delimiter list with leading/trailing tabs/newlines and shielded space.
        assert_eq!(
            parse_delim_alternatives("\t\r\n %SP; \t %#x\t20;\r\n%,\n"),
            alloc::vec!["%SP;", "%#x\t20;", "%,"]
        );
        assert!(parse_delim_alternatives("  \t\r\n  ").is_empty());
        assert_eq!(first_delim_alternative("  \t\r\n  "), "");
        assert!(is_empty_matching_delim_token("%ES;%WSP*;"));
        assert!(!is_empty_matching_delim_token("%SP;"));
    }
}
