//! Escape sequence, backreference, quoted-literal, and Unicode property parsing for DFDL Section 19 regexes.
//!
//! Normative reference: [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229), [XML Schema 1.0 Regular Expressions](https://www.w3.org/TR/xmlschema-2/#regexs).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use regex_syntax::hir::ClassUnicode;

use super::Parser;
use crate::ast::{AnchorKind, AstNode, Flags};
use crate::error::{RegexError, RegexWarning};
use crate::unicode::{
    case_fold_class, horizontal_space, perl_digit, perl_space, perl_word, resolve_unicode_property,
    vertical_space,
};

impl<'a> Parser<'a> {
    /// Parses an escape sequence outside character classes (`[...]`).
    pub(super) fn parse_escape_atom(&mut self, flags: Flags) -> Result<AstNode, RegexError> {
        let esc_offset = self.pos;
        let _ = self.next_char(); // consume '\'
        let Some(ch) = self.peek_char() else {
            return Err(RegexError::syntax(
                format!("Trailing backslash near index {esc_offset}"),
                Some(esc_offset),
            ));
        };

        if ch == 'Q' {
            return Ok(self.parse_quoted_literal_atom(flags));
        }
        if matches!(ch, 'N' | 'X' | 'U') {
            return Err(RegexError::disallowed(
                format!(
                    "Escape '\\{ch}' near index {esc_offset} is disallowed by DFDL Section 19 Table 68"
                ),
                esc_offset,
            ));
        }

        if let Some(anchor) = self.try_parse_escape_anchor(ch) {
            return Ok(AstNode::Anchor(anchor));
        }
        if ('1'..='9').contains(&ch) {
            return self.parse_numeric_backref(ch, esc_offset, flags);
        }
        if ch == 'k' {
            return self.parse_named_backref(esc_offset, flags);
        }
        if let Some(mut cls) = self.try_parse_escape_class(esc_offset, ch)? {
            if flags.case_insensitive {
                case_fold_class(&mut cls)?;
            }
            return Ok(AstNode::Class(cls));
        }

        let decoded = self.parse_single_char_escape_after_backslash(esc_offset)?;
        Ok(AstNode::Literal {
            ch: decoded,
            case_insensitive: flags.case_insensitive,
        })
    }

    fn parse_quoted_literal_atom(&mut self, flags: Flags) -> AstNode {
        let _ = self.next_char();
        let quoted = self.read_quoted_literal();
        if quoted.is_empty() {
            return AstNode::Empty;
        }
        let nodes: Vec<AstNode> = quoted
            .into_iter()
            .map(|c| AstNode::Literal {
                ch: c,
                case_insensitive: flags.case_insensitive,
            })
            .collect();
        if nodes.len() == 1 {
            nodes.into_iter().next().unwrap_or(AstNode::Empty)
        } else {
            AstNode::Concat(nodes)
        }
    }

    fn try_parse_escape_anchor(&mut self, ch: char) -> Option<AnchorKind> {
        let anchor = match ch {
            'A' => AnchorKind::StartOfInput,
            'z' => AnchorKind::EndOfInput,
            'Z' => AnchorKind::EndOfInputLine,
            'G' => AnchorKind::EndOfPrevMatch,
            'b' => AnchorKind::WordBoundary,
            'B' => AnchorKind::NonWordBoundary,
            _ => return None,
        };
        let _ = self.next_char();
        Some(anchor)
    }

    fn parse_numeric_backref(
        &mut self,
        first_digit: char,
        esc_offset: usize,
        flags: Flags,
    ) -> Result<AstNode, RegexError> {
        let _ = self.next_char();
        let mut idx = first_digit.to_digit(10).unwrap_or(1) as usize;
        while let Some(next_d) = self.peek_char() {
            let Some(d) = next_d.to_digit(10) else {
                break;
            };
            let Some(candidate) = idx.checked_mul(10).and_then(|v| v.checked_add(d as usize))
            else {
                break;
            };
            if candidate <= self.capture_count {
                idx = candidate;
                let _ = self.next_char();
            } else {
                break;
            }
        }
        if idx > self.capture_count {
            return Err(RegexError::backreference(
                format!(
                    "Backreference '\\{idx}' refers to nonexistent capture group near index {esc_offset}"
                ),
                Some(esc_offset),
            ));
        }
        Ok(AstNode::Backref {
            index: idx,
            case_insensitive: flags.case_insensitive,
        })
    }

    fn parse_named_backref(
        &mut self,
        esc_offset: usize,
        flags: Flags,
    ) -> Result<AstNode, RegexError> {
        let _ = self.next_char();
        if self.next_char() != Some('<') {
            return Err(RegexError::syntax(
                format!("Malformed named backreference '\\k' near index {esc_offset}"),
                Some(esc_offset),
            ));
        }
        let name = self.read_group_name(esc_offset)?;
        Ok(AstNode::NamedBackref {
            name,
            case_insensitive: flags.case_insensitive,
            offset: esc_offset,
        })
    }

    /// Attempts to parse a class-yielding escape (`\d`, `\w`, `\s`, `\h`, `\v`, `\p{...}`, `\P{...}`).
    /// Assumes `\` has already been consumed and `ch` is peeked.
    pub(super) fn try_parse_escape_class(
        &mut self,
        esc_offset: usize,
        ch: char,
    ) -> Result<Option<ClassUnicode>, RegexError> {
        let cls = match ch {
            'd' => {
                let _ = self.next_char();
                perl_digit()
            }
            'D' => {
                let _ = self.next_char();
                let mut c = perl_digit();
                c.negate();
                c
            }
            's' => {
                let _ = self.next_char();
                perl_space()
            }
            'S' => {
                let _ = self.next_char();
                let mut c = perl_space();
                c.negate();
                c
            }
            'w' => {
                let _ = self.next_char();
                self.warnings.push(RegexWarning::WordClassPortability {
                    offset: esc_offset,
                });
                perl_word()
            }
            'W' => {
                let _ = self.next_char();
                self.warnings.push(RegexWarning::WordClassPortability {
                    offset: esc_offset,
                });
                let mut c = perl_word();
                c.negate();
                c
            }
            'h' => {
                let _ = self.next_char();
                horizontal_space()
            }
            'H' => {
                let _ = self.next_char();
                let mut c = horizontal_space();
                c.negate();
                c
            }
            'v' => {
                let _ = self.next_char();
                vertical_space()
            }
            'V' => {
                let _ = self.next_char();
                let mut c = vertical_space();
                c.negate();
                c
            }
            'p' | 'P' => {
                let negated = ch == 'P';
                let _ = self.next_char();
                let prop_name = self.parse_unicode_property_name(ch, esc_offset)?;
                resolve_unicode_property(&prop_name, negated, esc_offset)?
            }
            _ => return Ok(None),
        };
        Ok(Some(cls))
    }

    fn parse_unicode_property_name(
        &mut self,
        ch: char,
        esc_offset: usize,
    ) -> Result<String, RegexError> {
        if self.peek_char() == Some('{') {
            let _ = self.next_char();
            let mut name = String::new();
            loop {
                let Some(inner) = self.next_char() else {
                    return Err(RegexError::syntax(
                        format!("Unclosed character property '\\{ch}{{' near index {esc_offset}"),
                        Some(esc_offset),
                    ));
                };
                if inner == '}' {
                    break;
                }
                name.push(inner);
            }
            Ok(name)
        } else if let Some(single) = self.next_char() {
            let mut s = String::new();
            s.push(single);
            Ok(s)
        } else {
            Err(RegexError::syntax(
                format!("Incomplete character property '\\{ch}' near index {esc_offset}"),
                Some(esc_offset),
            ))
        }
    }

    /// Reads characters inside `\Q...\E` until `\E` or EOF.
    pub(super) fn read_quoted_literal(&mut self) -> Vec<char> {
        let mut chars = Vec::new();
        while !self.starts_with(r"\E") {
            let Some(c) = self.next_char() else {
                return chars;
            };
            chars.push(c);
        }
        // Consume `\E`
        let _ = self.next_char();
        let _ = self.next_char();
        chars
    }

    /// Parses a single-character escape sequence after `\` has been consumed.
    pub(super) fn parse_single_char_escape_after_backslash(
        &mut self,
        esc_offset: usize,
    ) -> Result<char, RegexError> {
        let Some(ch) = self.next_char() else {
            return Err(RegexError::syntax(
                format!("Trailing backslash near index {esc_offset}"),
                Some(esc_offset),
            ));
        };

        match ch {
            'N' | 'X' | 'U' => Err(RegexError::disallowed(
                format!(
                    "Escape '\\{ch}' near index {esc_offset} is disallowed by DFDL Section 19 Table 68"
                ),
                esc_offset,
            )),
            't' => Ok('\t'),
            'n' => Ok('\n'),
            'r' => Ok('\r'),
            'f' => Ok('\x0C'),
            'a' => Ok('\x07'),
            'e' => Ok('\x1B'),
            'c' => self.parse_control_escape(esc_offset),
            '0' => self.parse_octal_escape(esc_offset),
            'x' => self.parse_hex_escape(esc_offset),
            'u' => self.parse_unicode_escape(esc_offset),
            other if !other.is_ascii_alphanumeric() => Ok(other),
            other => Err(RegexError::syntax(
                format!("Illegal/unsupported escape sequence '\\{other}' near index {esc_offset}"),
                Some(esc_offset),
            )),
        }
    }

    fn parse_control_escape(&mut self, esc_offset: usize) -> Result<char, RegexError> {
        let Some(ctrl) = self.next_char() else {
            return Err(RegexError::syntax(
                format!("Incomplete control escape '\\c' near index {esc_offset}"),
                Some(esc_offset),
            ));
        };
        if !ctrl.is_ascii() {
            return Err(RegexError::syntax(
                format!("Non-ASCII control character escape near index {esc_offset}"),
                Some(esc_offset),
            ));
        }
        let code = (ctrl as u8) ^ 0x40;
        Ok(code as char)
    }

    fn parse_octal_escape(&mut self, esc_offset: usize) -> Result<char, RegexError> {
        // Java/ICU octal: \0n, \0nn, or \0mnn (m in '0'..='3')
        let Some(d1) = self.peek_char().and_then(|c| c.to_digit(8)) else {
            return Err(RegexError::syntax(
                format!("Illegal octal escape sequence '\\0' near index {esc_offset}"),
                Some(esc_offset),
            ));
        };
        let _ = self.next_char();
        let mut val = d1;
        if let Some(d2) = self.peek_char().and_then(|c| c.to_digit(8)) {
            let _ = self.next_char();
            val = val.saturating_mul(8).saturating_add(d2);
            if d1 <= 3 {
                if let Some(d3) = self.peek_char().and_then(|c| c.to_digit(8)) {
                    let _ = self.next_char();
                    val = val.saturating_mul(8).saturating_add(d3);
                }
            }
        }
        char::from_u32(val).ok_or_else(|| {
            RegexError::syntax(
                format!("Invalid octal code point near index {esc_offset}"),
                Some(esc_offset),
            )
        })
    }

    fn parse_hex_escape(&mut self, esc_offset: usize) -> Result<char, RegexError> {
        if self.peek_char() == Some('{') {
            let _ = self.next_char();
            let mut val: u32 = 0;
            let mut count = 0usize;
            loop {
                let Some(h) = self.next_char() else {
                    return Err(RegexError::syntax(
                        format!("Unclosed hex escape '\\x{{' near index {esc_offset}"),
                        Some(esc_offset),
                    ));
                };
                if h == '}' {
                    break;
                }
                let Some(d) = h.to_digit(16) else {
                    return Err(RegexError::syntax(
                        format!("Invalid hex digit '{h}' in '\\x{{...}}' near index {esc_offset}"),
                        Some(esc_offset),
                    ));
                };
                count = count.saturating_add(1);
                if count > 6 {
                    return Err(RegexError::syntax(
                        format!("Hex escape exceeds 6 digits near index {esc_offset}"),
                        Some(esc_offset),
                    ));
                }
                val = val.saturating_mul(16).saturating_add(d);
            }
            if count == 0 {
                return Err(RegexError::syntax(
                    format!("Empty hex escape '\\x{{}}' near index {esc_offset}"),
                    Some(esc_offset),
                ));
            }
            char::from_u32(val).ok_or_else(|| {
                RegexError::unicode_property(
                    format!("Invalid Unicode scalar value 0x{val:X} near index {esc_offset}"),
                    esc_offset,
                )
            })
        } else {
            let cp = self.read_exact_hex(2, esc_offset)?;
            char::from_u32(cp).ok_or_else(|| {
                RegexError::syntax(
                    format!("Invalid hex escape near index {esc_offset}"),
                    Some(esc_offset),
                )
            })
        }
    }

    fn parse_unicode_escape(&mut self, esc_offset: usize) -> Result<char, RegexError> {
        let code1 = self.read_exact_hex(4, esc_offset)?;
        if (0xD800..=0xDBFF).contains(&code1) && self.starts_with(r"\u") {
            let saved_pos = self.pos;
            let _ = self.next_char(); // '\'
            let _ = self.next_char(); // 'u'
            if let Ok(code2) = self.read_exact_hex(4, saved_pos) {
                if (0xDC00..=0xDFFF).contains(&code2) {
                    let combined = 0x10000u32
                        .saturating_add((code1.saturating_sub(0xD800)) << 10)
                        .saturating_add(code2.saturating_sub(0xDC00));
                    return char::from_u32(combined).ok_or_else(|| {
                        RegexError::unicode_property(
                            format!("Invalid surrogate pair near index {esc_offset}"),
                            esc_offset,
                        )
                    });
                }
            }
            self.pos = saved_pos;
        }
        char::from_u32(code1).ok_or_else(|| {
            RegexError::unicode_property(
                format!("Lone surrogate code unit '\\u{code1:04X}' near index {esc_offset}"),
                esc_offset,
            )
        })
    }

    /// Reads exactly `digits` hexadecimal digits and returns the parsed `u32`.
    pub(super) fn read_exact_hex(&mut self, digits: usize, err_offset: usize) -> Result<u32, RegexError> {
        let mut val: u32 = 0;
        for _ in 0..digits {
            let Some(h) = self.next_char() else {
                return Err(RegexError::syntax(
                    format!("Incomplete hex escape sequence near index {err_offset}"),
                    Some(err_offset),
                ));
            };
            let Some(d) = h.to_digit(16) else {
                return Err(RegexError::syntax(
                    format!("Illegal hexadecimal digit '{h}' near index {err_offset}"),
                    Some(err_offset),
                ));
            };
            val = val.saturating_mul(16).saturating_add(d);
        }
        Ok(val)
    }
}
