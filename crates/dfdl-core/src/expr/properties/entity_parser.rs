//! Canonical Pest-based tokenizer and named-entity lookup for DFDL character/byte entities
//! and delimiter alternative specifications (DFDL 1.0 §6.3.1, Appendix C, §12.2).
//!
//! Normative reference: [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072), [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149), [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248).

extern crate alloc;

use alloc::vec::Vec;
use pest::Parser;

mod pest_grammar {
    #![allow(missing_docs)]
    use pest_derive::Parser;

    #[derive(Parser)]
    #[grammar = "expr/properties/dfdl_entities.pest"]
    pub(super) struct EntityPestParser;
}

use pest_grammar::{EntityPestParser, Rule};

/// Token produced by parsing a DFDL entity-bearing string or delimiter alternative.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RawEntityToken<'a> {
    /// Literal unescaped text segment.
    Plain(&'a str),
    /// Escaped percent (`%%`).
    EscapedPercent,
    /// Escaped comma (`%,`, delimiter alternative mode only).
    EscapedComma,
    /// Named or unrecognized entity (`%NAME;`, e.g. `"SP"`, `"NL"`, `"WSP*"`, `"ES"`).
    Named(&'a str),
    /// Hexadecimal character reference (`%#x...;` or `%#X...;`).
    HexChar {
        /// Hex digits slice without `#x` / `#X`.
        digits: &'a str,
        /// Raw entity body including `#x` / `#X`.
        raw_body: &'a str,
        /// Whether `#X` was uppercase.
        uppercase_x: bool,
    },
    /// Decimal character reference (`%#...;` or `%#d...;`).
    DecChar {
        /// Decimal digits slice without `#` / `#d`.
        digits: &'a str,
        /// Raw entity body including `#` / `#d`.
        raw_body: &'a str,
        /// Whether `#d` prefix was present.
        has_d_prefix: bool,
    },
    /// Raw byte entity (`%#rXX;`).
    RawByte {
        /// Decoded byte value.
        byte: u8,
        /// Raw entity body (`"#rXX"`).
        raw_body: &'a str,
    },
    /// Unescaped `%` without a valid closing `;` entity.
    DanglingPercent {
        /// Byte offset of `%` within the input slice.
        offset: usize,
    },
}

impl<'a> RawEntityToken<'a> {
    /// Decodes a single Unicode scalar value for `HexChar` (`%#x...;`),
    /// `DecChar` (`%#...;` and optionally `%#d...;` when `allow_d_prefix` is true),
    /// or single-character `Named` entities.
    #[inline]
    pub(crate) fn decode_char(&self, allow_d_prefix: bool) -> Option<char> {
        match *self {
            Self::HexChar {
                digits,
                uppercase_x: false,
                ..
            } => u32::from_str_radix(digits, 16)
                .ok()
                .and_then(char::from_u32),
            Self::DecChar {
                digits,
                has_d_prefix,
                ..
            } if allow_d_prefix || !has_d_prefix => digits
                .parse::<u32>()
                .ok()
                .and_then(char::from_u32),
            Self::Named(name) => lookup_named_single_char_entity(name),
            _ => None,
        }
    }
}

/// Looks up the single Unicode scalar character for any of the 37 standard named DFDL
/// single-character entities (DFDL §6.3.1 / Appendix C).
///
/// Does not match multi-character / empty / character-class entities (`ES`, `NL`, `WSP`, `WSP*`, `WSP+`).
#[inline]
pub(crate) fn lookup_named_single_char_entity(name: &str) -> Option<char> {
    Some(match name {
        "SP" => ' ',
        "HT" => '\t',
        "LF" => '\n',
        "CR" => '\r',
        "NUL" => '\0',
        "DEL" => '\x7F',
        "LS" => '\u{2028}',
        "NEL" => '\u{0085}',
        "NBSP" => '\u{00A0}',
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
        _ => return None,
    })
}

fn push_entity_pair<'a>(pair: pest::iterators::Pair<'a, Rule>, out: &mut Vec<RawEntityToken<'a>>) {
    match pair.as_rule() {
        Rule::plain_text | Rule::delim_plain => {
            out.push(RawEntityToken::Plain(pair.as_str()));
        }
        Rule::escaped_percent => {
            out.push(RawEntityToken::EscapedPercent);
        }
        Rule::escaped_comma => {
            out.push(RawEntityToken::EscapedComma);
        }
        Rule::dangling_percent => {
            out.push(RawEntityToken::DanglingPercent {
                offset: pair.as_span().start(),
            });
        }
        Rule::entity_ref => {
            let Some(body_pair) = pair.into_inner().next() else {
                return;
            };
            let body = body_pair.as_str();
            match body_pair.as_rule() {
                Rule::raw_byte_body => {
                    let hex = body.get(2..).unwrap_or("");
                    if let Ok(byte) = u8::from_str_radix(hex, 16) {
                        out.push(RawEntityToken::RawByte {
                            byte,
                            raw_body: body,
                        });
                    } else {
                        out.push(RawEntityToken::Named(body));
                    }
                }
                Rule::hex_body => {
                    let uppercase_x = body.starts_with("#X");
                    let digits = body.get(2..).unwrap_or("");
                    out.push(RawEntityToken::HexChar {
                        digits,
                        raw_body: body,
                        uppercase_x,
                    });
                }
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
                Rule::ident_body => {
                    out.push(RawEntityToken::Named(body));
                }
                _ => {}
            }
        }
        _ => {}
    }
}

/// Tokenizes a standard DFDL entity-bearing string (`entity_string` grammar).
pub(crate) fn parse_entity_tokens(input: &str) -> Vec<RawEntityToken<'_>> {
    if !input.contains('%') {
        return if input.is_empty() {
            Vec::new()
        } else {
            alloc::vec![RawEntityToken::Plain(input)]
        };
    }
    let mut out = Vec::new();
    let Ok(mut pairs) = EntityPestParser::parse(Rule::entity_string, input) else {
        return out;
    };
    let Some(root) = pairs.next() else {
        return out;
    };
    for item in root.into_inner() {
        push_entity_pair(item, &mut out);
    }
    out
}

/// Splits a whitespace-separated DFDL delimiter specification into individual alternatives (§12.3),
/// preserving whitespace enclosed inside `%...;` entity references.
pub(crate) fn parse_delim_alternatives(input: &str) -> Vec<&str> {
    if input.is_empty() {
        return Vec::new();
    }
    if !input
        .bytes()
        .any(|b| b == b' ' || b == b'\t' || b == b'\r' || b == b'\n')
    {
        return alloc::vec![input];
    }
    let mut alts = Vec::new();
    let Ok(mut pairs) = EntityPestParser::parse(Rule::delim_list, input) else {
        return alts;
    };
    let Some(root) = pairs.next() else {
        return alts;
    };
    for item in root.into_inner() {
        if item.as_rule() == Rule::delim_alt {
            alts.push(item.as_str());
        }
    }
    alts
}

/// Returns the first whitespace-separated delimiter alternative from `input` via `dfdl_entities.pest`,
/// preserving any whitespace enclosed inside `%...;` entity references.
pub(crate) fn first_delim_alternative(input: &str) -> &str {
    let trimmed = input.trim_start();
    if trimmed.is_empty() {
        return "";
    }
    if !trimmed
        .bytes()
        .any(|b| b == b' ' || b == b'\t' || b == b'\r' || b == b'\n')
    {
        return trimmed;
    }
    let Ok(mut pairs) = EntityPestParser::parse(Rule::delim_list, trimmed) else {
        return trimmed;
    };
    let Some(root) = pairs.next() else {
        return trimmed;
    };
    root.into_inner()
        .find(|item| item.as_rule() == Rule::delim_alt)
        .map_or("", |item| item.as_str())
}

/// Tokenizes a single DFDL delimiter alternative (`delim_entity_string` grammar, including `%,` and literal whitespace).
pub(crate) fn parse_delim_alt_tokens(input: &str) -> Vec<RawEntityToken<'_>> {
    if !input.contains('%') {
        return if input.is_empty() {
            Vec::new()
        } else {
            alloc::vec![RawEntityToken::Plain(input)]
        };
    }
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
    let Ok(mut pairs) = EntityPestParser::parse(Rule::delim_entity_string, input) else {
        return out;
    };
    let Some(root) = pairs.next() else {
        return out;
    };
    for item in root.into_inner() {
        push_entity_pair(item, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn splits_delimiter_alternatives_preserving_entity_whitespace() {
        assert_eq!(
            parse_delim_alternatives("%NL; %WSP*; %, ; %#x 20;"),
            alloc::vec!["%NL;", "%WSP*;", "%,", ";", "%#x 20;"]
        );
        assert_eq!(
            parse_delim_alt_tokens("%,%CR;"),
            alloc::vec![
                RawEntityToken::EscapedComma,
                RawEntityToken::Named("CR"),
            ]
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

    #[test]
    fn fast_path_matches_standard_delimiter_entities() {
        for pat in [
            "%NL;", "%CR;", "%LF;", "%SP;", "%HT;", "%NUL;", "%ES;", "%WSP;", "%WSP*;", "%WSP+;",
            "%NEL;", "%LS;", "%FF;", "%VT;", "%CR;%LF;",
        ] {
            let mut expected = Vec::new();
            if let Ok(mut pairs) = EntityPestParser::parse(Rule::delim_entity_string, pat) {
                if let Some(root) = pairs.next() {
                    for item in root.into_inner() {
                        push_entity_pair(item, &mut expected);
                    }
                }
            }
            assert!(!expected.is_empty(), "pest failed for {pat}");
            assert_eq!(parse_delim_alt_tokens(pat), expected, "mismatch for {pat}");
        }
    }
}
