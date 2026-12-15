//! Recursive-descent parser for DFDL 1.0 Section 19 regular expressions.
//!
//! Parses the inclusive subset of Java 7+ and ICU regular expressions (UTS #18 Level 1)
//! while rejecting all constructs listed in Section 19 Table 68 (`DisallowedConstruct`),
//! recording Section 19 portability warnings (`\w` / `\W`), enforcing brace syntax rules,
//! and resolving named backreferences.
//!
//! Normative reference: [DFDL 1.0 §6.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570074), [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229), [XML Schema 1.0 Regular Expressions](https://www.w3.org/TR/xmlschema-2/#regexs).

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use crate::ast::{
    AnchorKind, AstNode, Flags, LookaroundKind, ParsedPattern, QuantifierKind,
};
use crate::error::{RegexError, RegexWarning};
mod char_class;
mod escape;

use crate::unicode::dot_class;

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
        has_inline_flags: false,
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
        has_inline_flags: parser.has_inline_flags,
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
    /// Whether any inline flag toggle/group was parsed.
    has_inline_flags: bool,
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
        self.has_inline_flags = true;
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
