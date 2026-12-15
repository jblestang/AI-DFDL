//! Diagnostic types for DFDL 1.0 Section 19 regular expression compilation and matching.
//!
//! Covers compile-time syntax errors, Table 68 disallowed-construct diagnostics,
//! Section 19 portability warnings (such as `\w` / `\W`), and runtime VM execution limits.
//!
//! Normative reference: [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229), [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234), [XML Schema 1.0 Regular Expressions](https://www.w3.org/TR/xmlschema-2/#regexs).

use alloc::string::String;
use core::fmt;

/// Classification of compile-time errors emitted while parsing or compiling a DFDL regex.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RegexErrorKind {
    /// Construct explicitly disallowed by DFDL 1.0 Section 19 Table 68
    /// (e.g. `\N{...}`, `\X`, `\Uhhhhhhhh`, `(?#...)`, `(?w)`, `(?d)`, `(?u)`, `(?U)`, `\p{java...}`).
    DisallowedConstruct,
    /// Syntactically invalid regular expression pattern.
    InvalidSyntax,
    /// Unknown or malformed Unicode property, script, block, or POSIX class name.
    InvalidUnicodeProperty,
    /// Look-behind expression violates bounded-length or backreference constraints.
    InvalidLookbehind,
    /// Backreference refers to an undefined capture group or group name.
    InvalidBackreference,
    /// Pattern nesting depth exceeded [`crate::CompileOptions::max_nesting_depth`].
    NestingLimitExceeded,
    /// Internal backend compilation failure.
    CompilationFailed,
}

/// Error produced during DFDL regular expression parsing, validation, or compilation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegexError {
    /// Error category.
    pub kind: RegexErrorKind,
    /// Human-readable diagnostic message (preserving Java-style index phrasing where relevant).
    pub message: String,
    /// Optional byte offset into the input pattern where the error occurred.
    pub offset: Option<usize>,
}

impl RegexError {
    /// Constructs a [`RegexError`] from its parts.
    #[must_use]
    pub fn new(kind: RegexErrorKind, message: impl Into<String>, offset: Option<usize>) -> Self {
        Self {
            kind,
            message: message.into(),
            offset,
        }
    }

    /// Creates a Table 68 disallowed-construct error.
    #[must_use]
    pub fn disallowed(message: impl Into<String>, offset: usize) -> Self {
        Self::new(RegexErrorKind::DisallowedConstruct, message, Some(offset))
    }

    /// Creates a syntax error at an optional pattern byte offset.
    #[must_use]
    pub fn syntax(message: impl Into<String>, offset: Option<usize>) -> Self {
        Self::new(RegexErrorKind::InvalidSyntax, message, offset)
    }

    /// Creates an invalid Unicode property error at a pattern byte offset.
    #[must_use]
    pub fn unicode_property(message: impl Into<String>, offset: usize) -> Self {
        Self::new(RegexErrorKind::InvalidUnicodeProperty, message, Some(offset))
    }

    /// Creates an invalid lookbehind error at an optional byte offset.
    #[must_use]
    pub fn lookbehind(message: impl Into<String>, offset: Option<usize>) -> Self {
        Self::new(RegexErrorKind::InvalidLookbehind, message, offset)
    }

    /// Creates an invalid backreference error at an optional byte offset.
    #[must_use]
    pub fn backreference(message: impl Into<String>, offset: Option<usize>) -> Self {
        Self::new(RegexErrorKind::InvalidBackreference, message, offset)
    }

    /// Creates a nesting-depth limit exceeded error.
    #[must_use]
    pub fn nesting_limit(limit: usize, offset: usize) -> Self {
        Self::new(
            RegexErrorKind::NestingLimitExceeded,
            alloc::format!("Regular expression nesting exceeds limit of {limit} near index {offset}"),
            Some(offset),
        )
    }

    /// Creates an internal compilation failure error.
    #[must_use]
    pub fn compilation_failed(message: impl Into<String>) -> Self {
        Self::new(RegexErrorKind::CompilationFailed, message.into(), None)
    }

    /// Returns the error category.
    #[must_use]
    pub const fn kind(&self) -> RegexErrorKind {
        self.kind
    }

    /// Returns the diagnostic message.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Returns the byte offset in the pattern, if known.
    #[must_use]
    pub const fn offset(&self) -> Option<usize> {
        self.offset
    }
}

impl fmt::Display for RegexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

#[cfg(feature = "std")]
impl std::error::Error for RegexError {}

/// Non-fatal portability warning emitted during DFDL regular expression compilation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegexWarning {
    /// DFDL §19 warns that `\w` / `\W` differs between ICU and Java 7 Unicode definitions.
    WordClassPortability {
        /// Byte offset of `\w` or `\W` inside the pattern.
        offset: usize,
    },
}

impl fmt::Display for RegexWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WordClassPortability { offset } => write!(
                f,
                "DFDL Section 19 Warning: '\\w'/'\\W' near index {offset} has inconsistent Unicode definitions between Java 7 and ICU; prefer explicit \\p{{...}} character classes"
            ),
        }
    }
}

/// Error produced during VM execution when matching a regular expression against input text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatchError {
    /// Backtracking VM exceeded the configured step budget (ReDoS protection).
    StepLimitExceeded {
        /// Maximum step budget allowed by [`crate::CompileOptions::max_steps`].
        limit: usize,
    },
    /// Nested lookaround assertions exceeded `MAX_LOOKAROUND_DEPTH`.
    LookaroundDepthExceeded {
        /// Maximum nested lookaround depth allowed during VM matching.
        limit: usize,
    },
    /// Backtracking stack or undo log exceeded configured capacity / allocation budget.
    BacktrackLimitExceeded {
        /// Maximum number of backtrack frames or undo entries permitted.
        limit: usize,
    },
}

impl fmt::Display for MatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StepLimitExceeded { limit } => write!(
                f,
                "Regular expression evaluation exceeded step budget of {limit} steps"
            ),
            Self::LookaroundDepthExceeded { limit } => write!(
                f,
                "Regular expression lookaround nesting exceeded maximum depth of {limit}"
            ),
            Self::BacktrackLimitExceeded { limit } => write!(
                f,
                "Regular expression backtracking state exceeded maximum capacity of {limit} entries"
            ),
        }
    }
}

#[cfg(feature = "std")]
impl std::error::Error for MatchError {}
