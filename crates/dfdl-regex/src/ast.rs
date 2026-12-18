//! Abstract Syntax Tree (AST) for DFDL 1.0 Section 19 regular expressions.
//!
//! This module defines the intermediate representation produced by [`crate::parser::parse`]
//! and consumed by [`crate::compiler`] (for both DFDL Section 19 VM bytecode generation and
//! W3C XML Schema 1.0 `xs:pattern` validation). It models the full inclusive subset of
//! Java 7+ and ICU regular expressions: case/multiline/dotall/comments flags, nested and
//! intersected Unicode character classes, greedy/reluctant/possessive quantifiers, atomic
//! groups, bounded lookbehind, positive/negative lookahead, numbered/named captures, and
//! numbered/named backreferences.
//!
//! # Key Invariants
//! - **Eager flag resolution**: Lexical [`Flags`] (`(?flags)` and `(?flags:...)`) are
//!   applied during parsing and baked directly into leaf nodes (`Literal`, `Class`, `Anchor`,
//!   `Backref`, `NamedBackref`), so compilation does not need to maintain a flag stack.
//! - **1-based capture indexing**: Capture group indices in [`AstNode::Group`],
//!   [`AstNode::Backref`], and [`ParsedPattern::named_groups`] are 1-based
//!   (`1..=capture_count`); group `0` is reserved for the overall match span.
//! - **Named backreference resolution**: The parser resolves every [`AstNode::NamedBackref`]
//!   into an [`AstNode::Backref`] before returning [`ParsedPattern`]; any unresolved
//!   `NamedBackref` reaching the compiler is rejected as an error.
//! - **Static lookbehind validation**: Lookbehind length bounds are not enforced by the AST
//!   structure itself; they are checked downstream during compilation.
//!
//! # Normative References
//! - [DFDL 1.0 §6.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570074) — DFDL regular expressions
//! - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Regular Expression syntax and semantics
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/#regexs) — W3C XML Schema regular expressions

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use regex_syntax::hir::ClassUnicode;

use crate::error::RegexWarning;

/// Active inline flags within the current lexical scope of a pattern.
///
/// Flags default to all `false` at pattern start and are updated by standalone `(?flags)`
/// toggles (persisting for the remainder of the enclosing group) or scoped `(?flags:...)`
/// non-capturing groups. All flags are resolved during parsing rather than kept at runtime.
///
/// # Normative References
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Supported inline mode modifiers (`i`, `m`, `s`, `x`)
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

/// Repetition greediness and backtracking modifier for [`AstNode::Repetition`].
///
/// DFDL Section 19 permits all three quantifier kinds, whereas W3C XML Schema 1.0
/// (`xs:pattern`) validation rejects [`Self::Reluctant`] and [`Self::Possessive`].
///
/// # Normative References
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Greedy, reluctant, and possessive quantifiers
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/#regexs) — Standard greedy quantifiers only
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuantifierKind {
    /// Standard greedy matching (`*`, `+`, `?`, `{n,m}`): tries maximum matches first, backtracks if needed.
    Greedy,
    /// Reluctant / lazy matching (`*?`, `+?`, `??`, `{n,m}?`): tries minimum matches first.
    Reluctant,
    /// Possessive matching (`*+`, `++`, `?+`, `{n,m}+`): consumes greedily and discards backtrack frames.
    Possessive,
}

/// Zero-width lookaround assertion flavor for [`AstNode::Lookaround`].
///
/// Lookahead assertions inspect characters starting at the current cursor position;
/// lookbehind assertions inspect characters ending at the current cursor position and must
/// have statically bounded character widths. All lookarounds are disallowed in W3C XML
/// Schema `xs:pattern` mode.
///
/// # Normative References
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Zero-width lookahead and bounded lookbehind assertions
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
///
/// Anchors consume zero characters and evaluate conditions around the current UTF-8 byte
/// offset in the input text.
///
/// # Normative References
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Boundary matchers (`^`, `$`, `\A`, `\Z`, `\z`, `\G`, `\b`, `\B`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnchorKind {
    /// `^` — matches at byte offset `0`, or immediately after a line terminator when
    /// `multiline` is `true` (never between `\r` and `\n`, and never at EOF).
    StartOfLine {
        /// Whether `(?m)` multiline mode is active at this anchor.
        multiline: bool,
    },
    /// `$` — matches at EOF (`text.len()`), before a single final line terminator at EOF
    /// when `multiline` is `false`, or before any line terminator when `multiline` is `true`
    /// (never between `\r` and `\n`).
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
    /// `\G` — matches at the end of the previous match (equal to the search start byte offset
    /// in single-match APIs).
    EndOfPrevMatch,
    /// `\b` — Unicode word boundary (XOR of word-character status on the left and right scalar values).
    WordBoundary,
    /// `\B` — Unicode non-word boundary (negation of `\b`).
    NonWordBoundary,
}

/// AST node representing a parsed construct of a DFDL Section 19 pattern.
///
/// Each variant captures fully resolved parse-time semantics (lexical flags, character
/// classes, and capture group indices), except [`Self::NamedBackref`] which is resolved
/// into [`Self::Backref`] at the end of parsing.
///
/// # Normative References
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Regular expression constructs and semantics
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AstNode {
    /// Matches zero characters unconditionally (identity element for concatenation).
    Empty,
    /// Matches a single Unicode scalar value (optionally under `UNICODE_CASE` folding).
    Literal {
        /// Expected Unicode scalar value.
        ch: char,
        /// Whether Unicode simple case folding applies (`(?i)` active at parse time).
        case_insensitive: bool,
    },
    /// Matches a single Unicode scalar value belonging to a resolved character class
    /// (covering bracketed classes, `.`, `\d`/`\D`, `\s`/`\S`, `\w`/`\W`, and `\p{...}`/`\P{...}`).
    Class(ClassUnicode),
    /// Zero-width boundary assertion that succeeds or fails without advancing the cursor.
    Anchor(AnchorKind),
    /// Sequential concatenation of sub-nodes evaluated left-to-right.
    Concat(Vec<AstNode>),
    /// Ordered alternation (`A|B|C`), evaluated left-to-right with backtracking between branches.
    Alternation(Vec<AstNode>),
    /// Capturing group `(...)` or named capturing group `(?<name>...)` that records its matched span.
    Group {
        /// 1-based capture group index (`1..=capture_count`).
        index: usize,
        /// Inner AST node.
        sub: Box<AstNode>,
    },
    /// Non-capturing group `(?:...)` or scoped flag group `(?flags:...)`.
    NonCapturingGroup(Box<AstNode>),
    /// Atomic / independent non-capturing group `(?>...)` that discards inner backtrack frames once matched.
    AtomicGroup(Box<AstNode>),
    /// Bounded or unbounded repetition of a sub-node (`*`, `+`, `?`, `{n}`, `{n,}`, `{n,m}`).
    Repetition {
        /// Repeated sub-expression.
        sub: Box<AstNode>,
        /// Minimum required repetitions (`>= 0`).
        min: u32,
        /// Optional inclusive maximum repetitions (`None` means unbounded; `Some(m)` requires `m >= min`).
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
    /// Numbered backreference `\1`..`\N` matching the exact text previously captured by group `index`.
    Backref {
        /// 1-based capture group index (`>= 1`).
        index: usize,
        /// Whether Unicode simple case-insensitive comparison applies (`(?i)` active at parse time).
        case_insensitive: bool,
    },
    /// Named backreference `\k<name>`, resolved to [`Self::Backref`] before parsing returns.
    ///
    /// If any `NamedBackref` survives into compilation, it indicates an unvalidated AST and
    /// fails with a backreference error.
    NamedBackref {
        /// Target capture group name.
        name: String,
        /// Whether Unicode simple case-insensitive comparison applies (`(?i)` active at parse time).
        case_insensitive: bool,
        /// 0-based UTF-8 byte offset within the source pattern string for error diagnostics if undefined.
        offset: usize,
    },
}

/// Output produced by parsing a DFDL Section 19 regular expression pattern.
///
/// Returned by [`crate::parser::parse`] after syntax validation, named backreference
/// resolution, and portability warning collection.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570074) — DFDL regular expressions
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Pattern compilation and portability warnings
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedPattern {
    /// Root AST node of the entire pattern (with all `NamedBackref` nodes resolved).
    pub root: AstNode,
    /// Total number of capturing groups in the pattern (excluding implicit group `0`).
    pub capture_count: usize,
    /// Map from named capture group name (`(?<name>...)`) to its 1-based capture index.
    pub named_groups: BTreeMap<String, usize>,
    /// Non-fatal portability warnings collected during parsing (e.g. `\w` / `\W` locale differences).
    pub warnings: Vec<RegexWarning>,
    /// Whether any `(?flags)` or `(?flags:...)` inline flag construct appeared in the pattern.
    pub has_inline_flags: bool,
}
