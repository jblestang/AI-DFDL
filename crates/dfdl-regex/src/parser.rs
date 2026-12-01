//! Recursive-descent parser for DFDL 1.0 Section 19 regular expressions.
//!
//! Parses the inclusive subset of Java 7+ and ICU regular expressions (UTS #18 Level 1)
//! while rejecting all constructs listed in Section 19 Table 68 (`DisallowedConstruct`),
//! recording Section 19 portability warnings (`\w` / `\W`), enforcing brace syntax rules,
//! and resolving named backreferences.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use regex_syntax::hir::{ClassUnicode, ClassUnicodeRange};

use crate::ast::{
    AnchorKind, AstNode, Flags, LookaroundKind, ParsedPattern, QuantifierKind,
};
use crate::error::{RegexError, RegexWarning};
use crate::unicode::{
    case_fold_class, dot_class, horizontal_space, perl_digit, perl_space, perl_word,
    resolve_posix_class, resolve_unicode_property, single_char_class, vertical_space,
};

/// Parses `pattern` into a [`ParsedPattern`] enforcing `max_nesting_depth`.
///
/// # Errors
/// Returns [`RegexError`] if the pattern violates DFDL Section 19 rules (Table 68 disallowed
/// constructs, malformed syntax, unknown Unicode properties, invalid group names, undefined
/// backreferences, or nesting limit overflow).
pub fn parse(pattern: &str, max_nesting_depth: usize) -> Result<ParsedPattern, RegexError> {
    let mut parser = Parser {
        src: pattern,
        pos: 0,
        depth: 0,
        max_depth: max_nesting_depth,
        capture_count: 0,
        named_groups: BTreeMap::new(),
        warnings: Vec::new(),
    };

    let mut flags = Flags::default();
    let mut root = parser.parse_alternation(&mut flags, false)?;

    if parser.pos < parser.src.len() {
        let ch = parser.peek_char().unwrap_or('?');
        return Err(RegexError::syntax(
            format!("Unmatched closing '{ch}' near index {}", parser.pos),
            Some(parser.pos),
        ));
    }

    resolve_named_backrefs(&mut root, &parser.named_groups)?;

    Ok(ParsedPattern {
        root,
        capture_count: parser.capture_count,
        named_groups: parser.named_groups,
        warnings: parser.warnings,
    })
}

/// Recursive-descent parser cursor and metadata accumulator.
struct Parser<'a> {
    /// Original pattern slice.
    src: &'a str,
    /// Current byte cursor (always on a valid UTF-8 boundary).
    pos: usize,
    /// Current parenthesis/class nesting depth.
    depth: usize,
    /// Configured maximum nesting depth.
    max_depth: usize,
    /// Running count of capturing groups.
    capture_count: usize,
    /// Mapping of named capturing group identifiers to 1-based group indices.
    named_groups: BTreeMap<String, usize>,
    /// Portability warnings collected during parsing.
    warnings: Vec<RegexWarning>,
}

impl<'a> Parser<'a> {
    /// Peeks at the remaining unconsumed tail of the pattern.
    #[inline]
    fn rest(&self) -> &'a str {
        self.src.get(self.pos..).unwrap_or("")
    }

    /// Peeks at the next Unicode scalar value without advancing `pos`.
    #[inline]
    fn peek_char(&self) -> Option<char> {
        self.rest().chars().next()
    }

    /// Peeks at a byte offset relative to `self.pos`.
    #[inline]
    fn starts_with(&self, prefix: &str) -> bool {
        self.rest().starts_with(prefix)
    }

    /// Consumes and returns the next Unicode scalar value, advancing `pos`.
    #[inline]
    fn next_char(&mut self) -> Option<char> {
        let ch = self.peek_char()?;
        self.pos = self.pos.saturating_add(ch.len_utf8());
        Some(ch)
    }

    /// Increments nesting depth and checks `max_depth`.
    fn enter_nesting(&mut self, offset: usize) -> Result<(), RegexError> {
        let next = self.depth.saturating_add(1);
        if next > self.max_depth {
            return Err(RegexError::nesting_limit(self.max_depth, offset));
        }
        self.depth = next;
        Ok(())
    }

    /// Decrements nesting depth when leaving a group or character class.
    fn exit_nesting(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    /// Skips ASCII whitespace and `# ... \n` comments when `flags.comments` (`(?x)`) is active.
    fn skip_comments(&mut self, flags: Flags) {
        if !flags.comments {
            return;
        }
        while let Some(ch) = self.peek_char() {
            if ch.is_ascii_whitespace() {
                let _ = self.next_char();
            } else if ch == '#' {
                let _ = self.next_char();
                while let Some(inner) = self.next_char() {
                    if inner == '\n' {
                        break;
                    }
                }
            } else {
                break;
            }
        }
    }

    /// Parses an alternation `branch_1|branch_2|...` until EOF or `)` (when `stop_at_rparen`).
    fn parse_alternation(
        &mut self,
        flags: &mut Flags,
        stop_at_rparen: bool,
    ) -> Result<AstNode, RegexError> {
        let mut branches = Vec::new();
        loop {
            branches.push(self.parse_concat(flags, stop_at_rparen)?);
            self.skip_comments(*flags);
            if self.peek_char() == Some('|') {
                let _ = self.next_char();
                continue;
            }
            break;
        }
        if stop_at_rparen && self.peek_char() != Some(')') {
            return Err(RegexError::syntax(
                format!("Unclosed group near index {}", self.pos),
                Some(self.pos),
            ));
        }
        Ok(match branches.len() {
            0 => AstNode::Empty,
            1 => branches.into_iter().next().unwrap_or(AstNode::Empty),
            _ => AstNode::Alternation(branches),
        })
    }

    /// Parses a sequence of quantified atoms up to `|`, `)` (if `stop_at_rparen`), or EOF.
    fn parse_concat(
        &mut self,
        flags: &mut Flags,
        stop_at_rparen: bool,
    ) -> Result<AstNode, RegexError> {
        let mut nodes = Vec::new();
        loop {
            self.skip_comments(*flags);
            let Some(ch) = self.peek_char() else {
                break;
            };
            if ch == '|' {
                break;
            }
            if ch == ')' {
                if stop_at_rparen {
                    break;
                }
                return Err(RegexError::syntax(
                    format!("Unmatched closing ')' near index {}", self.pos),
                    Some(self.pos),
                ));
            }
            let atom_offset = self.pos;
            let atom = self.parse_atom(flags)?;
            self.skip_comments(*flags);
            let node = self.maybe_parse_quantifier(atom, atom_offset, *flags)?;
            if !matches!(node, AstNode::Empty) {
                nodes.push(node);
            }
        }
        Ok(match nodes.len() {
            0 => AstNode::Empty,
            1 => nodes.into_iter().next().unwrap_or(AstNode::Empty),
            _ => AstNode::Concat(nodes),
        })
    }

    /// Parses a single unquantified atom (literal, escape, class, group, dot, anchor).
    fn parse_atom(&mut self, flags: &mut Flags) -> Result<AstNode, RegexError> {
        let offset = self.pos;
        let ch = self.peek_char().ok_or_else(|| {
            RegexError::syntax(format!("Unexpected end of pattern at {offset}"), Some(offset))
        })?;

        match ch {
            '*' | '+' | '?' => Err(RegexError::syntax(
                format!("Dangling meta character '{ch}' near index {offset}"),
                Some(offset),
            )),
            '{' => Err(RegexError::syntax(
                format!("Illegal repetition near index {offset}"),
                Some(offset),
            )),
            '.' => {
                let _ = self.next_char();
                Ok(AstNode::Class(dot_class(flags.dotall)))
            }
            '^' => {
                let _ = self.next_char();
                Ok(AstNode::Anchor(AnchorKind::StartOfLine {
                    multiline: flags.multiline,
                }))
            }
            '$' => {
                let _ = self.next_char();
                Ok(AstNode::Anchor(AnchorKind::EndOfLine {
                    multiline: flags.multiline,
                }))
            }
            '(' => self.parse_group(flags),
            '[' => self.parse_char_class(*flags),
            '\\' => self.parse_escape_atom(*flags),
            other => {
                let _ = self.next_char();
                Ok(AstNode::Literal {
                    ch: other,
                    case_insensitive: flags.case_insensitive,
                })
            }
        }
    }

    /// Checks whether a quantifier (`*`, `+`, `?`, `{n,m}`) follows `atom` and wraps it if present.
    fn maybe_parse_quantifier(
        &mut self,
        atom: AstNode,
        atom_offset: usize,
        flags: Flags,
    ) -> Result<AstNode, RegexError> {
        let q_offset = self.pos;
        let Some(ch) = self.peek_char() else {
            return Ok(atom);
        };

        let (min, max) = match ch {
            '*' => {
                let _ = self.next_char();
                (0u32, None)
            }
            '+' => {
                let _ = self.next_char();
                (1u32, None)
            }
            '?' => {
                let _ = self.next_char();
                (0u32, Some(1u32))
            }
            '{' => {
                let (min, max) = self.parse_brace_quantifier(q_offset)?;
                (min, max)
            }
            _ => return Ok(atom),
        };

        if matches!(atom, AstNode::Empty | AstNode::Anchor(_)) {
            let symbol = if ch == '{' { '{' } else { ch };
            return Err(RegexError::syntax(
                format!("Dangling meta character '{symbol}' near index {q_offset}"),
                Some(q_offset),
            ));
        }

        let _ = atom_offset;
        self.skip_comments(flags);
        let kind = match self.peek_char() {
            Some('?') => {
                let _ = self.next_char();
                QuantifierKind::Reluctant
            }
            Some('+') => {
                let _ = self.next_char();
                QuantifierKind::Possessive
            }
            _ => QuantifierKind::Greedy,
        };

        // Check for consecutive ungrouped quantifiers like `a**` or `a++*`.
        self.skip_comments(flags);
        if let Some(next_q) = self.peek_char() {
            if matches!(next_q, '*' | '+' | '?') {
                return Err(RegexError::syntax(
                    format!("Dangling meta character '{next_q}' near index {}", self.pos),
                    Some(self.pos),
                ));
            }
            if next_q == '{' {
                return Err(RegexError::syntax(
                    format!("Illegal repetition near index {}", self.pos),
                    Some(self.pos),
                ));
            }
        }

        Ok(AstNode::Repetition {
            sub: Box::new(atom),
            min,
            max,
            kind,
        })
    }

    /// Parses `{n}`, `{n,}`, or `{n,m}` strictly without interior whitespace.
    fn parse_brace_quantifier(&mut self, brace_offset: usize) -> Result<(u32, Option<u32>), RegexError> {
        let _ = self.next_char(); // consume '{'
        let Some(min) = self.read_decimal_u32() else {
            return Err(RegexError::syntax(
                format!("Illegal repetition near index {brace_offset}"),
                Some(brace_offset),
            ));
        };

        match self.peek_char() {
            Some('}') => {
                let _ = self.next_char();
                Ok((min, Some(min)))
            }
            Some(',') => {
                let _ = self.next_char();
                match self.peek_char() {
                    Some('}') => {
                        let _ = self.next_char();
                        Ok((min, None))
                    }
                    Some(d) if d.is_ascii_digit() => {
                        let Some(max) = self.read_decimal_u32() else {
                            return Err(RegexError::syntax(
                                format!("Illegal repetition range near index {brace_offset}"),
                                Some(brace_offset),
                            ));
                        };
                        if self.peek_char() != Some('}') {
                            return Err(RegexError::syntax(
                                format!("Unclosed counted closure near index {brace_offset}"),
                                Some(brace_offset),
                            ));
                        }
                        let _ = self.next_char();
                        if max < min {
                            return Err(RegexError::syntax(
                                format!("Illegal repetition range near index {brace_offset}"),
                                Some(brace_offset),
                            ));
                        }
                        Ok((min, Some(max)))
                    }
                    _ => Err(RegexError::syntax(
                        format!("Unclosed counted closure near index {brace_offset}"),
                        Some(brace_offset),
                    )),
                }
            }
            _ => Err(RegexError::syntax(
                format!("Unclosed counted closure near index {brace_offset}"),
                Some(brace_offset),
            )),
        }
    }

    /// Reads one or more ASCII digits as `u32`, returning `None` if absent or overflowing.
    fn read_decimal_u32(&mut self) -> Option<u32> {
        let mut val: u32 = 0;
        let mut saw_digit = false;
        while let Some(d) = self.peek_char() {
            let Some(digit) = d.to_digit(10) else {
                break;
            };
            saw_digit = true;
            val = val.checked_mul(10)?.checked_add(digit)?;
            let _ = self.next_char();
        }
        saw_digit.then_some(val)
    }

    /// Parses any parenthesized group `(...)` or inline flag directive `(?...)`.
    fn parse_group(&mut self, parent_flags: &mut Flags) -> Result<AstNode, RegexError> {
        let open_offset = self.pos;
        let _ = self.next_char(); // consume '('
        self.enter_nesting(open_offset)?;

        let result = if self.peek_char() == Some('?') {
            let _ = self.next_char(); // consume '?'
            self.parse_special_group(open_offset, parent_flags)
        } else {
            self.capture_count = self.capture_count.checked_add(1).ok_or_else(|| {
                RegexError::syntax("Too many capturing groups", Some(open_offset))
            })?;
            let index = self.capture_count;
            let mut inner_flags = *parent_flags;
            let body = self.parse_alternation(&mut inner_flags, true)?;
            if self.next_char() != Some(')') {
                return Err(RegexError::syntax(
                    format!("Unclosed group near index {open_offset}"),
                    Some(open_offset),
                ));
            }
            Ok(AstNode::Group {
                index,
                sub: Box::new(body),
            })
        };

        self.exit_nesting();
        result
    }

    /// Parses groups starting with `(?`: comments, lookarounds, atomic, non-capturing, named, or flags.
    fn parse_special_group(
        &mut self,
        open_offset: usize,
        parent_flags: &mut Flags,
    ) -> Result<AstNode, RegexError> {
        // Disallowed ICU inline comment (?#...)
        if self.peek_char() == Some('#') {
            return Err(RegexError::disallowed(
                format!(
                    "Inline comment '(?#...)' near index {open_offset} is disallowed by DFDL Section 19 Table 68"
                ),
                open_offset,
            ));
        }

        if self.starts_with(":") {
            let _ = self.next_char();
            let mut inner_flags = *parent_flags;
            let body = self.parse_alternation(&mut inner_flags, true)?;
            self.expect_rparen(open_offset)?;
            return Ok(AstNode::NonCapturingGroup(Box::new(body)));
        }

        if self.starts_with(">") {
            let _ = self.next_char();
            let mut inner_flags = *parent_flags;
            let body = self.parse_alternation(&mut inner_flags, true)?;
            self.expect_rparen(open_offset)?;
            return Ok(AstNode::AtomicGroup(Box::new(body)));
        }

        if self.starts_with("=") {
            let _ = self.next_char();
            return self.parse_lookaround_body(
                open_offset,
                LookaroundKind::PositiveLookahead,
                *parent_flags,
            );
        }

        if self.starts_with("!") {
            let _ = self.next_char();
            return self.parse_lookaround_body(
                open_offset,
                LookaroundKind::NegativeLookahead,
                *parent_flags,
            );
        }

        if self.starts_with("<=") {
            let _ = self.next_char();
            let _ = self.next_char();
            return self.parse_lookaround_body(
                open_offset,
                LookaroundKind::PositiveLookbehind,
                *parent_flags,
            );
        }

        if self.starts_with("<!") {
            let _ = self.next_char();
            let _ = self.next_char();
            return self.parse_lookaround_body(
                open_offset,
                LookaroundKind::NegativeLookbehind,
                *parent_flags,
            );
        }

        if self.starts_with("<") {
            let _ = self.next_char();
            let name = self.read_group_name(open_offset)?;
            self.capture_count = self.capture_count.checked_add(1).ok_or_else(|| {
                RegexError::syntax("Too many capturing groups", Some(open_offset))
            })?;
            let index = self.capture_count;
            if self.named_groups.contains_key(&name) {
                return Err(RegexError::syntax(
                    format!("Duplicate capturing group name '{name}' near index {open_offset}"),
                    Some(open_offset),
                ));
            }
            let _ = self.named_groups.insert(name, index);
            let mut inner_flags = *parent_flags;
            let body = self.parse_alternation(&mut inner_flags, true)?;
            self.expect_rparen(open_offset)?;
            return Ok(AstNode::Group {
                index,
                sub: Box::new(body),
            });
        }

        // Parse inline flags (?imsx-imsx) or (?imsx-imsx:...) while rejecting Table 68 flags (d, u, U, w).
        self.parse_inline_flags_group(open_offset, parent_flags)
    }

    /// Consumes a closing `)` or returns an unclosed-group syntax error.
    fn expect_rparen(&mut self, open_offset: usize) -> Result<(), RegexError> {
        if self.next_char() != Some(')') {
            return Err(RegexError::syntax(
                format!("Unclosed group near index {open_offset}"),
                Some(open_offset),
            ));
        }
        Ok(())
    }

    /// Parses the body of a lookaround assertion and wraps it in [`AstNode::Lookaround`].
    fn parse_lookaround_body(
        &mut self,
        open_offset: usize,
        kind: LookaroundKind,
        parent_flags: Flags,
    ) -> Result<AstNode, RegexError> {
        let mut inner_flags = parent_flags;
        let body = self.parse_alternation(&mut inner_flags, true)?;
        self.expect_rparen(open_offset)?;
        Ok(AstNode::Lookaround {
            kind,
            sub: Box::new(body),
        })
    }

    /// Reads a Java/ICU named group identifier `<name>` after `<`.
    fn read_group_name(&mut self, open_offset: usize) -> Result<String, RegexError> {
        let mut name = String::new();
        let Some(first) = self.peek_char() else {
            return Err(RegexError::syntax(
                format!("Unclosed named group near index {open_offset}"),
                Some(open_offset),
            ));
        };
        if !first.is_ascii_alphabetic() {
            return Err(RegexError::syntax(
                format!("Invalid capturing group name starting with '{first}' near index {}", self.pos),
                Some(self.pos),
            ));
        }
        name.push(first);
        let _ = self.next_char();
        while let Some(ch) = self.peek_char() {
            if ch == '>' {
                let _ = self.next_char();
                return Ok(name);
            }
            if ch.is_ascii_alphanumeric() {
                name.push(ch);
                let _ = self.next_char();
            } else {
                return Err(RegexError::syntax(
                    format!("Invalid character '{ch}' in capturing group name near index {}", self.pos),
                    Some(self.pos),
                ));
            }
        }
        Err(RegexError::syntax(
            format!("Unclosed named capturing group near index {open_offset}"),
            Some(open_offset),
        ))
    }

    /// Parses inline flag toggles `(?imsx-imsx)` or scoped flag groups `(?imsx-imsx:...)`.
    fn parse_inline_flags_group(
        &mut self,
        open_offset: usize,
        parent_flags: &mut Flags,
    ) -> Result<AstNode, RegexError> {
        let mut new_flags = *parent_flags;
        let mut enabling = true;
        let mut saw_any = false;

        loop {
            let flag_offset = self.pos;
            let Some(ch) = self.peek_char() else {
                return Err(RegexError::syntax(
                    format!("Unclosed inline flag group near index {open_offset}"),
                    Some(open_offset),
                ));
            };
            match ch {
                'i' => {
                    new_flags.case_insensitive = enabling;
                    saw_any = true;
                    let _ = self.next_char();
                }
                'm' => {
                    new_flags.multiline = enabling;
                    saw_any = true;
                    let _ = self.next_char();
                }
                's' => {
                    new_flags.dotall = enabling;
                    saw_any = true;
                    let _ = self.next_char();
                }
                'x' => {
                    new_flags.comments = enabling;
                    saw_any = true;
                    let _ = self.next_char();
                }
                '-' => {
                    if !enabling {
                        return Err(RegexError::syntax(
                            format!("Invalid duplicate '-' in inline flags near index {flag_offset}"),
                            Some(flag_offset),
                        ));
                    }
                    enabling = false;
                    saw_any = true;
                    let _ = self.next_char();
                }
                'd' | 'u' | 'U' | 'w' => {
                    return Err(RegexError::disallowed(
                        format!(
                            "Inline flag '(?{ch})' near index {flag_offset} is disallowed by DFDL Section 19 Table 68"
                        ),
                        open_offset,
                    ));
                }
                ')' if saw_any => {
                    let _ = self.next_char();
                    *parent_flags = new_flags;
                    return Ok(AstNode::Empty);
                }
                ':' if saw_any => {
                    let _ = self.next_char();
                    let body = self.parse_alternation(&mut new_flags, true)?;
                    self.expect_rparen(open_offset)?;
                    return Ok(AstNode::NonCapturingGroup(Box::new(body)));
                }
                _ => {
                    return Err(RegexError::syntax(
                        format!("Unknown inline group construct '(?{ch}' near index {open_offset}"),
                        Some(open_offset),
                    ));
                }
            }
        }
    }

    /// Parses an escape sequence outside character classes (`[...]`).
    fn parse_escape_atom(&mut self, flags: Flags) -> Result<AstNode, RegexError> {
        let esc_offset = self.pos;
        let _ = self.next_char(); // consume '\'
        let Some(ch) = self.peek_char() else {
            return Err(RegexError::syntax(
                format!("Trailing backslash near index {esc_offset}"),
                Some(esc_offset),
            ));
        };

        // Literal quoting \Q...\E
        if ch == 'Q' {
            let _ = self.next_char();
            let quoted = self.read_quoted_literal();
            if quoted.is_empty() {
                return Ok(AstNode::Empty);
            }
            let nodes: Vec<AstNode> = quoted
                .into_iter()
                .map(|c| AstNode::Literal {
                    ch: c,
                    case_insensitive: flags.case_insensitive,
                })
                .collect();
            return Ok(if nodes.len() == 1 {
                nodes.into_iter().next().unwrap_or(AstNode::Empty)
            } else {
                AstNode::Concat(nodes)
            });
        }

        // Disallowed Table 68 escapes
        if matches!(ch, 'N' | 'X' | 'U') {
            return Err(RegexError::disallowed(
                format!(
                    "Escape '\\{ch}' near index {esc_offset} is disallowed by DFDL Section 19 Table 68"
                ),
                esc_offset,
            ));
        }

        // Anchors
        match ch {
            'A' => {
                let _ = self.next_char();
                return Ok(AstNode::Anchor(AnchorKind::StartOfInput));
            }
            'z' => {
                let _ = self.next_char();
                return Ok(AstNode::Anchor(AnchorKind::EndOfInput));
            }
            'Z' => {
                let _ = self.next_char();
                return Ok(AstNode::Anchor(AnchorKind::EndOfInputLine));
            }
            'G' => {
                let _ = self.next_char();
                return Ok(AstNode::Anchor(AnchorKind::EndOfPrevMatch));
            }
            'b' => {
                let _ = self.next_char();
                return Ok(AstNode::Anchor(AnchorKind::WordBoundary));
            }
            'B' => {
                let _ = self.next_char();
                return Ok(AstNode::Anchor(AnchorKind::NonWordBoundary));
            }
            _ => {}
        }

        // Backreferences \1..\9 (with Java greedy multi-digit rule) and \k<name>
        if ('1'..='9').contains(&ch) {
            let _ = self.next_char();
            let mut idx = ch.to_digit(10).unwrap_or(1) as usize;
            while let Some(next_d) = self.peek_char() {
                let Some(d) = next_d.to_digit(10) else {
                    break;
                };
                let Some(candidate) = idx.checked_mul(10).and_then(|v| v.checked_add(d as usize)) else {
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
                    format!("Backreference '\\{idx}' refers to nonexistent capture group near index {esc_offset}"),
                    Some(esc_offset),
                ));
            }
            return Ok(AstNode::Backref {
                index: idx,
                case_insensitive: flags.case_insensitive,
            });
        }

        if ch == 'k' {
            let _ = self.next_char();
            if self.next_char() != Some('<') {
                return Err(RegexError::syntax(
                    format!("Malformed named backreference '\\k' near index {esc_offset}"),
                    Some(esc_offset),
                ));
            }
            let name = self.read_group_name(esc_offset)?;
            return Ok(AstNode::NamedBackref {
                name,
                case_insensitive: flags.case_insensitive,
                offset: esc_offset,
            });
        }

        // Predefined classes outside [...]
        if let Some(mut cls) = self.try_parse_escape_class(esc_offset, ch)? {
            if flags.case_insensitive {
                case_fold_class(&mut cls)?;
            }
            return Ok(AstNode::Class(cls));
        }

        // Single-char escape literal
        let decoded = self.parse_single_char_escape_after_backslash(esc_offset)?;
        Ok(AstNode::Literal {
            ch: decoded,
            case_insensitive: flags.case_insensitive,
        })
    }

    /// Attempts to parse a class-yielding escape (`\d`, `\w`, `\s`, `\h`, `\v`, `\p{...}`, `\P{...}`).
    /// Assumes `\` has already been consumed and `ch` is peeked.
    fn try_parse_escape_class(
        &mut self,
        esc_offset: usize,
        ch: char,
    ) -> Result<Option<ClassUnicode>, RegexError> {
        let mut cls = match ch {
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
                let prop_name = if self.peek_char() == Some('{') {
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
                    name
                } else if let Some(single) = self.next_char() {
                    let mut s = String::new();
                    s.push(single);
                    s
                } else {
                    return Err(RegexError::syntax(
                        format!("Incomplete character property '\\{ch}' near index {esc_offset}"),
                        Some(esc_offset),
                    ));
                };
                resolve_unicode_property(&prop_name, negated, esc_offset)?
            }
            _ => return Ok(None),
        };
        let _ = &mut cls;
        Ok(Some(cls))
    }

    /// Reads characters inside `\Q...\E` until `\E` or EOF.
    fn read_quoted_literal(&mut self) -> Vec<char> {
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
    fn parse_single_char_escape_after_backslash(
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
            'c' => {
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
            '0' => {
                // Java/ICU octal: \0n, \0nn, or \0mnn (m in '0'..='3')
                let Some(first) = self.peek_char() else {
                    return Err(RegexError::syntax(
                        format!("Illegal octal escape sequence '\\0' near index {esc_offset}"),
                        Some(esc_offset),
                    ));
                };
                let Some(d1) = first.to_digit(8) else {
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
            'x' => {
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
            'u' => {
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
            other if !other.is_ascii_alphanumeric() => Ok(other),
            other => Err(RegexError::syntax(
                format!("Illegal/unsupported escape sequence '\\{other}' near index {esc_offset}"),
                Some(esc_offset),
            )),
        }
    }

    /// Reads exactly `digits` hexadecimal digits and returns the parsed `u32`.
    fn read_exact_hex(&mut self, digits: usize, err_offset: usize) -> Result<u32, RegexError> {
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

    /// Parses a character class `[...]` supporting negation, nested `[...]`, and `&&` intersection.
    fn parse_char_class(&mut self, flags: Flags) -> Result<AstNode, RegexError> {
        let cls = self.parse_class_inner(flags)?;
        Ok(AstNode::Class(cls))
    }

    /// Inner recursive parser for `[...]`, allowing nested union/intersection inside outer classes.
    fn parse_class_inner(&mut self, flags: Flags) -> Result<ClassUnicode, RegexError> {
        let open_offset = self.pos;
        let _ = self.next_char(); // consume '['
        self.enter_nesting(open_offset)?;

        let result = (|| -> Result<ClassUnicode, RegexError> {
            self.skip_comments(flags);
            let negated = if self.peek_char() == Some('^') {
                let _ = self.next_char();
                true
            } else {
                false
            };

            let mut intersected: Option<ClassUnicode> = None;
            let mut current = ClassUnicode::empty();
            let mut is_first_item = true;
            let mut pending_range_start: Option<(char, usize)> = None;

            loop {
                self.skip_comments(flags);
                let item_offset = self.pos;
                let Some(ch) = self.peek_char() else {
                    return Err(RegexError::syntax(
                        format!("Unclosed character class near index {open_offset}"),
                        Some(open_offset),
                    ));
                };

                // Leading ']' immediately after '[' or '[^' is treated as literal ']'.
                if ch == ']' {
                    if is_first_item {
                        let _ = self.next_char();
                        is_first_item = false;
                        self.push_class_char(&mut current, ']', flags)?;
                        continue;
                    }
                    if let Some((start_ch, _)) = pending_range_start.take() {
                        self.push_class_char(&mut current, start_ch, flags)?;
                    }
                    let _ = self.next_char();
                    break;
                }

                // XML Schema character class subtraction `-[...]` (Appendix F).
                if ch == '-' && self.starts_with("-[") {
                    if let Some((start_ch, _)) = pending_range_start.take() {
                        self.push_class_char(&mut current, start_ch, flags)?;
                    }
                    let _ = self.next_char(); // consume '-'
                    let sub_cls = self.parse_class_inner(flags)?;
                    current.difference(&sub_cls);
                    is_first_item = false;
                    continue;
                }

                // Intersection operator `&&` has lower precedence than union.
                if ch == '&' && self.starts_with("&&") {
                    if let Some((start_ch, _)) = pending_range_start.take() {
                        self.push_class_char(&mut current, start_ch, flags)?;
                    }
                    let _ = self.next_char();
                    let _ = self.next_char();
                    is_first_item = false;
                    intersected = Some(match intersected {
                        None => current,
                        Some(mut prev) => {
                            prev.intersect(&current);
                            prev
                        }
                    });
                    current = ClassUnicode::empty();
                    continue;
                }

                // If `pending_range_start` is Some(s) and next char is '-' (not before ']' or '&&'), parse range s-end.
                if let Some((start_ch, start_off)) = pending_range_start.take() {
                    if ch == '-' {
                        let dash_saved = self.pos;
                        let _ = self.next_char();
                        self.skip_comments(flags);
                        if matches!(self.peek_char(), Some(']'))
                            || self.starts_with("&&")
                            || self.peek_char().is_none()
                        {
                            self.pos = dash_saved;
                            self.push_class_char(&mut current, start_ch, flags)?;
                            let _ = self.next_char(); // '-'
                            self.push_class_char(&mut current, '-', flags)?;
                            continue;
                        }
                        let end_ch = self.parse_class_range_endpoint()?;
                        if end_ch < start_ch {
                            return Err(RegexError::syntax(
                                format!("Illegal character range '{start_ch}-{end_ch}' near index {start_off}"),
                                Some(start_off),
                            ));
                        }
                        let mut range_cls = ClassUnicode::new([ClassUnicodeRange::new(start_ch, end_ch)]);
                        if flags.case_insensitive {
                            case_fold_class(&mut range_cls)?;
                        }
                        current.union(&range_cls);
                        continue;
                    } else {
                        self.push_class_char(&mut current, start_ch, flags)?;
                    }
                }

                is_first_item = false;

                match ch {
                    '[' => {
                        if let Some(posix_cls) = self.try_parse_posix_bracket(flags)? {
                            current.union(&posix_cls);
                        } else {
                            let nested = self.parse_class_inner(flags)?;
                            current.union(&nested);
                        }
                    }
                    '\\' => {
                        let _ = self.next_char(); // consume '\'
                        let Some(esc_ch) = self.peek_char() else {
                            return Err(RegexError::syntax(
                                format!("Trailing backslash inside character class near index {item_offset}"),
                                Some(item_offset),
                            ));
                        };
                        if esc_ch == 'Q' {
                            let _ = self.next_char();
                            let quoted = self.read_quoted_literal();
                            for qc in quoted {
                                self.push_class_char(&mut current, qc, flags)?;
                            }
                        } else if let Some(mut esc_cls) = self.try_parse_escape_class(item_offset, esc_ch)? {
                            if flags.case_insensitive {
                                case_fold_class(&mut esc_cls)?;
                            }
                            current.union(&esc_cls);
                        } else {
                            let lit = self.parse_single_char_escape_after_backslash(item_offset)?;
                            // Might start a range like `\x41-\x5A`
                            pending_range_start = Some((lit, item_offset));
                        }
                    }
                    lit => {
                        let _ = self.next_char();
                        pending_range_start = Some((lit, item_offset));
                    }
                }
            }

            if let Some((start_ch, _)) = pending_range_start.take() {
                self.push_class_char(&mut current, start_ch, flags)?;
            }

            let mut final_cls = match intersected {
                None => current,
                Some(mut prev) => {
                    prev.intersect(&current);
                    prev
                }
            };

            if negated {
                final_cls.negate();
            }

            Ok(final_cls)
        })();

        self.exit_nesting();
        result
    }

    /// Parses the right endpoint character of a `start-end` range inside `[...]`.
    fn parse_class_range_endpoint(&mut self) -> Result<char, RegexError> {
        let off = self.pos;
        let Some(ch) = self.peek_char() else {
            return Err(RegexError::syntax(
                format!("Incomplete character range near index {off}"),
                Some(off),
            ));
        };
        if ch == '\\' {
            let _ = self.next_char();
            if self.peek_char().is_some_and(|c| matches!(c, 'd' | 'D' | 'w' | 'W' | 's' | 'S' | 'h' | 'H' | 'v' | 'V' | 'p' | 'P')) {
                return Err(RegexError::syntax(
                    format!("Character class escape cannot end a range near index {off}"),
                    Some(off),
                ));
            }
            self.parse_single_char_escape_after_backslash(off)
        } else {
            let _ = self.next_char();
            Ok(ch)
        }
    }

    /// Inserts a single character into `cls`, applying `UNICODE_CASE` folding if enabled.
    fn push_class_char(
        &self,
        cls: &mut ClassUnicode,
        ch: char,
        flags: Flags,
    ) -> Result<(), RegexError> {
        let mut single = single_char_class(ch);
        if flags.case_insensitive {
            case_fold_class(&mut single)?;
        }
        cls.union(&single);
        Ok(())
    }

    /// Attempts to parse a POSIX bracket expression `[:name:]` or `[:^name:]` starting at `[`.
    fn try_parse_posix_bracket(&mut self, flags: Flags) -> Result<Option<ClassUnicode>, RegexError> {
        if !self.starts_with("[:") {
            return Ok(None);
        }
        let bracket_off = self.pos;
        let _ = self.next_char(); // '['
        let _ = self.next_char(); // ':'
        let negated = if self.peek_char() == Some('^') {
            let _ = self.next_char();
            true
        } else {
            false
        };

        let mut name = String::new();
        loop {
            if self.starts_with(":]") {
                let _ = self.next_char();
                let _ = self.next_char();
                break;
            }
            let Some(c) = self.next_char() else {
                return Err(RegexError::syntax(
                    format!("Unclosed POSIX character class near index {bracket_off}"),
                    Some(bracket_off),
                ));
            };
            name.push(c);
        }

        let mut cls = resolve_posix_class(name.trim()).ok_or_else(|| {
            RegexError::unicode_property(
                format!("Unknown POSIX character class '[:{name}:]' near index {bracket_off}"),
                bracket_off,
            )
        })?;

        if flags.case_insensitive {
            case_fold_class(&mut cls)?;
        }
        if negated {
            cls.negate();
        }
        Ok(Some(cls))
    }
}

/// Resolves all [`AstNode::NamedBackref`] nodes into indexed [`AstNode::Backref`] nodes.
fn resolve_named_backrefs(
    node: &mut AstNode,
    named_groups: &BTreeMap<String, usize>,
) -> Result<(), RegexError> {
    let mut stack = Vec::new();
    stack.push(node);
    while let Some(curr) = stack.pop() {
        match curr {
            AstNode::NamedBackref {
                name,
                case_insensitive,
                offset,
            } => {
                let Some(&index) = named_groups.get(name.as_str()) else {
                    return Err(RegexError::backreference(
                        format!(
                            "Named capturing group <{name}> does not exist near index {offset}"
                        ),
                        Some(*offset),
                    ));
                };
                *curr = AstNode::Backref {
                    index,
                    case_insensitive: *case_insensitive,
                };
            }
            AstNode::Concat(subs) | AstNode::Alternation(subs) => {
                for s in subs.iter_mut() {
                    stack.push(s);
                }
            }
            AstNode::Group { sub, .. }
            | AstNode::NonCapturingGroup(sub)
            | AstNode::AtomicGroup(sub)
            | AstNode::Repetition { sub, .. }
            | AstNode::Lookaround { sub, .. } => {
                stack.push(sub.as_mut());
            }
            AstNode::Empty
            | AstNode::Literal { .. }
            | AstNode::Class(_)
            | AstNode::Anchor(_)
            | AstNode::Backref { .. } => {}
        }
    }
    Ok(())
}
