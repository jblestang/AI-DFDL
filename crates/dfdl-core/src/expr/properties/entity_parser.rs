//! Canonical Pest-based tokenizer, delimiter-list splitter, and named-entity lookup
//! for DFDL character/byte entities and delimiter alternative specifications.
//!
//! # Architecture Role
//!
//! This module sits in the `no_std`-compatible core expression/property layer (using
//! `alloc::vec::Vec`) and provides the single shared lexical representation (`RawEntityToken`)
//! consumed by DFDL property decoding, delimiter alternative extraction, and string-literal
//! entity evaluation. By delegating tokenization to the PEG grammar in `dfdl_entities.pest`,
//! all callers agree on entity boundaries, escape precedence, and malformed-entity recovery.
//!
//! # Key Invariants
//!
//! - **Zero-copy tokenization**: All slice fields on `RawEntityToken<'a>` borrow directly from
//!   the caller's `&str` input without intermediate string allocation.
//! - **Standard vs. delimiter mode**: `parse_entity_tokens` uses `Rule::entity_string` (where
//!   `%,` is plain text and whitespace is literal), whereas `parse_delim_alt_tokens` uses
//!   `Rule::delim_entity_string` (where `%,` produces `RawEntityToken::EscapedComma`).
//! - **Whitespace protection inside entities**: `parse_delim_alternatives` and
//!   `first_delim_alternative` split on unescaped ASCII whitespace (` `, `\t`, `\r`, `\n`) while
//!   preserving whitespace enclosed inside `%...;` entity references (e.g. `%#x 20;`).
//! - **Non-failing tokenization**: Malformed numeric bodies (such as `%#x12G;`, `%#12a;`, or
//!   `%#r41Z;`) fall through in the grammar to `ident_body` and surface as
//!   `RawEntityToken::Named`, while an unclosed `%` produces `RawEntityToken::DanglingPercent`
//!   with its 0-based byte offset so callers can emit context-appropriate diagnostics.
//! - **Fast-path equivalence**: ASCII/percent-free inputs and common single-entity delimiter
//!   patterns bypass Pest parsing while remaining strictly equivalent to the PEG grammar.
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
use pest::Parser;

/// Private Pest-derived parser module generated from `expr/properties/dfdl_entities.pest`.
///
/// Isolated in a submodule with `#![allow(missing_docs)]` because `pest_derive::Parser`
/// generates a `Rule` enum whose variants do not carry rustdoc comments.
mod pest_grammar {
    #![allow(missing_docs)]
    use pest_derive::Parser;

    /// PEG parser generated from `dfdl_entities.pest` for DFDL entity strings and delimiter lists.
    #[derive(Parser)]
    #[grammar = "expr/properties/dfdl_entities.pest"]
    pub(super) struct EntityPestParser;
}

use pest_grammar::{EntityPestParser, Rule};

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
    /// (`Rule::delim_entity_string`) where unescaped commas can serve as list separators in
    /// higher-level property syntax.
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

/// Converts a single Pest AST `Pair<'a, Rule>` from `Rule::entity_string` or
/// `Rule::delim_entity_string` into a `RawEntityToken<'a>` and appends it to `out`.
///
/// # Arguments
///
/// * `pair` — Child pair yielded by iterating the root `entity_string` or `delim_entity_string`
///   parse tree.
/// * `out` — Destination token buffer preserving source order.
///
/// # Behavior
///
/// * `plain_text` and `delim_plain` emit `RawEntityToken::Plain`.
/// * `escaped_percent` (`%%`) and `escaped_comma` (`%,`) emit `EscapedPercent` and `EscapedComma`.
/// * `dangling_percent` captures the 0-based byte offset of the unclosed `%`.
/// * `entity_ref` inspects its single inner body rule (`raw_byte_body`, `hex_body`, `dec_body`,
///   or `ident_body`). Because `dfdl_entities.pest` constrains `raw_byte_body` to exactly two
///   hex digits (`#rXX`), `u8::from_str_radix` succeeds in normal operation, falling back to
///   `RawEntityToken::Named` defensively if parsing ever fails.
fn push_entity_pair<'a>(pair: pest::iterators::Pair<'a, Rule>, out: &mut Vec<RawEntityToken<'a>>) {
    match pair.as_rule() {
        // Literal text spans (both standard and delimiter-alternative plain rules).
        Rule::plain_text | Rule::delim_plain => {
            out.push(RawEntityToken::Plain(pair.as_str()));
        }
        // `%%` escape sequence.
        Rule::escaped_percent => {
            out.push(RawEntityToken::EscapedPercent);
        }
        // `%,` escape sequence (only reachable via `delim_entity_string`).
        Rule::escaped_comma => {
            out.push(RawEntityToken::EscapedComma);
        }
        // Standalone `%` with no matching valid `%...;` entity; record 0-based byte offset.
        Rule::dangling_percent => {
            out.push(RawEntityToken::DanglingPercent {
                offset: pair.as_span().start(),
            });
        }
        // `%...;` entity reference: unwrap the single `entity_body` inner pair.
        Rule::entity_ref => {
            let Some(body_pair) = pair.into_inner().next() else {
                return;
            };
            let body = body_pair.as_str();
            match body_pair.as_rule() {
                // `%#rXX;`: strip 2-byte `#r` prefix and decode two hex digits into a raw byte.
                Rule::raw_byte_body => {
                    let hex = body.get(2..).unwrap_or("");
                    if let Ok(byte) = u8::from_str_radix(hex, 16) {
                        out.push(RawEntityToken::RawByte {
                            byte,
                            raw_body: body,
                        });
                    } else {
                        // Defensive fallback if `hex` ever fails to parse as `u8`.
                        out.push(RawEntityToken::Named(body));
                    }
                }
                // `%#x...;` or `%#X...;`: preserve case flag and strip 2-byte prefix.
                Rule::hex_body => {
                    let uppercase_x = body.starts_with("#X");
                    let digits = body.get(2..).unwrap_or("");
                    out.push(RawEntityToken::HexChar {
                        digits,
                        raw_body: body,
                        uppercase_x,
                    });
                }
                // `%#d...;` or `%#...;`: track `#d` presence and strip 2-byte or 1-byte prefix.
                Rule::dec_body => {
                    let has_d_prefix = body.starts_with("#d");
                    let digits = if has_d_prefix {
                        body.get(2..).unwrap_or("")
                    } else {
                        body.get(1..).unwrap_or("")
                    };
                    out.push(RawEntityToken::DecChar {
                        digits,
                        raw_body: body,
                        has_d_prefix,
                    });
                }
                // Named entity or malformed numeric body that fell through `raw_byte`/`hex`/`dec`.
                Rule::ident_body => {
                    out.push(RawEntityToken::Named(body));
                }
                // Ignore any unexpected inner rule.
                _ => {}
            }
        }
        // Ignore silent/boundary rules such as `EOI`.
        _ => {}
    }
}

/// Tokenizes a standard DFDL entity-bearing string using the `entity_string` PEG rule.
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
/// when `input` is empty.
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
    let mut out = Vec::new();
    // Bound Pest input length and recursion/call budget (`AUD-F09`).
    const MAX_PEST_INPUT_BYTES: usize = 65_536;
    const PEST_CALL_LIMIT: usize = 100_000;
    if input.len() > MAX_PEST_INPUT_BYTES {
        return out;
    }
    pest::set_call_limit(core::num::NonZeroUsize::new(PEST_CALL_LIMIT));
    // Parse with the `entity_string` grammar (`SOI ~ entity_item* ~ EOI`).
    let Ok(mut pairs) = EntityPestParser::parse(Rule::entity_string, input) else {
        return out;
    };
    let Some(root) = pairs.next() else {
        return out;
    };
    // Convert each grammar item into its corresponding `RawEntityToken`.
    for item in root.into_inner() {
        push_entity_pair(item, &mut out);
    }
    out
}

/// Splits a whitespace-separated DFDL delimiter specification into individual alternative
/// slices using the `delim_list` PEG rule, preserving whitespace enclosed inside `%...;`
/// entity references.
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
/// when `input` is empty or whitespace-only.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Framing Delimiter Properties
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Whitespace-Separated Delimiter Alternatives
pub fn parse_delim_alternatives(input: &str) -> Vec<&str> {
    // Empty input has zero delimiter alternatives.
    if input.is_empty() {
        return Vec::new();
    }
    // Fast path: without ASCII whitespace, the entire non-empty input is a single alternative.
    if !input
        .bytes()
        .any(|b| b == b' ' || b == b'\t' || b == b'\r' || b == b'\n')
    {
        return alloc::vec![input];
    }
    let mut alts = Vec::new();
    // Parse with `delim_list` so `%...;` shields internal whitespace from splitting.
    const MAX_PEST_INPUT_BYTES: usize = 65_536;
    const PEST_CALL_LIMIT: usize = 100_000;
    if input.len() > MAX_PEST_INPUT_BYTES {
        return Vec::new();
    }
    pest::set_call_limit(core::num::NonZeroUsize::new(PEST_CALL_LIMIT));
    let Ok(mut pairs) = EntityPestParser::parse(Rule::delim_list, input) else {
        return alts;
    };
    let Some(root) = pairs.next() else {
        return alts;
    };
    // Collect each matched `delim_alt` span as a borrowed `&str`.
    for item in root.into_inner() {
        if item.as_rule() == Rule::delim_alt {
            alts.push(item.as_str());
        }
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
/// contains only ASCII whitespace. Falls back to `trimmed` if Pest ever fails to parse
/// `Rule::delim_list`.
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
    if !trimmed
        .bytes()
        .any(|b| b == b' ' || b == b'\t' || b == b'\r' || b == b'\n')
    {
        return trimmed;
    }
    // Run `delim_list` so `%...;` entities containing spaces (e.g. `%#x 20;`) stay intact.
    const MAX_PEST_INPUT_BYTES: usize = 65_536;
    const PEST_CALL_LIMIT: usize = 100_000;
    if trimmed.len() > MAX_PEST_INPUT_BYTES {
        return trimmed;
    }
    pest::set_call_limit(core::num::NonZeroUsize::new(PEST_CALL_LIMIT));
    let Ok(mut pairs) = EntityPestParser::parse(Rule::delim_list, trimmed) else {
        return trimmed;
    };
    let Some(root) = pairs.next() else {
        return trimmed;
    };
    // Return the first `delim_alt` span, or `""` if `trimmed` had no alternatives.
    root.into_inner()
        .find(|item| item.as_rule() == Rule::delim_alt)
        .map_or("", |item| item.as_str())
}

/// Tokenizes a single DFDL delimiter alternative using the `delim_entity_string` PEG rule.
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
/// vector when `input` is empty.
///
/// # Performance
///
/// Avoids invoking Pest when `input` contains no `%` or when `input` matches one of the 15
/// most frequent standard delimiter entity patterns (single-entity `%NL;`, `%CR;`, `%LF;`,
/// `%SP;`, `%HT;`, `%NUL;`, `%ES;`, `%WSP;`, `%WSP*;`, `%WSP+;`, `%NEL;`, `%LS;`, `%FF;`,
/// `%VT;`, and the two-entity `"%CR;%LF;"` sequence).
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
    let mut out = Vec::new();
    // General fallback: parse via `delim_entity_string` so `%,` and arbitrary sequences work.
    const MAX_PEST_INPUT_BYTES: usize = 65_536;
    const PEST_CALL_LIMIT: usize = 100_000;
    if input.len() > MAX_PEST_INPUT_BYTES {
        return Vec::new();
    }
    pest::set_call_limit(core::num::NonZeroUsize::new(PEST_CALL_LIMIT));
    let Ok(mut pairs) = EntityPestParser::parse(Rule::delim_entity_string, input) else {
        return out;
    };
    let Some(root) = pairs.next() else {
        return out;
    };
    // Emit each parsed item into `out`.
    for item in root.into_inner() {
        push_entity_pair(item, &mut out);
    }
    out
}

/// Unit tests verifying Pest entity tokenization, delimiter alternative splitting,
/// malformed-entity fallback, scalar decoding, and fast-path parity.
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies that `parse_entity_tokens` emits the expected token sequence for mixed plain
    /// text, `%%` escapes, named entities, hex/decimal character references, raw byte entities,
    /// and a trailing unclosed `%` with its exact 0-based byte offset.
    #[test]
    fn parses_standard_entities_and_escapes() {
        // Act: tokenize a string containing every `RawEntityToken` variant except `EscapedComma`.
        let toks = parse_entity_tokens("a%%b%SP;%#x0A;%#13;%#r41;%");
        // Assert: verify exact token variants, stripped slices, decoded byte 0x41, and offset 25.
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
        // Assert: `%#x 20;` keeps its internal space while outer spaces split 5 alternatives.
        assert_eq!(
            parse_delim_alternatives("%NL; %WSP*; %, ; %#x 20;"),
            alloc::vec!["%NL;", "%WSP*;", "%,", ";", "%#x 20;"]
        );
        // Assert: `%,` tokenizes as `EscapedComma` in delimiter alternative mode.
        assert_eq!(
            parse_delim_alt_tokens("%,%CR;"),
            alloc::vec![RawEntityToken::EscapedComma, RawEntityToken::Named("CR"),]
        );
        // Assert: literal spaces inside a single delimiter alternative stay inside `Plain`.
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
    /// `#12a`) do not fail parsing and instead fall through to `ident_body` as `Named` tokens.
    #[test]
    fn malformed_numeric_bodies_fall_through_to_named() {
        // Assert: invalid trailing digits cause each entity to match `ident_body` as `Named`.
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
        // Assert: lowercase `%#x41;` decodes to `'A'` regardless of `allow_d_prefix`.
        assert_eq!(
            RawEntityToken::HexChar {
                digits: "41",
                raw_body: "#x41",
                uppercase_x: false,
            }
            .decode_char(false),
            Some('A')
        );
        // Assert: `%#d66;` is rejected when `allow_d_prefix` is `false`.
        assert_eq!(
            RawEntityToken::DecChar {
                digits: "66",
                raw_body: "#d66",
                has_d_prefix: true,
            }
            .decode_char(false),
            None
        );
        // Assert: `%#d66;` decodes to `'B'` (ASCII 66) when `allow_d_prefix` is `true`.
        assert_eq!(
            RawEntityToken::DecChar {
                digits: "66",
                raw_body: "#d66",
                has_d_prefix: true,
            }
            .decode_char(true),
            Some('B')
        );
        // Assert: leading whitespace is trimmed and entity-internal whitespace is preserved.
        assert_eq!(first_delim_alternative("  %#x 20; , "), "%#x 20;");
        // Assert: `%%` followed by `%NL;` remains a single first alternative before `:`.
        assert_eq!(first_delim_alternative("%%%NL; :"), "%%%NL;");
    }

    /// Verifies that all 15 exact-match fast-path arms in `parse_delim_alt_tokens` produce
    /// identical token vectors to the full Pest `Rule::delim_entity_string` parser.
    #[test]
    fn fast_path_matches_standard_delimiter_entities() {
        // Iterate over every fast-path pattern defined in `parse_delim_alt_tokens`.
        for pat in [
            "%NL;", "%CR;", "%LF;", "%SP;", "%HT;", "%NUL;", "%ES;", "%WSP;", "%WSP*;", "%WSP+;",
            "%NEL;", "%LS;", "%FF;", "%VT;", "%CR;%LF;",
        ] {
            // Compute reference tokens directly via `EntityPestParser::parse`.
            let mut expected = Vec::new();
            if let Ok(mut pairs) = EntityPestParser::parse(Rule::delim_entity_string, pat) {
                if let Some(root) = pairs.next() {
                    for item in root.into_inner() {
                        push_entity_pair(item, &mut expected);
                    }
                }
            }
            // Assert: Pest produced a non-empty token list and matches the fast-path output.
            assert!(!expected.is_empty(), "pest failed for {pat}");
            assert_eq!(parse_delim_alt_tokens(pat), expected, "mismatch for {pat}");
        }
    }
}
