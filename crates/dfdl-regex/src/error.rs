//! Diagnostic types for DFDL 1.0 Section 19 regular expression compilation and matching.
//!
//! # Architecture Role
//!
//! This module defines the structured error and warning types shared across the
//! `#![no_std]` + `alloc` `dfdl-regex` pipeline:
//! - Compile-time errors ([`RegexError`], classified by [`RegexErrorKind`]) emitted by the
//!   parser (`parser`) and bytecode compiler (`compiler`).
//! - Compile-time non-fatal portability warnings ([`RegexWarning`]) collected during parsing
//!   and surfaced on compiled patterns.
//! - Runtime VM safety errors ([`MatchError`]) raised during backtracking execution (`vm`)
//!   when step budgets, lookaround nesting limits, or backtrack stack capacities are exceeded.
//!
//! # Key Invariants
//!
//! - All pattern offsets (`offset`) are 0-based UTF-8 byte indices into the source pattern
//!   string (consistent with Rust `&str` slicing).
//! - Diagnostic messages preserve Java-style `"near index <n>"` phrasing when originating
//!   from pattern positions so DFDL schema diagnostics remain familiar to Daffodil users.
//! - `std::error::Error` implementations are conditionally compiled only when the `std`
//!   feature is enabled, preserving `#![no_std]` compatibility.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570074) — Regular expressions in DFDL properties
//! - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — DFDL Regular Expression language subset and Table 68 restrictions
//! - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) — Conformance and schema definition error handling
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/#regexs) — XSD regular expression baseline

use alloc::string::String;
use core::fmt;

/// Classification of compile-time errors emitted while parsing or compiling a DFDL regex.
///
/// Allows callers to match programmatically on the failure category without inspecting
/// human-readable message strings, and implements `Copy`, `Eq`, and `Hash` for compact
/// diagnostic matching and testing.
///
/// # Normative References
///
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Disallowed constructs (Table 68) and bounded lookbehind rules
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/#regexs) — Character class and property syntax
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RegexErrorKind {
    /// Construct explicitly disallowed by DFDL 1.0 Section 19 Table 68.
    ///
    /// Triggered by features excluded from the Java 7 / ICU common subset, such as
    /// `\N{...}`, `\X`, `\Uhhhhhhhh`, `(?#...)`, `(?w)`, `(?d)`, `(?u)`, `(?U)`,
    /// and `\p{java...}` property escapes.
    DisallowedConstruct,
    /// Syntactically invalid regular expression pattern.
    ///
    /// Emitted for malformed escapes, unclosed groups or character classes, invalid
    /// quantifier bounds, dangling metacharacters, or excess capturing groups.
    InvalidSyntax,
    /// Unknown or malformed Unicode property, script, block, or POSIX class name.
    ///
    /// Emitted when `\p{...}` / `\P{...}` or `[:...:]` names an unrecognized category
    /// or fails to resolve against the embedded Unicode tables.
    InvalidUnicodeProperty,
    /// Look-behind expression violates bounded-length or backreference constraints.
    ///
    /// DFDL / Java-style lookbehinds must have a statically bounded maximum character/byte
    /// length and cannot contain backreferences or overflow length bounds.
    InvalidLookbehind,
    /// Backreference refers to an undefined capture group number or group name.
    ///
    /// Emitted during post-parse validation when `\n` or `\k<name>` references a
    /// capturing group that was not declared in the pattern.
    InvalidBackreference,
    /// Pattern nesting depth exceeded [`crate::CompileOptions::max_nesting_depth`].
    ///
    /// Prevents stack overflow in the recursive-descent parser on deeply nested groups
    /// or nested character classes (`[...]`).
    NestingLimitExceeded,
    /// Internal backend compilation failure.
    ///
    /// Indicates an internal compiler invariant or resource limit was hit (such as
    /// loop counter, zero-width guard, capture slot overflow, or invalid patch PC).
    CompilationFailed,
}

/// Error produced during DFDL regular expression parsing, validation, or compilation.
///
/// Combines a structured [`RegexErrorKind`] tag, a human-readable diagnostic message, and
/// an optional 0-based UTF-8 byte offset pointing to the offending token in the input pattern.
///
/// # Normative References
///
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — DFDL Regular Expressions
/// - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) — Schema definition error reporting
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegexError {
    /// Error category classifying the compile-time failure.
    pub kind: RegexErrorKind,
    /// Human-readable diagnostic message (preserving Java-style index phrasing where relevant).
    pub message: String,
    /// Optional 0-based UTF-8 byte offset into the input pattern where the error occurred.
    ///
    /// `None` when the error applies globally (e.g., an internal compiler limit or overflow
    /// not tied to a single source token).
    pub offset: Option<usize>,
}

impl RegexError {
    /// Constructs a [`RegexError`] from its explicit category, message, and optional byte offset.
    ///
    /// # Arguments
    ///
    /// * `kind` - Classification of the compilation or parse failure.
    /// * `message` - Human-readable explanation of the error.
    /// * `offset` - Optional 0-based UTF-8 byte offset into the pattern string.
    ///
    /// # Returns
    ///
    /// A populated [`RegexError`] instance.
    #[must_use]
    pub fn new(kind: RegexErrorKind, message: impl Into<String>, offset: Option<usize>) -> Self {
        Self {
            kind,
            message: message.into(),
            offset,
        }
    }

    /// Creates a Table 68 disallowed-construct error anchored at a pattern byte offset.
    ///
    /// # Arguments
    ///
    /// * `message` - Diagnostic explaining which DFDL Table 68 rule was violated.
    /// * `offset` - 0-based UTF-8 byte offset of the disallowed construct.
    ///
    /// # Returns
    ///
    /// A [`RegexError`] with [`RegexErrorKind::DisallowedConstruct`] and `Some(offset)`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Table 68 disallowed regular expression constructs
    #[must_use]
    pub fn disallowed(message: impl Into<String>, offset: usize) -> Self {
        Self::new(RegexErrorKind::DisallowedConstruct, message, Some(offset))
    }

    /// Creates a syntax error at an optional pattern byte offset.
    ///
    /// # Arguments
    ///
    /// * `message` - Description of the malformed syntax token or grammar violation.
    /// * `offset` - Optional 0-based UTF-8 byte offset in the pattern (`None` if global).
    ///
    /// # Returns
    ///
    /// A [`RegexError`] with [`RegexErrorKind::InvalidSyntax`].
    #[must_use]
    pub fn syntax(message: impl Into<String>, offset: Option<usize>) -> Self {
        Self::new(RegexErrorKind::InvalidSyntax, message, offset)
    }

    /// Creates an invalid Unicode property error at a pattern byte offset.
    ///
    /// # Arguments
    ///
    /// * `message` - Description of the unknown or malformed `\p{...}` / `\P{...}` / POSIX class.
    /// * `offset` - 0-based UTF-8 byte offset of the property escape or class expression.
    ///
    /// # Returns
    ///
    /// A [`RegexError`] with [`RegexErrorKind::InvalidUnicodeProperty`] and `Some(offset)`.
    #[must_use]
    pub fn unicode_property(message: impl Into<String>, offset: usize) -> Self {
        Self::new(
            RegexErrorKind::InvalidUnicodeProperty,
            message,
            Some(offset),
        )
    }

    /// Creates an invalid lookbehind error at an optional byte offset.
    ///
    /// Used when a lookbehind sub-expression contains unbounded quantifiers, backreferences,
    /// or overflows maximum character-length bounds during compilation.
    ///
    /// # Arguments
    ///
    /// * `message` - Description of the lookbehind constraint violation.
    /// * `offset` - Optional 0-based UTF-8 byte offset of the lookbehind group or node.
    ///
    /// # Returns
    ///
    /// A [`RegexError`] with [`RegexErrorKind::InvalidLookbehind`].
    #[must_use]
    pub fn lookbehind(message: impl Into<String>, offset: Option<usize>) -> Self {
        Self::new(RegexErrorKind::InvalidLookbehind, message, offset)
    }

    /// Creates an invalid backreference error at an optional byte offset.
    ///
    /// # Arguments
    ///
    /// * `message` - Description naming the undefined capture index or group name.
    /// * `offset` - Optional 0-based UTF-8 byte offset of the backreference escape.
    ///
    /// # Returns
    ///
    /// A [`RegexError`] with [`RegexErrorKind::InvalidBackreference`].
    #[must_use]
    pub fn backreference(message: impl Into<String>, offset: Option<usize>) -> Self {
        Self::new(RegexErrorKind::InvalidBackreference, message, offset)
    }

    /// Creates a nesting-depth limit exceeded error formatted with Java-style index phrasing.
    ///
    /// # Arguments
    ///
    /// * `limit` - Maximum nesting depth configured via [`crate::CompileOptions::max_nesting_depth`].
    /// * `offset` - 0-based UTF-8 byte offset where nesting exceeded `limit`.
    ///
    /// # Returns
    ///
    /// A [`RegexError`] with [`RegexErrorKind::NestingLimitExceeded`] and `Some(offset)`.
    #[must_use]
    pub fn nesting_limit(limit: usize, offset: usize) -> Self {
        // Format using Java PatternSyntaxException-style "near index <offset>" wording.
        Self::new(
            RegexErrorKind::NestingLimitExceeded,
            alloc::format!(
                "Regular expression nesting exceeds limit of {limit} near index {offset}"
            ),
            Some(offset),
        )
    }

    /// Creates an internal compilation failure error without a source offset.
    ///
    /// # Arguments
    ///
    /// * `message` - Description of the internal compiler limit or invariant failure.
    ///
    /// # Returns
    ///
    /// A [`RegexError`] with [`RegexErrorKind::CompilationFailed`] and `offset: None`.
    #[must_use]
    pub fn compilation_failed(message: impl Into<String>) -> Self {
        // Internal backend limits (registers, patch PCs, capture slots) are not tied to one byte offset.
        Self::new(RegexErrorKind::CompilationFailed, message.into(), None)
    }

    /// Returns the error category classifying this diagnostic.
    ///
    /// # Returns
    ///
    /// The [`RegexErrorKind`] variant for this error.
    #[must_use]
    pub const fn kind(&self) -> RegexErrorKind {
        self.kind
    }

    /// Returns the human-readable diagnostic message.
    ///
    /// # Returns
    ///
    /// A string slice borrowing `self.message`.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Returns the 0-based UTF-8 byte offset in the pattern, if known.
    ///
    /// # Returns
    ///
    /// `Some(byte_offset)` when a source location is available, or `None` for global errors.
    #[must_use]
    pub const fn offset(&self) -> Option<usize> {
        self.offset
    }
}

impl fmt::Display for RegexError {
    /// Formats the error by writing its pre-formatted diagnostic message directly.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // `self.message` already embeds index context when relevant, so avoid duplicating `offset`.
        f.write_str(&self.message)
    }
}

#[cfg(feature = "std")]
impl std::error::Error for RegexError {}

/// Non-fatal portability warning emitted during DFDL regular expression compilation.
///
/// Compilation still succeeds when warnings are emitted; callers can inspect them via
/// `DfdlRegex::warnings()` to flag constructs whose behavior may vary across DFDL engines.
///
/// # Normative References
///
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Portability advisory on `\w` and `\W`
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegexWarning {
    /// DFDL §19 warns that `\w` / `\W` differs between ICU and Java 7 Unicode definitions.
    ///
    /// Specifically, Java 7 `UNICODE_CHARACTER_CLASS` includes additional connector/joiner
    /// and symbol code points compared to older ICU definitions; DFDL recommends explicit
    /// `\p{...}` classes for strict cross-implementation portability.
    WordClassPortability {
        /// 0-based UTF-8 byte offset of `\w` or `\W` inside the source pattern.
        offset: usize,
    },
}

impl fmt::Display for RegexWarning {
    /// Formats the portability warning with its DFDL §19 rationale and 0-based byte index.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // Surface actionable remediation alongside the exact pattern byte index.
            Self::WordClassPortability { offset } => write!(
                f,
                "DFDL Section 19 Warning: '\\w'/'\\W' near index {offset} has inconsistent Unicode definitions between Java 7 and ICU; prefer explicit \\p{{...}} character classes"
            ),
        }
    }
}

/// Error produced during VM execution when matching a regular expression against input text.
///
/// Enforces deterministic safety bounds on the iterative backtracking bytecode VM so
/// pathological patterns or inputs cannot trigger exponential ReDoS stalls or unbounded
/// heap growth in `#![no_std]` + `alloc` environments.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatchError {
    /// Backtracking VM exceeded the configured step budget (ReDoS protection).
    ///
    /// Raised when the total executed VM instructions across a match attempt surpass `limit`.
    StepLimitExceeded {
        /// Maximum step budget allowed by [`crate::CompileOptions::max_steps`].
        limit: usize,
    },
    /// Nested lookaround assertions exceeded `MAX_LOOKAROUND_DEPTH`.
    ///
    /// Raised when recursive lookahead or lookbehind evaluation nests deeper than the
    /// VM's built-in recursion safety cap (`32` levels).
    LookaroundDepthExceeded {
        /// Maximum nested lookaround depth allowed during VM matching.
        limit: usize,
    },
    /// Backtracking stack or undo log exceeded configured capacity / allocation budget.
    ///
    /// Raised when pushing a backtrack choice frame or slot-undo record would exceed
    /// the VM's bounded vector capacity or fail fallible `try_reserve` allocation.
    BacktrackLimitExceeded {
        /// Maximum number of backtrack frames or undo entries permitted.
        limit: usize,
    },
}

impl fmt::Display for MatchError {
    /// Formats the VM execution error with the specific safety limit that was exceeded.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // Step budget exhaustion protects against catastrophic backtracking (ReDoS).
            Self::StepLimitExceeded { limit } => write!(
                f,
                "Regular expression evaluation exceeded step budget of {limit} steps"
            ),
            // Lookaround depth cap prevents unbounded sub-VM nesting.
            Self::LookaroundDepthExceeded { limit } => write!(
                f,
                "Regular expression lookaround nesting exceeded maximum depth of {limit}"
            ),
            // Backtrack/undo state cap bounds heap memory consumption per match.
            Self::BacktrackLimitExceeded { limit } => write!(
                f,
                "Regular expression backtracking state exceeded maximum capacity of {limit} entries"
            ),
        }
    }
}

#[cfg(feature = "std")]
impl std::error::Error for MatchError {}
