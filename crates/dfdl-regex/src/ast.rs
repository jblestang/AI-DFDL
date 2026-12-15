//! Abstract Syntax Tree (AST) for DFDL 1.0 Section 19 regular expressions.
//!
//! Models the full inclusive subset of Java 7+ and ICU regular expressions:
//! case/multiline/dotall/comments flags, nested and intersected character classes,
//! greedy/reluctant/possessive quantifiers, atomic groups, bounded lookbehind,
//! positive/negative lookahead, captures, and numbered/named backreferences.
//!
//! Normative reference: [DFDL 1.0 §6.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570074), [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229), [XML Schema 1.0 Regular Expressions](https://www.w3.org/TR/xmlschema-2/#regexs).

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use regex_syntax::hir::ClassUnicode;

use crate::error::RegexWarning;

/// Active inline flags within the current lexical scope of a pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Flags {
    /// `(?i)` — Unicode simple case-insensitive matching (`UNICODE_CASE` always on per §19).
    pub case_insensitive: bool,
    /// `(?m)` — `^` and `$` match around line terminators in addition to input boundaries.
    pub multiline: bool,
    /// `(?s)` — `.` matches any character including line terminators.
    pub dotall: bool,
    /// `(?x)` — ignores unescaped ASCII whitespace and `# ... \n` line comments.
    pub comments: bool,
}

/// Repetition greediness/backtracking modifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuantifierKind {
    /// Standard greedy matching (`*`, `+`, `?`, `{n,m}`): tries maximum matches first, backtracks if needed.
    Greedy,
    /// Reluctant / lazy matching (`*?`, `+?`, `??`, `{n,m}?`): tries minimum matches first.
    Reluctant,
    /// Possessive matching (`*+`, `++`, `?+`, `{n,m}+`): consumes greedily and discards backtrack frames.
    Possessive,
}

/// Zero-width lookaround assertion flavor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LookaroundKind {
    /// `(?=...)` — matches if sub-pattern matches starting at the current position.
    PositiveLookahead,
    /// `(?!...)` — matches if sub-pattern does NOT match starting at the current position.
    NegativeLookahead,
    /// `(?<=...)` — matches if sub-pattern matches ending at the current position.
    PositiveLookbehind,
    /// `(?<!...)` — matches if sub-pattern does NOT match ending at the current position.
    NegativeLookbehind,
}

/// Zero-width boundary anchor kinds supported by DFDL Section 19.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnchorKind {
    /// `^` — start of input, or after a line terminator when `multiline` is active.
    StartOfLine {
        /// Whether `(?m)` multiline mode is active at this anchor.
        multiline: bool,
    },
    /// `$` — end of input (or before final line terminator), or before any line terminator when `multiline` is active.
    EndOfLine {
        /// Whether `(?m)` multiline mode is active at this anchor.
        multiline: bool,
    },
    /// `\A` — strictly the beginning of input (offset 0).
    StartOfInput,
    /// `\z` — strictly the very end of input (offset `text.len()`).
    EndOfInput,
    /// `\Z` — end of input, or right before a single final line terminator (`\r\n` or single line terminator at EOF).
    EndOfInputLine,
    /// `\G` — end of the previous match (same as search start offset in single-match APIs).
    EndOfPrevMatch,
    /// `\b` — Unicode word boundary.
    WordBoundary,
    /// `\B` — Unicode non-word boundary.
    NonWordBoundary,
}

/// AST node representing a parsed construct of a DFDL Section 19 pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AstNode {
    /// Matches zero characters unconditionally.
    Empty,
    /// Matches a single Unicode scalar value (optionally under `UNICODE_CASE` folding).
    Literal {
        /// Expected character.
        ch: char,
        /// Whether Unicode simple case folding applies.
        case_insensitive: bool,
    },
    /// Matches a single Unicode scalar value belonging to a resolved character class.
    Class(ClassUnicode),
    /// Zero-width boundary assertion.
    Anchor(AnchorKind),
    /// Sequential concatenation of sub-nodes.
    Concat(Vec<AstNode>),
    /// Ordered alternation (`A|B|C`), evaluated left-to-right.
    Alternation(Vec<AstNode>),
    /// Capturing group `(...)` or named capturing group `(?<name>...)`.
    Group {
        /// 1-based capture group index.
        index: usize,
        /// Inner AST node.
        sub: Box<AstNode>,
    },
    /// Non-capturing group `(?:...)` or scoped flag group `(?flags:...)`.
    NonCapturingGroup(Box<AstNode>),
    /// Atomic / independent non-capturing group `(?>...)`.
    AtomicGroup(Box<AstNode>),
    /// Bounded or unbounded repetition of a sub-node.
    Repetition {
        /// Repeated sub-expression.
        sub: Box<AstNode>,
        /// Minimum required repetitions.
        min: u32,
        /// Optional inclusive maximum repetitions (`None` means unbounded).
        max: Option<u32>,
        /// Greedy, reluctant, or possessive strategy.
        kind: QuantifierKind,
    },
    /// Zero-width lookaround assertion `(?=...)`, `(?!...)`, `(?<=...)`, `(?<!...)`.
    Lookaround {
        /// Lookaround direction and polarity.
        kind: LookaroundKind,
        /// Assertion sub-expression.
        sub: Box<AstNode>,
    },
    /// Numbered backreference `\1`..`\N` matching exact text captured by group `index`.
    Backref {
        /// 1-based capture group index.
        index: usize,
        /// Whether Unicode case-insensitive comparison applies.
        case_insensitive: bool,
    },
    /// Named backreference `\k<name>`, resolved to `Backref` once parsing finishes.
    NamedBackref {
        /// Target capture group name.
        name: String,
        /// Whether Unicode case-insensitive comparison applies.
        case_insensitive: bool,
        /// Pattern byte offset for diagnostics if undefined.
        offset: usize,
    },
}

/// Output produced by parsing a DFDL Section 19 regular expression pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedPattern {
    /// Root AST node of the entire pattern.
    pub root: AstNode,
    /// Total number of capturing groups (excluding group 0).
    pub capture_count: usize,
    /// Map from named capture group name to its 1-based capture index.
    pub named_groups: BTreeMap<String, usize>,
    /// Portability warnings collected during parsing (e.g. `\w` / `\W`).
    pub warnings: Vec<RegexWarning>,
    /// Whether any `(?flags)` or `(?flags:...)` inline flag construct appeared in the pattern.
    pub has_inline_flags: bool,
}
