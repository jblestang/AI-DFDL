//! Recursive-descent parser for DFDL 1.0 Section 19 regular expressions.
//!
//! # Architecture Role
//!
//! This module implements the top-level parser entry point ([`parse`]) and the
//! `Parser<'a>` cursor state machine for the `dfdl-regex` crate. It transforms a
//! raw UTF-8 pattern string into a [`ParsedPattern`] AST ready for downstream
//! bytecode compilation or W3C XML Schema 1.0 `xs:pattern` validation.
//!
//! Character-class (`[...]`) and backslash-escape (`\...`) productions are
//! decomposed into the sibling submodules `char_class` and `escape`, which extend
//! `Parser<'a>` with specialized parsing methods.
//!
//! # Grammar & Precedence
//!
//! The recursive-descent grammar parses constructs from lowest to highest precedence:
//! 1. Alternation (`|`) via `parse_alternation`
//! 2. Concatenation via `parse_concat`
//! 3. Quantified atoms (`*`, `+`, `?`, `{n}`, `{n,}`, `{n,m}` with greedy,
//!    reluctant `?`, or possessive `+` modifiers) via `maybe_parse_quantifier`
//! 4. Primary atoms (literals, `.`, `^`, `$`, groups `(...)`/`(?...)`,
//!    character classes `[...]`, and escapes `\...`) via `parse_atom`
//!
//! # Key Invariants
//!
//! - **UTF-8 boundary cursor**: `Parser::pos` is always a 0-based byte offset
//!   aligned to a valid UTF-8 scalar boundary in `src`.
//! - **Bounded recursion**: Every parenthesized group and character class checks
//!   `max_nesting_depth` via `enter_nesting` / `exit_nesting` to prevent stack
//!   overflow on deeply nested patterns.
//! - **Eager flag baking**: Inline mode modifiers (`i`, `m`, `s`, `x`) are
//!   evaluated lexically during parsing and baked directly into leaf AST nodes
//!   ([`AstNode::Literal`], [`AstNode::Class`], [`AstNode::Anchor`],
//!   [`AstNode::Backref`], [`AstNode::NamedBackref`]).
//! - **Table 68 enforcement**: Constructs excluded from the inclusive Java 7+ /
//!   ICU subset (such as `(?#...)`, `(?d)`, `(?u)`, `(?U)`, `(?w)`) are rejected
//!   immediately with `RegexErrorKind::DisallowedConstruct`.
//! - **1-based capture resolution**: Capturing groups are numbered sequentially
//!   from `1`, and all [`AstNode::NamedBackref`] nodes are resolved into indexed
//!   [`AstNode::Backref`] nodes by `resolve_named_backrefs` before returning.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570074) — DFDL regular expression properties
//! - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Regular Expression syntax, UTS #18 Level 1 subset, and Table 68 disallowed constructs
//! - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) — Schema definition error reporting
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/#regexs) — W3C XML Schema regular expressions baseline

use crate::ast::{AnchorKind, AstNode, Flags, LookaroundKind, ParsedPattern, QuantifierKind};
use crate::error::{RegexError, RegexWarning};
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
mod char_class;
mod escape;

use crate::unicode::{dot_class, xsd_dot};

/// Selects the active regular expression grammar dialect (`AUD-M10`).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RegexFlavor {
    /// DFDL 1.0 Section 19 (Java 7+ / ICU subset).
    #[default]
    Dfdl19,
    /// W3C XML Schema 1.0 Part 2 Appendix F (`xs:pattern`).
    Xsd10,
}

/// Parses a DFDL Section 19 regular expression `pattern` into a [`ParsedPattern`].
///
/// Runs a single recursive-descent pass over `pattern` with [`Flags::default`]
/// initially active, enforcing `max_nesting_depth` across groups and character
/// classes, verifying that no trailing unmatched tokens remain, and resolving
/// all named backreferences (`\k<name>`) to 1-based capture indices.
///
/// # Arguments
///
/// * `pattern` - UTF-8 source text of the regular expression (not anchored implicitly).
/// * `max_nesting_depth` - Maximum permitted nesting depth of groups `(...)` and
///   character classes `[...]`. Passing `0` rejects any nested group or class.
///
/// # Returns
///
/// A [`ParsedPattern`] containing the resolved [`AstNode`] root, 1-based
/// `capture_count`, `named_groups` table, portability `warnings`, and
/// `has_inline_flags` indicator.
///
/// # Errors
///
/// Returns [`RegexError`] if `pattern` violates DFDL Section 19 rules:
/// - Table 68 disallowed constructs (`DisallowedConstruct`),
/// - malformed syntax, unclosed/unmatched delimiters, or invalid group names (`InvalidSyntax`),
/// - unknown Unicode properties (`InvalidUnicodeProperty`),
/// - undefined `\k<name>` or numbered backreferences (`InvalidBackreference`), or
/// - group/class nesting exceeding `max_nesting_depth` (`NestingLimitExceeded`).
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570074) — DFDL regular expression properties
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — DFDL Regular Expressions and Table 68 restrictions
pub fn parse(pattern: &str, max_nesting_depth: usize) -> Result<ParsedPattern, RegexError> {
    parse_with_flavor(pattern, max_nesting_depth, RegexFlavor::Dfdl19)
}

/// Parses `pattern` under the specified [`RegexFlavor`] (`Dfdl19` or `Xsd10`) (`AUD-M10`).
pub fn parse_with_flavor(
    pattern: &str,
    max_nesting_depth: usize,
    flavor: RegexFlavor,
) -> Result<ParsedPattern, RegexError> {
    // Initialize the parser cursor at byte offset 0 with empty capture/warning tables.
    let mut parser = Parser {
        src: pattern,
        pos: 0,
        depth: 0,
        max_depth: max_nesting_depth,
        capture_count: 0,
        named_groups: BTreeMap::new(),
        warnings: Vec::new(),
        has_inline_flags: false,
        flavor,
    };

    // Start parsing at the top level with all inline flags disabled; `stop_at_rparen` is
    // false so any unescaped `)` at top level triggers an unmatched-closing error.
    let mut flags = Flags::default();
    let mut root = parser.parse_alternation(&mut flags, false)?;

    // Guard against unconsumed trailing input (typically a stray closing delimiter).
    if parser.pos < parser.src.len() {
        let ch = parser.peek_char().unwrap_or('?');
        return Err(RegexError::syntax(
            format!("Unmatched closing '{ch}' near index {}", parser.pos),
            Some(parser.pos),
        ));
    }

    // Second pass: resolve forward and backward `\k<name>` references against all
    // named capturing groups discovered anywhere in the pattern.
    resolve_named_backrefs(&mut root, &parser.named_groups)?;

    Ok(ParsedPattern {
        root,
        capture_count: parser.capture_count,
        named_groups: parser.named_groups,
        warnings: parser.warnings,
        has_inline_flags: parser.has_inline_flags,
    })
}

/// Recursive-descent parser cursor and metadata accumulator for a single pattern.
///
/// Tracks the current UTF-8 byte position within `src`, enforces `max_depth`
/// across nested groups and character classes, assigns 1-based capture indices,
/// and accumulates portability warnings and inline-flag usage metadata.
struct Parser<'a> {
    /// Original UTF-8 pattern slice being parsed.
    src: &'a str,
    /// Current 0-based byte cursor into `src` (always aligned to a UTF-8 char boundary).
    pos: usize,
    /// Current combined nesting depth of open `(...)` groups and `[...]` classes.
    depth: usize,
    /// Inclusive upper bound on `depth` before returning a nesting-limit error.
    max_depth: usize,
    /// Running count of capturing groups (`(...)` and `(?<name>...)`), 1-based when assigned.
    capture_count: usize,
    /// Mapping from declared named capturing group identifiers to 1-based group indices.
    named_groups: BTreeMap<String, usize>,
    /// Non-fatal Section 19 portability warnings (e.g., `\w` / `\W`) collected during parsing.
    warnings: Vec<RegexWarning>,
    /// Records whether any `(?...)` inline flag toggle or scoped flag group appeared.
    has_inline_flags: bool,
    /// Active grammar dialect controlling `.`, `\s`, `\w`, `\i`/`\c`, and `-[...]` (`AUD-M10`).
    flavor: RegexFlavor,
}

impl<'a> Parser<'a> {
    /// Returns the remaining unconsumed tail of `src` starting at `self.pos`.
    ///
    /// # Returns
    ///
    /// The unparsed substring slice, or `""` if `self.pos` is at or past `src.len()`.
    #[inline]
    fn rest(&self) -> &'a str {
        self.src.get(self.pos..).unwrap_or("")
    }

    /// Peeks at the next Unicode scalar value at `self.pos` without advancing `pos`.
    ///
    /// # Returns
    ///
    /// `Some(ch)` if at least one character remains, or `None` at end of input.
    #[inline]
    fn peek_char(&self) -> Option<char> {
        self.rest().chars().next()
    }

    /// Tests whether the unconsumed pattern tail at `self.pos` starts with `prefix`.
    ///
    /// # Arguments
    ///
    /// * `prefix` - Literal UTF-8 prefix to match at the current cursor position.
    ///
    /// # Returns
    ///
    /// `true` if `self.rest()` begins with `prefix`, `false` otherwise.
    #[inline]
    fn starts_with(&self, prefix: &str) -> bool {
        self.rest().starts_with(prefix)
    }

    /// Consumes and returns the next Unicode scalar value, advancing `pos` by `ch.len_utf8()`.
    ///
    /// # Returns
    ///
    /// `Some(ch)` when a character was consumed, or `None` at end of input.
    #[inline]
    fn next_char(&mut self) -> Option<char> {
        let ch = self.peek_char()?;
        // Saturating add avoids arithmetic overflow even on hypothetical max-usize buffers.
        self.pos = self.pos.saturating_add(ch.len_utf8());
        Some(ch)
    }

    /// Increments the group/class nesting depth and enforces `self.max_depth`.
    ///
    /// Must be paired with [`Self::exit_nesting`] when the corresponding construct
    /// closes cleanly.
    ///
    /// # Arguments
    ///
    /// * `offset` - 0-based UTF-8 byte offset of the opening `(` or `[` token for diagnostics.
    ///
    /// # Returns
    ///
    /// `Ok(())` when the incremented depth is within `self.max_depth`.
    ///
    /// # Errors
    ///
    /// Returns [`RegexError`] (`NestingLimitExceeded`) anchored at `offset` if
    /// `self.depth + 1 > self.max_depth`.
    fn enter_nesting(&mut self, offset: usize) -> Result<(), RegexError> {
        let next = self.depth.saturating_add(1);
        if next > self.max_depth {
            return Err(RegexError::nesting_limit(self.max_depth, offset));
        }
        self.depth = next;
        Ok(())
    }

    /// Decrements the group/class nesting depth when leaving a group or character class.
    ///
    /// Uses `saturating_sub` defensively so unmatched callers cannot underflow `depth`.
    fn exit_nesting(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    /// Skips unescaped ASCII whitespace and `# ... \n` comments when `(?x)` mode is active.
    ///
    /// Outside character classes (`[...]`), Java/DFDL `COMMENTS` mode (`(?x)`) ignores
    /// ASCII whitespace and everything from `#` through the next `\n` (or end of input).
    ///
    /// # Arguments
    ///
    /// * `flags` - Active lexical [`Flags`]; this method is a no-op when `flags.comments` is `false`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — `COMMENTS` (`(?x)`) mode semantics
    fn skip_comments(&mut self, flags: Flags) {
        if !flags.comments {
            return;
        }
        // Repeatedly consume runs of ASCII whitespace and `#...\n` line comments.
        while let Some(ch) = self.peek_char() {
            if ch.is_ascii_whitespace() {
                let _ = self.next_char();
            } else if ch == '#' {
                // Consume `#` and skip through the terminating newline or EOF.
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

    /// Parses an alternation `branch_1|branch_2|...` up to EOF or `)` (when `stop_at_rparen`).
    ///
    /// Empty branches (such as `a|`, `|b`, or `()`) are valid in regex syntax and
    /// produce [`AstNode::Empty`] branches via [`Self::parse_concat`].
    ///
    /// # Arguments
    ///
    /// * `flags` - Mutable active [`Flags`]; standalone inline toggles (`(?i)`) update
    ///   `flags` for subsequent atoms and branches within the same enclosing scope.
    /// * `stop_at_rparen` - `true` inside `(...)` groups so an unescaped `)` ends the
    ///   alternation without being consumed; `false` at top level so `)` is an error.
    ///
    /// # Returns
    ///
    /// A simplified [`AstNode`]: [`AstNode::Empty`] for zero branches, the single
    /// branch directly for one branch, or [`AstNode::Alternation`] for two or more.
    ///
    /// # Errors
    ///
    /// Returns [`RegexError`] if any branch fails to parse, or if `stop_at_rparen` is
    /// `true` and EOF is reached before encountering `)`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Alternation operator (`|`)
    fn parse_alternation(
        &mut self,
        flags: &mut Flags,
        stop_at_rparen: bool,
    ) -> Result<AstNode, RegexError> {
        let mut branches = Vec::new();
        loop {
            // Each branch may be empty (e.g. `|a` or `a|`); `parse_concat` yields `AstNode::Empty`.
            branches.push(self.parse_concat(flags, stop_at_rparen)?);
            // Skip `(?x)` whitespace/comments before checking for the alternation bar.
            self.skip_comments(*flags);
            if self.peek_char() == Some('|') {
                let _ = self.next_char();
                continue;
            }
            break;
        }
        // Inside a parenthesized group, hitting EOF without `)` means the group was never closed.
        if stop_at_rparen && self.peek_char() != Some(')') {
            return Err(RegexError::syntax(
                format!("Unclosed group near index {}", self.pos),
                Some(self.pos),
            ));
        }
        // Collapse single-branch alternations to avoid redundant AST wrappers.
        Ok(match branches.len() {
            0 => AstNode::Empty,
            1 => branches.into_iter().next().unwrap_or(AstNode::Empty),
            _ => AstNode::Alternation(branches),
        })
    }

    /// Parses a sequence of quantified atoms up to `|`, `)` (if `stop_at_rparen`), or EOF.
    ///
    /// Standalone inline flag directives (e.g., `(?i)`) evaluate to [`AstNode::Empty`]
    /// while mutating `flags` in place for subsequent atoms; those `Empty` nodes are
    /// omitted from the resulting concatenation vector.
    ///
    /// # Arguments
    ///
    /// * `flags` - Mutable active [`Flags`] for the current group or top-level scope.
    /// * `stop_at_rparen` - When `true`, `)` cleanly ends the concatenation; when `false`,
    ///   an unescaped `)` raises an unmatched-closing-parenthesis [`RegexError`].
    ///
    /// # Returns
    ///
    /// [`AstNode::Empty`] if no non-empty nodes were parsed, the sole node when length
    /// is 1, or [`AstNode::Concat`] otherwise.
    ///
    /// # Errors
    ///
    /// Returns [`RegexError`] on an unmatched `)` at top level or any error from
    /// atom or quantifier parsing.
    fn parse_concat(
        &mut self,
        flags: &mut Flags,
        stop_at_rparen: bool,
    ) -> Result<AstNode, RegexError> {
        let mut nodes = Vec::new();
        loop {
            // Skip `(?x)` whitespace/comments before inspecting the next token.
            self.skip_comments(*flags);
            let Some(ch) = self.peek_char() else {
                break;
            };
            // Alternation delimiter ends the current branch without consuming `|`.
            if ch == '|' {
                break;
            }
            // Closing parenthesis ends the group body if inside `(...)`, else is stray.
            if ch == ')' {
                if stop_at_rparen {
                    break;
                }
                return Err(RegexError::syntax(
                    format!("Unmatched closing ')' near index {}", self.pos),
                    Some(self.pos),
                ));
            }
            // Parse one primary atom followed by an optional quantifier (`*`, `+`, `?`, `{n,m}`).
            let atom_offset = self.pos;
            let atom = self.parse_atom(flags)?;
            self.skip_comments(*flags);
            let node = self.maybe_parse_quantifier(atom, atom_offset, *flags)?;
            // Omit `AstNode::Empty` (e.g., standalone `(?i)` flag toggles) from concat chains.
            if !matches!(node, AstNode::Empty) {
                nodes.push(node);
            }
        }
        // Collapse 0- or 1-element sequences to keep the AST compact.
        Ok(match nodes.len() {
            0 => AstNode::Empty,
            1 => nodes.into_iter().next().unwrap_or(AstNode::Empty),
            _ => AstNode::Concat(nodes),
        })
    }

    /// Parses a single unquantified atom at `self.pos`.
    ///
    /// Dispatches unescaped metacharacters (`.`, `^`, `$`, `(`, `[`, `\`), rejects
    /// leading unattached quantifier characters (`*`, `+`, `?`, `{`), and converts
    /// ordinary characters into [`AstNode::Literal`] with `flags.case_insensitive`
    /// baked in.
    ///
    /// # Arguments
    ///
    /// * `flags` - Mutable active [`Flags`]; only standalone inline flag groups
    ///   (`(?i)`, etc.) mutate `flags`, while atoms read the active flag values.
    ///
    /// # Returns
    ///
    /// The parsed unquantified [`AstNode`].
    ///
    /// # Errors
    ///
    /// Returns [`RegexError`] at EOF, on dangling quantifier metacharacters, or when
    /// a sub-parser (`parse_group`, `parse_char_class`, `parse_escape_atom`) fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Primary regex atoms, `.` dotall semantics, and `^`/`$` anchors
    fn parse_atom(&mut self, flags: &mut Flags) -> Result<AstNode, RegexError> {
        let offset = self.pos;
        let ch = self.peek_char().ok_or_else(|| {
            RegexError::syntax(
                format!("Unexpected end of pattern at {offset}"),
                Some(offset),
            )
        })?;

        match ch {
            // Unescaped quantifiers without a preceding atom are syntax errors.
            '*' | '+' | '?' => Err(RegexError::syntax(
                format!("Dangling meta character '{ch}' near index {offset}"),
                Some(offset),
            )),
            // Bare `{` outside a quantifier position is rejected strictly (Java/DFDL rule).
            '{' => Err(RegexError::syntax(
                format!("Illegal repetition near index {offset}"),
                Some(offset),
            )),
            // `.` resolves to `[^\n\r]` under XSD 1.0 Appendix F, or `dot_class(flags.dotall)` under DFDL §19 (`AUD-M10`).
            '.' => {
                let _ = self.next_char();
                let cls = if self.flavor == RegexFlavor::Xsd10 {
                    xsd_dot()
                } else {
                    dot_class(flags.dotall)
                };
                Ok(AstNode::Class(cls))
            }
            // `^` and `$` are literal characters in XSD 1.0 Appendix F (allowing quantifiers like
            // `$+` and `^{2}`), and line anchors capturing `(?m)` state in DFDL §19 (`R2-H02`).
            '^' => {
                let _ = self.next_char();
                if self.flavor == RegexFlavor::Xsd10 {
                    Ok(AstNode::Literal {
                        ch: '^',
                        case_insensitive: false,
                    })
                } else {
                    Ok(AstNode::Anchor(AnchorKind::StartOfLine {
                        multiline: flags.multiline,
                    }))
                }
            }
            '$' => {
                let _ = self.next_char();
                if self.flavor == RegexFlavor::Xsd10 {
                    Ok(AstNode::Literal {
                        ch: '$',
                        case_insensitive: false,
                    })
                } else {
                    Ok(AstNode::Anchor(AnchorKind::EndOfLine {
                        multiline: flags.multiline,
                    }))
                }
            }
            // Delegate structured constructs to specialized recursive-descent sub-parsers.
            '(' => self.parse_group(flags),
            '[' => self.parse_char_class(*flags),
            '\\' => self.parse_escape_atom(*flags),
            // Any other scalar is a literal character carrying the current `(?i)` flag.
            other => {
                let _ = self.next_char();
                Ok(AstNode::Literal {
                    ch: other,
                    case_insensitive: flags.case_insensitive,
                })
            }
        }
    }

    /// Checks whether a quantifier (`*`, `+`, `?`, `{n,m}`) follows `atom` and wraps it.
    ///
    /// Also parses optional reluctance (`?`) or possessiveness (`+`) modifiers, forbids
    /// quantifying zero-width anchors or empty flag toggles, and rejects consecutive
    /// ungrouped quantifiers (such as `a**` or `a+{2}`).
    ///
    /// # Arguments
    ///
    /// * `atom` - The already-parsed target [`AstNode`] to potentially wrap in [`AstNode::Repetition`].
    /// * `atom_offset` - 0-based UTF-8 byte offset where `atom` began.
    /// * `flags` - Active [`Flags`] (used to skip `(?x)` comments between quantifier tokens).
    ///
    /// # Returns
    ///
    /// `atom` unchanged when no quantifier follows, or [`AstNode::Repetition`] wrapping `atom`.
    ///
    /// # Errors
    ///
    /// Returns [`RegexError`] (`InvalidSyntax`) if an anchor or empty inline-flag directive
    /// is quantified, if a brace quantifier `{...}` is malformed, or if another quantifier
    /// immediately follows the parsed quantifier.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Greedy, reluctant (`?`), and possessive (`+`) quantifiers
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

        // Decode the base repetition bounds `(min, max)` if a quantifier token is present.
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
            // Any non-quantifier character leaves `atom` unquantified.
            _ => return Ok(atom),
        };

        // Anchors (`^`, `$`, `\b`, ...) and empty inline flag toggles (`(?i)`) cannot be quantified.
        if matches!(atom, AstNode::Empty | AstNode::Anchor(_)) {
            let symbol = if ch == '{' { '{' } else { ch };
            return Err(RegexError::syntax(
                format!("Dangling meta character '{symbol}' near index {q_offset}"),
                Some(q_offset),
            ));
        }

        let _ = atom_offset;
        // Allow `(?x)` whitespace/comments between the base quantifier and `?`/`+` modifier.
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

    /// Parses a counted closure `{n}`, `{n,}`, or `{n,m}` strictly without interior whitespace.
    ///
    /// Expects `self.pos` to point at the opening `{`. Unlike literal-fallback regex
    /// engines, Java/DFDL rejects malformed `{...}` sequences (missing digits, spaces,
    /// missing `}`, `u32` overflow, or `max < min`) as syntax errors.
    ///
    /// # Arguments
    ///
    /// * `brace_offset` - 0-based UTF-8 byte offset of `{` for error diagnostics.
    ///
    /// # Returns
    ///
    /// A `(min, max)` tuple where `max` is `Some(min)` for `{n}`, `None` for `{n,}`,
    /// and `Some(m)` for `{n,m}` with `m >= n`.
    ///
    /// # Errors
    ///
    /// Returns [`RegexError`] (`InvalidSyntax`) on missing/overflowing bounds, unclosed
    /// braces, interior whitespace, or inverted ranges (`max < min`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Strict brace quantifier syntax
    fn parse_brace_quantifier(
        &mut self,
        brace_offset: usize,
    ) -> Result<(u32, Option<u32>), RegexError> {
        let _ = self.next_char(); // consume '{'
                                  // Minimum repetition count must begin immediately after `{` with >= 1 ASCII digit.
        let Some(min) = self.read_decimal_u32() else {
            return Err(RegexError::syntax(
                format!("Illegal repetition near index {brace_offset}"),
                Some(brace_offset),
            ));
        };

        match self.peek_char() {
            // Exact repetition `{n}`.
            Some('}') => {
                let _ = self.next_char();
                Ok((min, Some(min)))
            }
            Some(',') => {
                let _ = self.next_char();
                match self.peek_char() {
                    // Unbounded repetition `{n,}`.
                    Some('}') => {
                        let _ = self.next_char();
                        Ok((min, None))
                    }
                    // Bounded range `{n,m}`.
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
                        // Upper bound must not be smaller than lower bound.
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

    /// Reads one or more ASCII decimal digits into a `u32`.
    ///
    /// # Returns
    ///
    /// `Some(value)` if at least one ASCII digit was parsed without overflowing `u32`,
    /// or `None` if no digit was present at `self.pos` or multiplication/addition overflowed.
    fn read_decimal_u32(&mut self) -> Option<u32> {
        let mut val: u32 = 0;
        let mut saw_digit = false;
        while let Some(d) = self.peek_char() {
            let Some(digit) = d.to_digit(10) else {
                break;
            };
            saw_digit = true;
            // Abort immediately on `u32` overflow rather than wrapping or saturating.
            val = val.checked_mul(10)?.checked_add(digit)?;
            let _ = self.next_char();
        }
        saw_digit.then_some(val)
    }

    /// Parses any parenthesized group `(...)` or `(?...)` construct starting at `(`.
    ///
    /// Increments nesting depth against `self.max_depth`. Plain `(...)` allocates a
    /// 1-based capturing group index and clones `parent_flags` so inline flag toggles
    /// inside the group remain lexically scoped to the group body. Constructs beginning
    /// with `(?` delegate to [`Self::parse_special_group`].
    ///
    /// # Arguments
    ///
    /// * `parent_flags` - Mutable enclosing [`Flags`]; only standalone inline flag toggles
    ///   (`(?imsx-imsx)`) handled via `parse_special_group` mutate `parent_flags`.
    ///
    /// # Returns
    ///
    /// An [`AstNode::Group`], [`AstNode::NonCapturingGroup`], [`AstNode::AtomicGroup`],
    /// [`AstNode::Lookaround`], or [`AstNode::Empty`] (for standalone flag toggles).
    ///
    /// # Errors
    ///
    /// Returns [`RegexError`] if nesting exceeds `self.max_depth`, `capture_count`
    /// overflows `usize`, the group is unclosed, or the group body fails to parse.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Capturing, non-capturing, atomic, named, and lookaround groups
    fn parse_group(&mut self, parent_flags: &mut Flags) -> Result<AstNode, RegexError> {
        let open_offset = self.pos;
        let _ = self.next_char(); // consume '('
        self.enter_nesting(open_offset)?;

        let result = if self.peek_char() == Some('?') {
            let _ = self.next_char(); // consume '?'
            self.parse_special_group(open_offset, parent_flags)
        } else {
            // Allocate the next 1-based capturing group slot before parsing the body so
            // nested capturing groups receive higher indices in left-to-right opening order.
            self.capture_count = self.capture_count.checked_add(1).ok_or_else(|| {
                RegexError::syntax("Too many capturing groups", Some(open_offset))
            })?;
            let index = self.capture_count;
            // Isolate flag mutations made inside `(...)` from the enclosing scope.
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

    /// Parses constructs beginning with `(?` after `(` and `?` have been consumed.
    ///
    /// Handles (in prefix-matching order):
    /// - `(?#...)` — rejected as a Table 68 disallowed construct (`DisallowedConstruct`),
    /// - `(?:...)` — non-capturing group with isolated flags,
    /// - `(?>...)` — atomic (possessive) non-backtracking group,
    /// - `(?=...)` / `(?!...)` — positive/negative lookahead assertions,
    /// - `(?<=...)` / `(?<!...)` — positive/negative lookbehind assertions (checked before `<`),
    /// - `(?<name>...)` — named capturing group, and
    /// - `(?flags)` / `(?flags:...)` — inline mode modifiers via [`Self::parse_inline_flags_group`].
    ///
    /// # Arguments
    ///
    /// * `open_offset` - 0-based UTF-8 byte offset of the opening `(`.
    /// * `parent_flags` - Mutable enclosing [`Flags`], mutated only by standalone `(?flags)`.
    ///
    /// # Returns
    ///
    /// The parsed group, lookaround, or [`AstNode::Empty`] node.
    ///
    /// # Errors
    ///
    /// Returns [`RegexError`] for disallowed `(?#...)` or Table 68 flags, duplicate group
    /// names, capture-count overflow, invalid group names, or unclosed groups.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Table 68 disallowed `(?#...)` comments and extended group constructs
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

        // Non-capturing group `(?:...)` isolates any inner inline flags.
        if self.starts_with(":") {
            let _ = self.next_char();
            let mut inner_flags = *parent_flags;
            let body = self.parse_alternation(&mut inner_flags, true)?;
            self.expect_rparen(open_offset)?;
            return Ok(AstNode::NonCapturingGroup(Box::new(body)));
        }

        // Atomic group `(?>...)` isolates inner flags and commits once matched.
        if self.starts_with(">") {
            let _ = self.next_char();
            let mut inner_flags = *parent_flags;
            let body = self.parse_alternation(&mut inner_flags, true)?;
            self.expect_rparen(open_offset)?;
            return Ok(AstNode::AtomicGroup(Box::new(body)));
        }

        // Zero-width positive lookahead `(?=...)`.
        if self.starts_with("=") {
            let _ = self.next_char();
            return self.parse_lookaround_body(
                open_offset,
                LookaroundKind::PositiveLookahead,
                *parent_flags,
            );
        }

        // Zero-width negative lookahead `(?!...)`.
        if self.starts_with("!") {
            let _ = self.next_char();
            return self.parse_lookaround_body(
                open_offset,
                LookaroundKind::NegativeLookahead,
                *parent_flags,
            );
        }

        // Lookbehind prefixes (`<=`, `<!`) must be tested before `<` (named capturing group).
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

        // Named capturing group `(?<name>...)`: allocates a 1-based index and registers `name`.
        if self.starts_with("<") {
            let _ = self.next_char();
            let name = self.read_group_name(open_offset)?;
            self.capture_count = self.capture_count.checked_add(1).ok_or_else(|| {
                RegexError::syntax("Too many capturing groups", Some(open_offset))
            })?;
            let index = self.capture_count;
            // Reject duplicate group names so `\k<name>` always resolves unambiguously.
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

    /// Consumes a required closing `)` for a group opened at `open_offset`.
    ///
    /// # Arguments
    ///
    /// * `open_offset` - 0-based UTF-8 byte offset of the matching `(` for diagnostics.
    ///
    /// # Returns
    ///
    /// `Ok(())` when `)` was consumed.
    ///
    /// # Errors
    ///
    /// Returns [`RegexError`] (`InvalidSyntax`) anchored at `open_offset` if EOF or
    /// any character other than `)` is encountered.
    fn expect_rparen(&mut self, open_offset: usize) -> Result<(), RegexError> {
        if self.next_char() != Some(')') {
            return Err(RegexError::syntax(
                format!("Unclosed group near index {open_offset}"),
                Some(open_offset),
            ));
        }
        Ok(())
    }

    /// Parses the sub-pattern body of a lookahead or lookbehind assertion.
    ///
    /// Clones `parent_flags` so any inline mode switches inside the assertion do not
    /// affect the enclosing pattern. Bounded-length validation for lookbehinds is
    /// deferred to the compiler pass.
    ///
    /// # Arguments
    ///
    /// * `open_offset` - 0-based UTF-8 byte offset of the opening `(`.
    /// * `kind` - Specific [`LookaroundKind`] (positive/negative, ahead/behind).
    /// * `parent_flags` - Active [`Flags`] inherited by the lookaround body.
    ///
    /// # Returns
    ///
    /// An [`AstNode::Lookaround`] wrapping the parsed body.
    ///
    /// # Errors
    ///
    /// Returns [`RegexError`] if the body fails to parse or the closing `)` is missing.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Zero-width lookahead and lookbehind assertions
    fn parse_lookaround_body(
        &mut self,
        open_offset: usize,
        kind: LookaroundKind,
        parent_flags: Flags,
    ) -> Result<AstNode, RegexError> {
        // Clone flags so toggles inside the lookaround cannot leak to outer atoms.
        let mut inner_flags = parent_flags;
        let body = self.parse_alternation(&mut inner_flags, true)?;
        self.expect_rparen(open_offset)?;
        Ok(AstNode::Lookaround {
            kind,
            sub: Box::new(body),
        })
    }

    /// Reads a Java/ICU named capturing group identifier `<name>` after `<` was consumed.
    ///
    /// Enforces Java 7+ group-name syntax: the first character must be an ASCII letter
    /// (`[A-Za-z]`), subsequent characters must be ASCII alphanumerics (`[A-Za-z0-9]`),
    /// and the identifier must be closed by `>`.
    ///
    /// # Arguments
    ///
    /// * `open_offset` - 0-based UTF-8 byte offset of the opening `(` for unclosed-group diagnostics.
    ///
    /// # Returns
    ///
    /// The parsed group name without surrounding `<` and `>` delimiters.
    ///
    /// # Errors
    ///
    /// Returns [`RegexError`] (`InvalidSyntax`) if EOF is reached before `>`, if the
    /// name is empty or starts with a non-alphabetic character, or if an invalid
    /// character appears before `>`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Java 7+ named capturing groups `(?<name>...)`
    fn read_group_name(&mut self, open_offset: usize) -> Result<String, RegexError> {
        let mut name = String::new();
        let Some(first) = self.peek_char() else {
            return Err(RegexError::syntax(
                format!("Unclosed named group near index {open_offset}"),
                Some(open_offset),
            ));
        };
        // First character must be an ASCII letter (rejects empty `<>` and leading digits).
        if !first.is_ascii_alphabetic() {
            return Err(RegexError::syntax(
                format!(
                    "Invalid capturing group name starting with '{first}' near index {}",
                    self.pos
                ),
                Some(self.pos),
            ));
        }
        name.push(first);
        let _ = self.next_char();
        while let Some(ch) = self.peek_char() {
            // Closing `>` terminates the group name cleanly.
            if ch == '>' {
                let _ = self.next_char();
                return Ok(name);
            }
            if ch.is_ascii_alphanumeric() {
                name.push(ch);
                let _ = self.next_char();
            } else {
                return Err(RegexError::syntax(
                    format!(
                        "Invalid character '{ch}' in capturing group name near index {}",
                        self.pos
                    ),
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
    ///
    /// Marks `self.has_inline_flags = true`. Supports enabling/disabling `i`
    /// (`case_insensitive`), `m` (`multiline`), `s` (`dotall`), and `x` (`comments`).
    /// Rejects DFDL Section 19 Table 68 disallowed flags (`d`, `u`, `U`, `w`), duplicate
    /// `-` separators, and empty constructs (`(?)`, `(?:)` already handled earlier).
    ///
    /// # Arguments
    ///
    /// * `open_offset` - 0-based UTF-8 byte offset of the opening `(`.
    /// * `parent_flags` - Mutable enclosing [`Flags`]; updated in place when terminated
    ///   by `)`, or left unmodified when scoped to a `:...)` non-capturing body.
    ///
    /// # Returns
    ///
    /// [`AstNode::Empty`] for a standalone toggle `(?flags)`, or
    /// [`AstNode::NonCapturingGroup`] for a scoped flag group `(?flags:...)`.
    ///
    /// # Errors
    ///
    /// Returns [`RegexError`] (`DisallowedConstruct`) for `d`, `u`, `U`, `w`, or
    /// [`RegexError`] (`InvalidSyntax`) for unclosed groups, duplicate `-`, or
    /// unrecognized flag characters.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Supported mode modifiers (`i`, `m`, `s`, `x`) and Table 68 disallowed flags (`d`, `u`, `U`, `w`)
    fn parse_inline_flags_group(
        &mut self,
        open_offset: usize,
        parent_flags: &mut Flags,
    ) -> Result<AstNode, RegexError> {
        self.has_inline_flags = true;
        let mut new_flags = *parent_flags;
        // Flags before `-` enable modes (`true`); flags after `-` disable them (`false`).
        let mut enabling = true;
        // Guards against empty constructs like `(?)`.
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
                // Switch polarity from enabling to disabling; only one `-` is allowed.
                '-' => {
                    if !enabling {
                        return Err(RegexError::syntax(
                            format!(
                                "Invalid duplicate '-' in inline flags near index {flag_offset}"
                            ),
                            Some(flag_offset),
                        ));
                    }
                    enabling = false;
                    saw_any = true;
                    let _ = self.next_char();
                }
                // Java/ICU flags `d` (UNIX_LINES), `u` (UNICODE_CASE), `U` (UNICODE_CHARACTER_CLASS),
                // and `w` (UWORD) are explicitly forbidden by DFDL Section 19 Table 68.
                'd' | 'u' | 'U' | 'w' => {
                    return Err(RegexError::disallowed(
                        format!(
                            "Inline flag '(?{ch})' near index {flag_offset} is disallowed by DFDL Section 19 Table 68"
                        ),
                        open_offset,
                    ));
                }
                // Standalone toggle `(?flags)`: apply updated flags to the enclosing scope.
                ')' if saw_any => {
                    let _ = self.next_char();
                    *parent_flags = new_flags;
                    return Ok(AstNode::Empty);
                }
                // Scoped flag group `(?flags:...)`: apply `new_flags` only inside the group body.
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

/// Resolves all [`AstNode::NamedBackref`] nodes in place into indexed [`AstNode::Backref`] nodes.
///
/// Uses an explicit iterative work stack instead of recursion so deeply nested ASTs
/// cannot overflow the call stack during post-parse resolution. Running this after the
/// entire pattern is parsed permits forward references where `\k<name>` precedes `(?<name>...)`
/// in pattern source order, while still rejecting undefined group names.
///
/// # Arguments
///
/// * `node` - Root [`AstNode`] of the parsed pattern to mutate in place.
/// * `named_groups` - Complete mapping of declared group names to 1-based capture indices.
///
/// # Returns
///
/// `Ok(())` once every [`AstNode::NamedBackref`] has been rewritten to [`AstNode::Backref`].
///
/// # Errors
///
/// Returns [`RegexError`] (`InvalidBackreference`) anchored at the backreference's
/// `offset` if a referenced group name is absent from `named_groups`.
///
/// # Normative References
///
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Named backreferences `\k<name>`
fn resolve_named_backrefs(
    node: &mut AstNode,
    named_groups: &BTreeMap<String, usize>,
) -> Result<(), RegexError> {
    // Explicit depth-first traversal stack avoids call-stack recursion proportional to AST depth.
    let mut stack = Vec::new();
    stack.push(node);
    while let Some(curr) = stack.pop() {
        match curr {
            // Rewrite `\k<name>` into an indexed `Backref` while preserving `case_insensitive`.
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
            // Push all children of multi-branch container nodes onto the work stack.
            AstNode::Concat(subs) | AstNode::Alternation(subs) => {
                for s in subs.iter_mut() {
                    stack.push(s);
                }
            }
            // Push the single inner subtree of wrapper nodes onto the work stack.
            AstNode::Group { sub, .. }
            | AstNode::NonCapturingGroup(sub)
            | AstNode::AtomicGroup(sub)
            | AstNode::Repetition { sub, .. }
            | AstNode::Lookaround { sub, .. } => {
                stack.push(sub.as_mut());
            }
            // Leaf nodes carry no child subtrees or unresolved named backreferences.
            AstNode::Empty
            | AstNode::Literal { .. }
            | AstNode::Class(_)
            | AstNode::Anchor(_)
            | AstNode::Backref { .. } => {}
        }
    }
    Ok(())
}
