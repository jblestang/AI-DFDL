//! DFDL 1.0 Section 19 regular expression engine (`#![no_std]` + `alloc`).
//!
//! # Architecture Role
//! This crate provides the standalone regular expression frontend and execution VM for
//! DFDL 1.0 pattern matching (`dfdl:lengthKind="pattern"`, `dfdl:assert` / `dfdl:discriminator`
//! with `testKind="pattern"`) as well as W3C XML Schema 1.0 `xs:pattern` facet validation.
//! Compilation proceeds through a four-stage pipeline:
//! 1. [`parser`] tokenizes and parses the pattern into an [`ast::AstNode`] tree while enforcing
//!    nesting limits and Table 68 disallowed-construct rejections.
//! 2. [`compiler`] validates lookbehind bounds and optional XSD facet restrictions, then lowers
//!    the AST into a [`compiler::Program`] with a leading-character [`compiler::StartPrefilter`].
//! 3. [`unicode`] supplies `#![no_std]` case-folding, General Category, Script, Block, and POSIX tables.
//! 4. [`vm`] executes the bytecode on a bounded iterative backtracking machine with reusable
//!    [`RegexScratch`] buffers to eliminate per-match heap allocations.
//!
//! # Key Invariants
//! - Implements the inclusive subset common to Java 7+ and ICU regular expressions
//!   conforming to Unicode Technical Standard #18 Level 1, with `UNICODE_CASE` and
//!   `UNICODE_CHARACTER_CLASS` enabled by default as mandated by OGF DFDL 1.0 Section 19.
//! - All match spans and offsets are UTF-8 byte indices into the searched `&str` (`0..=text.len()`),
//!   always aligned on valid UTF-8 scalar boundaries.
//! - VM execution is strictly bounded against ReDoS and stack exhaustion via configurable step
//!   budgets ([`CompileOptions::max_steps`]), bounded lookaround recursion depth, and capped
//!   backtracking/undo stacks.
//! - DFDL character entities (e.g., `%SP;`, `%NL;`) are NOT expanded by this crate; callers
//!   must resolve entity syntax prior to compilation if operating on raw DFDL schema attributes.
//!
//! # Supported Features
//! - Strict enforcement of Table 68 disallowed constructs (`\N{...}`, `\X`, `\Uhhhhhhhh`,
//!   `(?#...)`, `(?w)`, `(?d)`, `(?u)`, `(?U)`, `\p{java...}`)
//! - Section 19 portability warnings for `\w` / `\W`
//! - Greedy, reluctant, and possessive quantifiers; atomic groups `(?>...)`
//! - Positive/negative lookahead and bounded-length lookbehind
//! - Capturing groups (numbered and `(?<name>...)`) with `\1` and `\k<name>` backreferences
//! - Nested character classes, `&&` intersection/subtraction, POSIX classes, and Unicode blocks
//! - Native `#![no_std]` ReDoS-bounded iterative backtracking bytecode VM (zero `regex` crate dependency)
//!
//! # Normative References
//! - [DFDL 1.0 §6.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570074) (DFDL Regular Expressions)
//! - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (`dfdl:assert` and `dfdl:discriminator`)
//! - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`dfdl:lengthKind="pattern"`)
//! - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) (Regular Expression Syntax & Table 68)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) and
//!   [XML Schema 1.0 Regular Expressions](https://www.w3.org/TR/xmlschema-2/#regexs).

#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

pub mod ast;
pub mod compiler;
pub mod error;
pub mod parser;
pub mod unicode;
pub mod vm;

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

pub use error::{MatchError, RegexError, RegexErrorKind, RegexWarning};

use compiler::{compile_ast, validate_xsd_pattern, Program};
use parser::parse;
use vm::{
    vm_match_anchored, vm_match_anchored_with_scratch,
    vm_match_anchored_with_scratch_and_eof_probe, vm_search_from, vm_search_from_with_scratch,
    VmScratch, VmSlots,
};

/// Reusable VM scratch buffer context shared across pattern evaluations.
///
/// Wraps the internal `VmScratch` frame stack, capture-slot vectors, loop counters,
/// and undo log used by the backtracking bytecode interpreter. Reusing a single
/// `RegexScratch` instance across repeated match calls avoids heap allocations on the
/// hot path, even when alternating between distinct [`DfdlRegex`] patterns with
/// different capture-group or repetition-counter counts (buffers grow on demand).
#[derive(Debug, Clone, Default)]
pub struct RegexScratch(VmScratch);

impl RegexScratch {
    /// Creates an empty [`RegexScratch`] reusable across any sequence of [`DfdlRegex`] evaluations.
    ///
    /// Buffers start unallocated and are dynamically sized on first execution via
    /// `VmScratch::prepare_for` to fit whichever compiled [`DfdlRegex`] is evaluated.
    ///
    /// # Returns
    /// A zero-allocation, default-initialized [`RegexScratch`] handle.
    #[must_use]
    pub const fn new() -> Self {
        Self(VmScratch::new())
    }
}

/// Default maximum parenthesis and character-class nesting depth allowed during parsing.
///
/// Limits recursive group (`(...)`, `(?:...)`, `(?=...)`) and nested character-class
/// (`[...]`) depth to prevent stack overflow during AST parsing and compilation.
pub const DEFAULT_MAX_NESTING_DEPTH: usize = 64;

/// Default maximum VM execution steps permitted per match attempt (ReDoS guard).
///
/// Each bytecode instruction dispatch consumes one step from this budget; exceeding it
/// aborts backtracking with [`MatchError::StepLimitExceeded`].
///
/// Aligned with `ResourceLimits::max_regex_steps` (`16_000_000`, calibrated for a full
/// 1 MiB `MAX_PATTERN_LOOKAHEAD_BYTES` scan at ~15 VM steps/byte). Callers enforcing a
/// tighter budget still clamp execution via `self.options.max_steps.min(max_steps)`.
pub const DEFAULT_MAX_STEPS: usize = 16_000_000;

/// Configuration limits controlling pattern compilation and backtracking execution.
///
/// Pass to [`DfdlRegex::with_options`] or [`DfdlRegex::xsd_with_options`] to tighten or
/// relax parser nesting limits and VM ReDoS step/stack budgets relative to the defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CompileOptions {
    /// Maximum allowed nesting depth for groups and character classes (1-based level count).
    pub max_nesting_depth: usize,
    /// Maximum VM execution steps allowed per search/match invocation before aborting.
    pub max_steps: usize,
    /// Maximum backtrack choice frames permitted on the VM backtrack stack (OOM guard).
    pub max_backtrack_frames: usize,
    /// Maximum undo-log entries permitted on the VM undo stack (OOM guard).
    pub max_undo_entries: usize,
}

impl Default for CompileOptions {
    /// Constructs default compilation and execution limits using bounded ReDoS/OOM caps.
    fn default() -> Self {
        Self {
            max_nesting_depth: DEFAULT_MAX_NESTING_DEPTH,
            max_steps: DEFAULT_MAX_STEPS,
            max_backtrack_frames: vm::DEFAULT_MAX_BACKTRACK_FRAMES,
            max_undo_entries: vm::DEFAULT_MAX_UNDO_ENTRIES,
        }
    }
}

impl CompileOptions {
    /// Derives bounded regex VM limits from an abstract caller work budget.
    ///
    /// Caps `max_steps` at `max_work` and scales backtrack/undo stack limits
    /// proportionally so embedded callers can bound both CPU and memory usage
    /// from a single `ResourceLimits::max_expression_work` budget.
    #[must_use]
    pub const fn for_work_budget(max_work: usize) -> Self {
        let frames = max_work >> 4;
        let max_backtrack_frames = if frames < 256 {
            256
        } else if frames > vm::DEFAULT_MAX_BACKTRACK_FRAMES {
            vm::DEFAULT_MAX_BACKTRACK_FRAMES
        } else {
            frames
        };
        let undo = max_work >> 3;
        let max_undo_entries = if undo < 512 {
            512
        } else if undo > vm::DEFAULT_MAX_UNDO_ENTRIES {
            vm::DEFAULT_MAX_UNDO_ENTRIES
        } else {
            undo
        };
        Self {
            max_nesting_depth: DEFAULT_MAX_NESTING_DEPTH,
            max_steps: max_work,
            max_backtrack_frames,
            max_undo_entries,
        }
    }
}

/// Byte-offset match span within an input `&str`.
///
/// Represents the half-open UTF-8 byte interval `[start..end)` matched by the overall
/// pattern or a specific capture group. Guaranteed to satisfy `start <= end` when
/// produced by the VM.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Match {
    /// Inclusive UTF-8 start byte offset (`0`-based).
    start: usize,
    /// Exclusive UTF-8 end byte offset (`0`-based, `>= start`).
    end: usize,
}

impl Match {
    /// Returns the inclusive `0`-based UTF-8 start byte offset of this match.
    ///
    /// # Returns
    /// Byte index of the first matched byte (or the zero-width match position when empty).
    #[must_use]
    pub const fn start(&self) -> usize {
        self.start
    }

    /// Returns the exclusive `0`-based UTF-8 end byte offset of this match.
    ///
    /// # Returns
    /// Byte index immediately after the last matched byte (excluding any trailing lookahead).
    #[must_use]
    pub const fn end(&self) -> usize {
        self.end
    }

    /// Returns the matched byte length (`end - start`).
    ///
    /// # Returns
    /// Number of UTF-8 bytes spanned by this match (`0` for zero-width matches).
    #[must_use]
    pub const fn len(&self) -> usize {
        // Use saturating subtraction to keep the `const fn` total even for arbitrary offsets.
        self.end.saturating_sub(self.start)
    }

    /// Returns `true` if the match consumed zero bytes (`start >= end`).
    ///
    /// # Returns
    /// `true` for zero-width matches (e.g., anchors or `a*` matching an empty prefix).
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.start >= self.end
    }

    /// Extracts the matched slice from `text` safely without panicking.
    ///
    /// # Arguments
    /// - `text`: The exact input `&str` against which this [`Match`] was computed.
    ///
    /// # Returns
    /// The matched `&str` slice `text[start..end]`, or `""` if offsets are out of bounds
    /// or fall off a UTF-8 character boundary (e.g., if passed a mismatched `text`).
    #[must_use]
    pub fn as_str<'t>(&self, text: &'t str) -> &'t str {
        text.get(self.start..self.end).unwrap_or("")
    }
}

/// Capture group offsets extracted from a successful regex match.
///
/// Stores paired `(start, end)` UTF-8 byte offsets in `slots` for group `0` (overall match)
/// followed by numbered capturing groups `1..N`, together with a lookup map for named groups
/// declared via `(?<name>...)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Captures {
    /// Flat slot vector where group `i` occupies `slots[2 * i]` (start) and `slots[2 * i + 1]` (end).
    slots: Vec<Option<usize>>,
    /// Mapping from capture group name (`(?<name>...)`) to `1`-based group index.
    named_groups: BTreeMap<String, usize>,
}

impl Captures {
    /// Returns the match span for capture group `index` (`0` is the overall match).
    ///
    /// # Arguments
    /// - `index`: `0`-based capture group number (`0` for whole match, `1..` for parenthesized groups).
    ///
    /// # Returns
    /// `Some(Match)` if group `index` exists and participated in the match, or `None` if the
    /// index is out of range, overflows, or the group did not participate (e.g., unmatched branch).
    #[must_use]
    pub fn get(&self, index: usize) -> Option<Match> {
        // Compute paired slot indices with checked arithmetic to prevent overflow on extreme indices.
        let s_idx = index.checked_mul(2)?;
        let e_idx = s_idx.checked_add(1)?;
        let start = (*self.slots.get(s_idx)?)?;
        let end = (*self.slots.get(e_idx)?)?;
        Some(Match { start, end })
    }

    /// Returns the match span for the named capture group `name`.
    ///
    /// # Arguments
    /// - `name`: Group identifier declared via `(?<name>...)` in the pattern.
    ///
    /// # Returns
    /// `Some(Match)` if `name` is defined and matched, or `None` if unknown or unmatched.
    #[must_use]
    pub fn name(&self, name: &str) -> Option<Match> {
        let &index = self.named_groups.get(name)?;
        self.get(index)
    }

    /// Returns total capture slots count (`1 + number of capturing groups`).
    ///
    /// # Returns
    /// Number of addressable capture groups (each group uses two `Option<usize>` entries).
    #[must_use]
    pub fn len(&self) -> usize {
        self.slots.len() / 2
    }

    /// Returns `true` if no capture groups (not even group `0`) exist.
    ///
    /// # Returns
    /// `true` only when the underlying slot buffer is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
}

/// Compiled DFDL 1.0 Section 19 regular expression.
///
/// Holds the immutable source pattern, compilation/execution [`CompileOptions`], named group
/// index table, any non-fatal Section 19 portability warnings, and the compiled bytecode
/// [`Program`]. Instances are cheap to clone if needed and safe to evaluate repeatedly with
/// or without an explicit [`RegexScratch`].
///
/// # Normative References
/// - [DFDL 1.0 §6.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570074)
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229)
#[derive(Debug, Clone)]
pub struct DfdlRegex {
    /// Original source pattern string supplied to the compiler.
    pattern: String,
    /// Nesting and VM execution limits bound to this compiled pattern.
    options: CompileOptions,
    /// Mapping from named capture group identifiers to `1`-based group indices.
    named_groups: BTreeMap<String, usize>,
    /// Non-fatal DFDL Section 19 portability warnings collected during parsing.
    warnings: Vec<RegexWarning>,
    /// Compiled bytecode instructions, capture count, and start-character prefilter.
    program: Program,
}

impl PartialEq for DfdlRegex {
    /// Compares two compiled patterns by source pattern string and [`CompileOptions`].
    fn eq(&self, other: &Self) -> bool {
        self.pattern == other.pattern && self.options == other.options
    }
}

impl Eq for DfdlRegex {}

impl DfdlRegex {
    /// Compiles `pattern` under default [`CompileOptions`] enforcing full DFDL Section 19 rules.
    ///
    /// # Arguments
    /// - `pattern`: UTF-8 regular expression string using DFDL 1.0 Section 19 syntax.
    ///
    /// # Returns
    /// A compiled [`DfdlRegex`] ready for anchored, unanchored, or full-string matching.
    ///
    /// # Errors
    /// Returns [`RegexError`] on syntax errors, Table 68 disallowed constructs, invalid Unicode
    /// properties/blocks, unbounded lookbehinds, undefined backreferences, or nesting overflows.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229)
    pub fn new(pattern: &str) -> Result<Self, RegexError> {
        Self::with_options(pattern, CompileOptions::default())
    }

    /// Compiles `pattern` with explicit [`CompileOptions`].
    ///
    /// Parses `pattern` up to `options.max_nesting_depth`, validates lookbehind boundedness and
    /// backreferences, and lowers the AST into VM bytecode with a start-character prefilter.
    ///
    /// # Arguments
    /// - `pattern`: UTF-8 regular expression string.
    /// - `options`: Nesting depth and VM step-budget configuration.
    ///
    /// # Returns
    /// A compiled [`DfdlRegex`] retaining any non-fatal Section 19 portability warnings.
    ///
    /// # Errors
    /// Returns [`RegexError`] if parsing, semantic validation, or bytecode compilation fails.
    pub fn with_options(pattern: &str, options: CompileOptions) -> Result<Self, RegexError> {
        // Parse into AST while enforcing nesting bounds and recording any `\w`/`\W` warnings.
        let parsed = parse(pattern, options.max_nesting_depth)?;
        // Lower AST to bytecode (also validates lookbehind bounds and constructs start prefilter).
        let mut program = compile_ast(&parsed.root, parsed.capture_count)?;
        program.max_backtrack_frames = options.max_backtrack_frames;
        program.max_undo_entries = options.max_undo_entries;
        Ok(Self {
            pattern: pattern.to_string(),
            options,
            named_groups: parsed.named_groups,
            warnings: parsed.warnings,
            program,
        })
    }

    /// Compiles a W3C XML Schema 1.0 `xs:pattern` facet under default [`CompileOptions`].
    ///
    /// Rejects lookarounds, atomic groups, non-capturing groups, possessive/reluctant
    /// quantifiers, boundary/input anchors, inline flags, and backreferences per XML Schema
    /// Part 2 Appendix F, and rewrites unescaped `^` and `$` to literal characters.
    ///
    /// # Arguments
    /// - `pattern`: UTF-8 XML Schema `xs:pattern` facet expression.
    ///
    /// # Returns
    /// A compiled [`DfdlRegex`] constrained to XML Schema 1.0 regex semantics.
    ///
    /// # Errors
    /// Returns [`RegexError`] if the pattern is invalid or uses unsupported constructs.
    ///
    /// # Normative References
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    /// - [XML Schema 1.0 Regular Expressions](https://www.w3.org/TR/xmlschema-2/#regexs)
    pub fn new_xsd_pattern(pattern: &str) -> Result<Self, RegexError> {
        Self::xsd_with_options(pattern, CompileOptions::default())
    }

    /// Compiles a W3C XML Schema 1.0 `xs:pattern` facet with explicit [`CompileOptions`].
    ///
    /// # Arguments
    /// - `pattern`: UTF-8 XML Schema `xs:pattern` facet expression.
    /// - `options`: Nesting depth and VM step-budget configuration.
    ///
    /// # Returns
    /// A compiled [`DfdlRegex`] with unescaped `^` and `$` treated literally per XSD Appendix F.
    ///
    /// # Errors
    /// Returns [`RegexError`] if inline flags are present, XSD validation rejects a construct,
    /// or bytecode compilation fails.
    ///
    /// # Normative References
    /// - [XML Schema 1.0 Regular Expressions](https://www.w3.org/TR/xmlschema-2/#regexs)
    pub fn xsd_with_options(pattern: &str, options: CompileOptions) -> Result<Self, RegexError> {
        let mut parsed = parse(pattern, options.max_nesting_depth)?;
        // Inline mode flags (`(?i)`, `(?m)`, etc.) are forbidden anywhere in XSD `xs:pattern`.
        if parsed.has_inline_flags {
            return Err(RegexError::disallowed(
                "Inline flags are not supported in W3C XML Schema xs:pattern facets",
                0,
            ));
        }
        // Rewrite literal `^`/`$` and reject DFDL-only constructs (lookaround, `\b`, lazy, etc.).
        validate_xsd_pattern(&mut parsed.root)?;
        let mut program = compile_ast(&parsed.root, parsed.capture_count)?;
        program.max_backtrack_frames = options.max_backtrack_frames;
        program.max_undo_entries = options.max_undo_entries;
        Ok(Self {
            pattern: pattern.to_string(),
            options,
            named_groups: parsed.named_groups,
            warnings: parsed.warnings,
            program,
        })
    }

    /// Returns the original pattern string supplied at compilation.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.pattern
    }

    /// Returns the [`CompileOptions`] used to compile and bound this pattern.
    #[must_use]
    pub const fn options(&self) -> CompileOptions {
        self.options
    }

    /// Returns non-fatal DFDL Section 19 portability warnings emitted during compilation (e.g. `\w`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229)
    #[must_use]
    pub fn warnings(&self) -> &[RegexWarning] {
        &self.warnings
    }

    /// Unanchored search: returns `true` if `pattern` matches anywhere in `text`,
    /// returning `Err` only if VM execution bounds are exceeded.
    ///
    /// Scans UTF-8 character boundaries from offset `0` until the first match succeeds.
    ///
    /// # Arguments
    /// - `text`: Input string slice to search.
    ///
    /// # Errors
    /// Returns [`MatchError::StepLimitExceeded`] if VM execution exhausts `options.max_steps`,
    /// [`MatchError::LookaroundDepthExceeded`] if nested lookarounds exceed the depth cap, or
    /// [`MatchError::BacktrackLimitExceeded`] if the backtrack/undo stack overflows.
    pub fn try_is_match(&self, text: &str) -> Result<bool, MatchError> {
        Ok(vm_search_from(&self.program, text, 0, self.options.max_steps)?.is_some())
    }

    /// Unanchored search convenience wrapper returning `false` if any VM limit is exceeded.
    ///
    /// Prefer [`Self::try_is_match`] when callers need to distinguish a genuine non-match from
    /// ReDoS step-budget or stack exhaustion.
    #[must_use]
    pub fn is_match(&self, text: &str) -> bool {
        self.try_is_match(text).unwrap_or(false)
    }

    /// Anchored check at byte offset `0`: returns `true` if a prefix of `text` matches `pattern`.
    ///
    /// Matches Java `Matcher.lookingAt()` semantics required by `dfdl:assert` and
    /// `dfdl:discriminator` when `testKind="pattern"`.
    ///
    /// # Arguments
    /// - `text`: Input string slice whose leading prefix is tested.
    ///
    /// # Errors
    /// Returns [`MatchError`] if VM step, lookaround-depth, or backtrack-stack limits are exceeded.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083)
    pub fn try_is_match_at_start(&self, text: &str) -> Result<bool, MatchError> {
        Ok(self.try_match_prefix_len(text)?.is_some())
    }

    /// Convenience wrapper for [`Self::try_is_match_at_start`] returning `false` on VM errors.
    #[must_use]
    pub fn is_match_at_start(&self, text: &str) -> bool {
        self.try_is_match_at_start(text).unwrap_or(false)
    }

    /// Full-string match check: returns `true` if `pattern` matches the entirety of `text` (`0..text.len()`).
    ///
    /// Forces backtracking to continue until an alternative consumes every byte up to `text.len()`
    /// (matching Java `Matcher.matches()` and XML Schema `xs:pattern` facet semantics).
    ///
    /// # Arguments
    /// - `text`: Input string slice that must be matched end-to-end.
    ///
    /// # Errors
    /// Returns [`MatchError`] if VM execution exhausts `options.max_steps` or stack bounds.
    ///
    /// # Normative References
    /// - [XML Schema 1.0 Regular Expressions](https://www.w3.org/TR/xmlschema-2/#regexs)
    pub fn try_is_full_match(&self, text: &str) -> Result<bool, MatchError> {
        // Passing `Some(text.len())` as `required_end` forces full consumption before accepting.
        Ok(vm_match_anchored(
            &self.program,
            text,
            0,
            Some(text.len()),
            self.options.max_steps,
        )?
        .is_some())
    }

    /// Convenience wrapper for [`Self::try_is_full_match`] returning `false` on VM errors.
    #[must_use]
    pub fn is_full_match(&self, text: &str) -> bool {
        self.try_is_full_match(text).unwrap_or(false)
    }

    /// Searches for the first match starting from byte offset `start` in `text`.
    ///
    /// Sets the `\G` anchor position to `start` and scans forward across UTF-8 character
    /// boundaries in `start..=text.len()`.
    ///
    /// # Arguments
    /// - `text`: Input string slice to search.
    /// - `start`: `0`-based UTF-8 byte offset where searching (and `\G`) begins.
    ///
    /// # Returns
    /// `Ok(None)` immediately if `start > text.len()` or no match exists; otherwise `Ok(Some(Match))`.
    ///
    /// # Errors
    /// Returns [`MatchError`] if VM execution exhausts `options.max_steps` or stack bounds.
    pub fn try_find_at(&self, text: &str, start: usize) -> Result<Option<Match>, MatchError> {
        // Guard against out-of-range start offsets rather than clamping silently.
        if start > text.len() {
            return Ok(None);
        }
        let Some(slots) = vm_search_from(&self.program, text, start, self.options.max_steps)?
        else {
            return Ok(None);
        };
        Ok(slots_to_match(&slots))
    }

    /// Convenience wrapper for [`Self::try_find_at`] returning `None` on VM errors.
    #[must_use]
    pub fn find_at(&self, text: &str, start: usize) -> Option<Match> {
        self.try_find_at(text, start).ok().flatten()
    }

    /// Allocates reusable VM scratch buffers pre-sized for this compiled pattern.
    ///
    /// # Returns
    /// A [`RegexScratch`] initialized with capacity matching this pattern's capture slots and counters.
    #[must_use]
    pub fn create_scratch(&self) -> RegexScratch {
        RegexScratch(VmScratch::for_program(&self.program))
    }

    /// Searches for the first match starting from `start` while reusing `scratch`.
    ///
    /// Equivalent to [`Self::try_find_at`] without allocating fresh VM backtrack or slot vectors.
    ///
    /// # Arguments
    /// - `text`: Input string slice to search.
    /// - `start`: `0`-based UTF-8 byte offset where searching begins.
    /// - `scratch`: Mutable caller-owned scratch workspace (automatically resized if needed).
    ///
    /// # Returns
    /// `Ok(None)` if `start > text.len()` or no match exists; otherwise `Ok(Some(Match))`.
    ///
    /// # Errors
    /// Returns [`MatchError`] if VM execution exhausts `options.max_steps` or stack bounds.
    pub fn try_find_with_scratch(
        &self,
        text: &str,
        start: usize,
        scratch: &mut RegexScratch,
    ) -> Result<Option<Match>, MatchError> {
        // Out-of-bounds start offsets cannot match any slice of `text`.
        if start > text.len() {
            return Ok(None);
        }
        let Some(slots) = vm_search_from_with_scratch(
            &self.program,
            text,
            start,
            self.options.max_steps,
            &mut scratch.0,
        )?
        else {
            return Ok(None);
        };
        Ok(slots_to_match(&slots))
    }

    /// Convenience wrapper for [`Self::try_find_with_scratch`] returning `None` on VM errors.
    #[must_use]
    pub fn find_with_scratch(
        &self,
        text: &str,
        start: usize,
        scratch: &mut RegexScratch,
    ) -> Option<Match> {
        self.try_find_with_scratch(text, start, scratch)
            .ok()
            .flatten()
    }

    /// Searches for the first match anywhere in `text`, starting at byte offset `0`.
    ///
    /// # Errors
    /// Returns [`MatchError`] if VM execution exhausts `options.max_steps` or stack bounds.
    pub fn try_find(&self, text: &str) -> Result<Option<Match>, MatchError> {
        self.try_find_at(text, 0)
    }

    /// Searches for the first match anywhere in `text`, returning `None` on mismatch or VM error.
    #[must_use]
    pub fn find(&self, text: &str) -> Option<Match> {
        self.try_find(text).ok().flatten()
    }

    /// Anchored prefix match at offset `0` returning consumed byte length (excluding lookahead).
    ///
    /// Implements `dfdl:lengthKind="pattern"` semantics (`Matcher.lookingAt()`), where trailing
    /// positive or negative lookahead assertions constrain the match without adding to the
    /// reported consumed byte length.
    ///
    /// # Arguments
    /// - `text`: Input string slice whose leading prefix is matched.
    ///
    /// # Returns
    /// `Ok(Some(len))` with consumed UTF-8 byte count (`0` for empty prefix match), or `Ok(None)`.
    ///
    /// # Errors
    /// Returns [`MatchError`] if VM execution exhausts `options.max_steps` or stack bounds.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155)
    pub fn try_match_prefix_len(&self, text: &str) -> Result<Option<usize>, MatchError> {
        // Anchored at offset 0 with `required_end = None` so the first accepting prefix wins.
        let Some(slots) = vm_match_anchored(&self.program, text, 0, None, self.options.max_steps)?
        else {
            return Ok(None);
        };
        // Group 0 end offset equals consumed bytes because start is 0 and lookahead is zero-width.
        Ok(slots_to_match(&slots).map(|m| m.end()))
    }

    /// Convenience wrapper for [`Self::try_match_prefix_len`] returning `None` on VM errors.
    #[must_use]
    pub fn match_prefix_len(&self, text: &str) -> Option<usize> {
        self.try_match_prefix_len(text).ok().flatten()
    }

    /// Anchored prefix match at offset `0` reusing caller-supplied `scratch`.
    ///
    /// Allocates zero heap buffers when `scratch` already has sufficient capacity for this pattern.
    ///
    /// # Arguments
    /// - `text`: Input string slice whose leading prefix is matched.
    /// - `scratch`: Mutable caller-owned scratch workspace.
    ///
    /// # Returns
    /// `Ok(Some(len))` with consumed UTF-8 byte count, or `Ok(None)` on mismatch.
    ///
    /// # Errors
    /// Returns [`MatchError`] if VM execution exhausts `options.max_steps` or stack bounds.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155)
    pub fn try_match_prefix_len_with_scratch(
        &self,
        text: &str,
        scratch: &mut RegexScratch,
    ) -> Result<Option<usize>, MatchError> {
        self.try_match_prefix_len_with_scratch_and_steps(text, scratch, self.options.max_steps)
    }

    /// Like [`Self::try_match_prefix_len_with_scratch`], overriding the VM step budget with
    /// `self.options.max_steps.min(max_steps)` so caller-tightened runtime budgets always apply
    /// to pre-compiled schema regexes (`AUD-F09`).
    pub fn try_match_prefix_len_with_scratch_and_steps(
        &self,
        text: &str,
        scratch: &mut RegexScratch,
        max_steps: usize,
    ) -> Result<Option<usize>, MatchError> {
        let (matched, _touched_end) =
            self.try_match_prefix_len_with_scratch_steps_and_eof_probe(text, scratch, max_steps)?;
        Ok(matched)
    }

    /// Like [`Self::try_match_prefix_len_with_scratch_and_steps`], also returning whether VM
    /// evaluation reached or depended on the end of `text` (`touched_end`) so windowed lookahead
    /// scanners never silently truncate matches or miss late matches (`AUD-03`).
    pub fn try_match_prefix_len_with_scratch_steps_and_eof_probe(
        &self,
        text: &str,
        scratch: &mut RegexScratch,
        max_steps: usize,
    ) -> Result<(Option<usize>, bool), MatchError> {
        let effective_steps = self.options.max_steps.min(max_steps);
        let (slots_opt, touched_end) = vm_match_anchored_with_scratch_and_eof_probe(
            &self.program,
            text,
            0,
            None,
            effective_steps,
            &mut scratch.0,
        )?;
        Ok((
            slots_opt.and_then(|slots| slots_to_match(&slots).map(|m| m.end())),
            touched_end,
        ))
    }

    /// Convenience wrapper for [`Self::try_match_prefix_len_with_scratch`] returning `None` on VM errors.
    #[must_use]
    pub fn match_prefix_len_with_scratch(
        &self,
        text: &str,
        scratch: &mut RegexScratch,
    ) -> Option<usize> {
        self.try_match_prefix_len_with_scratch(text, scratch)
            .ok()
            .flatten()
    }

    /// Anchored check at offset `0` reusing caller-supplied `scratch`.
    ///
    /// Equivalent to [`Self::try_is_match_at_start`] using an existing [`RegexScratch`] buffer.
    ///
    /// # Errors
    /// Returns [`MatchError`] if VM execution exhausts `options.max_steps` or stack bounds.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083)
    pub fn try_is_match_at_start_with_scratch(
        &self,
        text: &str,
        scratch: &mut RegexScratch,
    ) -> Result<bool, MatchError> {
        Ok(self
            .try_match_prefix_len_with_scratch(text, scratch)?
            .is_some())
    }

    /// Convenience wrapper for [`Self::try_is_match_at_start_with_scratch`] returning `false` on VM errors.
    #[must_use]
    pub fn is_match_at_start_with_scratch(&self, text: &str, scratch: &mut RegexScratch) -> bool {
        self.try_is_match_at_start_with_scratch(text, scratch)
            .unwrap_or(false)
    }

    /// Full-string match check reusing caller-supplied `scratch`.
    ///
    /// Requires the pattern to match `0..text.len()` completely while reusing `scratch` buffers.
    ///
    /// # Errors
    /// Returns [`MatchError`] if VM execution exhausts `options.max_steps` or stack bounds.
    pub fn try_is_full_match_with_scratch(
        &self,
        text: &str,
        scratch: &mut RegexScratch,
    ) -> Result<bool, MatchError> {
        Ok(vm_match_anchored_with_scratch(
            &self.program,
            text,
            0,
            Some(text.len()),
            self.options.max_steps,
            &mut scratch.0,
        )?
        .is_some())
    }

    /// Convenience wrapper for [`Self::try_is_full_match_with_scratch`] returning `false` on VM errors.
    #[must_use]
    pub fn is_full_match_with_scratch(&self, text: &str, scratch: &mut RegexScratch) -> bool {
        self.try_is_full_match_with_scratch(text, scratch)
            .unwrap_or(false)
    }

    /// Searches from `start` and returns full capture group spans if matched.
    ///
    /// # Arguments
    /// - `text`: Input string slice to search.
    /// - `start`: `0`-based UTF-8 byte offset where searching (and `\G`) begins.
    ///
    /// # Returns
    /// `Ok(None)` if `start > text.len()` or no match exists; otherwise `Ok(Some(Captures))`
    /// containing group `0` and all numbered/named capture group spans.
    ///
    /// # Errors
    /// Returns [`MatchError`] if VM execution exhausts `options.max_steps` or stack bounds.
    pub fn try_captures_at(
        &self,
        text: &str,
        start: usize,
    ) -> Result<Option<Captures>, MatchError> {
        // Reject out-of-bounds start offsets without invoking the VM.
        if start > text.len() {
            return Ok(None);
        }
        let Some(slots) = vm_search_from(&self.program, text, start, self.options.max_steps)?
        else {
            return Ok(None);
        };
        Ok(Some(Captures {
            slots,
            named_groups: self.named_groups.clone(),
        }))
    }

    /// Convenience wrapper for [`Self::try_captures_at`] returning `None` on VM errors.
    #[must_use]
    pub fn captures_at(&self, text: &str, start: usize) -> Option<Captures> {
        self.try_captures_at(text, start).ok().flatten()
    }

    /// Searches from offset `0` and returns capture group spans if matched.
    ///
    /// # Errors
    /// Returns [`MatchError`] if VM execution exhausts `options.max_steps` or stack bounds.
    pub fn try_captures(&self, text: &str) -> Result<Option<Captures>, MatchError> {
        self.try_captures_at(text, 0)
    }

    /// Searches from offset `0` and returns capture group spans, or `None` on mismatch/overflow.
    #[must_use]
    pub fn captures(&self, text: &str) -> Option<Captures> {
        self.try_captures(text).ok().flatten()
    }
}

/// Validates whether `pattern` is valid according to DFDL 1.0 Section 19.
///
/// Compiles `pattern` with [`CompileOptions::default`] and discards the compiled program.
///
/// # Returns
/// `true` if `pattern` compiles cleanly without syntax, Table 68, or semantic errors.
///
/// # Normative References
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229)
#[must_use]
pub fn is_valid_dfdl_regex(pattern: &str) -> bool {
    DfdlRegex::new(pattern).is_ok()
}

/// Extracts group `0` match span from VM capture slots.
///
/// # Arguments
/// - `slots`: Flat VM capture slot slice where `slots[0]` and `slots[1]` hold group `0` start/end.
///
/// # Returns
/// `Some(Match)` if both group `0` boundary slots are populated, or `None` otherwise.
fn slots_to_match(slots: &VmSlots) -> Option<Match> {
    let start = (*slots.first()?)?;
    let end = (*slots.get(1)?)?;
    Some(Match { start, end })
}

/// Integration and regression tests for DFDL 1.0 Section 19, XSD `xs:pattern`, and VM bounds.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    /// Verifies that all DFDL 1.0 Table 68 disallowed constructs fail compilation with
    /// [`RegexErrorKind::DisallowedConstruct`], both at top level and inside character classes.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229)
    #[test]
    fn table68_disallowed_constructs_return_disallowed_error() {
        // Arrange: named characters, grapheme clusters, 8-hex escapes, comments, flag modes, and Java classes.
        let disallowed_patterns = [
            r"\N{LATIN SMALL LETTER A}",
            r"[\N{SPACE}]",
            r"\X",
            r"[\X]",
            r"\U0010ffff",
            r"[\U00000041]",
            r"a(?#comment)b",
            r"(?w)\bword\b",
            r"(?-w)a",
            r"(?w:abc)",
            r"(?d)^a$",
            r"(?-d)a",
            r"(?u)a",
            r"(?-u)a",
            r"(?U)\w",
            r"(?-U)\w",
            r"\p{javaLowerCase}",
            r"\P{javaWhitespace}",
            r"[\p{javaDigit}]",
        ];

        // Act & Assert: every forbidden construct must produce `DisallowedConstruct` rather than syntax error.
        for pat in disallowed_patterns {
            let err = DfdlRegex::new(pat).expect_err(pat);
            assert_eq!(
                err.kind(),
                RegexErrorKind::DisallowedConstruct,
                "Expected DisallowedConstruct for {pat}, got {:?}",
                err
            );
        }
    }

    /// Verifies that `\w` and `\W` emit [`RegexWarning::WordClassPortability`] while still
    /// matching Unicode word characters under `UNICODE_CHARACTER_CLASS`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229)
    #[test]
    fn word_class_emits_portability_warning() {
        // Top-level `\w` triggers a portability warning at byte offset 0.
        let re = DfdlRegex::new(r"\w+").unwrap();
        assert_eq!(re.warnings().len(), 1);
        assert!(matches!(
            re.warnings().first(),
            Some(RegexWarning::WordClassPortability { offset: 0 })
        ));
        assert!(re.is_match("hello_42"));

        // Negated `\W` inside a negated class must also warn and match non-ASCII letters like 'é'.
        let re2 = DfdlRegex::new(r"[^\W]+").unwrap();
        assert_eq!(re2.warnings().len(), 1);
        assert!(re2.is_full_match("café"));
    }

    /// Verifies Java-compatible octal (`\0n..`), control (`\cA`), hex (`\xNN`, `\x{...}`),
    /// BMP Unicode (`\uNNNN`), UTF-16 surrogate-pair escapes, and lone-surrogate rejection.
    #[test]
    fn octal_control_hex_and_surrogate_pair_escapes() {
        // Octal escapes require `\0` prefix; `\e`, `\a`, `\f` map to ESC, BEL, and FF.
        let re = DfdlRegex::new(r"\07\077\0377\cA\e\a\f").unwrap();
        assert!(re.is_full_match("\x07\x3F\u{FF}\x01\x1B\x07\x0C"));

        // Bare `\0` without a following octal digit is invalid in Java/DFDL regex syntax.
        assert!(DfdlRegex::new(r"\0").is_err());

        // UTF-16 surrogate pair `\uD83D\uDE00` must combine into U+1F600; lone high surrogate errors.
        let hex_re = DfdlRegex::new(r"\x41\x{0042}\x{1F600}\u0043\uD83D\uDE00").unwrap();
        assert!(hex_re.is_full_match("AB\u{1F600}C\u{1F600}"));
        assert!(DfdlRegex::new(r"\uD83D").is_err()); // lone surrogate rejected
    }

    /// Verifies `\Q...\E` literal quoting both outside and inside `[...]` character classes.
    #[test]
    fn quote_escape_works_outside_and_inside_char_classes() {
        // Outside character classes, metacharacters inside `\Q...\E` match literally.
        let re = DfdlRegex::new(r"\Q[a-z]+(?=x)\E").unwrap();
        assert!(re.is_full_match("[a-z]+(?=x)"));

        // Inside `[...]`, `\Qa-z\E` suppresses range semantics so '-' is literal (`'a'`, `'-'`, `'z'`).
        let cls_re = DfdlRegex::new(r"[\Qa-z\E]+").unwrap();
        assert!(cls_re.is_full_match("a-za-"));
        assert!(!cls_re.is_full_match("b"));
    }

    /// Verifies nested character-class union, `&&` intersection/subtraction, and leading `]` rules.
    #[test]
    fn nested_classes_intersection_and_subtraction() {
        // Nested union `[a-d[m-p]]` merges both ranges without matching gaps like 'g'.
        let union_re = DfdlRegex::new(r"[a-d[m-p]]").unwrap();
        assert!(union_re.is_full_match("b"));
        assert!(union_re.is_full_match("n"));
        assert!(!union_re.is_full_match("g"));

        // Intersection `[a-z&&[def]]` restricts matches to the overlapping subset.
        let intersect_re = DfdlRegex::new(r"[a-z&&[def]]").unwrap();
        assert!(intersect_re.is_full_match("d"));
        assert!(!intersect_re.is_full_match("a"));

        // Subtraction `[a-z&&[^aeiou]]` excludes vowels from lowercase ASCII letters.
        let subtract_re = DfdlRegex::new(r"[a-z&&[^aeiou]]").unwrap();
        assert!(subtract_re.is_full_match("b"));
        assert!(!subtract_re.is_full_match("e"));

        // A `]` immediately after `[` or `[^` is a literal member, not the closing delimiter.
        let lead_bracket = DfdlRegex::new(r"[]a]+").unwrap();
        assert!(lead_bracket.is_full_match("]a]"));

        let neg_lead_bracket = DfdlRegex::new(r"[^]a]").unwrap();
        assert!(!neg_lead_bracket.is_full_match("]"));
        assert!(!neg_lead_bracket.is_full_match("a"));
        assert!(neg_lead_bracket.is_full_match("b"));
    }

    /// Verifies Unicode General Categories, `Is...` scripts, `In...`/`Block=...` blocks,
    /// UTS #18 POSIX classes (`\p{Alnum}`, `[[:xdigit:]]`), `\h`/`\v`, and unknown-property errors.
    #[test]
    fn unicode_properties_posix_scripts_and_blocks() {
        assert!(DfdlRegex::new(r"\p{L}+").unwrap().is_full_match("αβγ"));
        assert!(DfdlRegex::new(r"\p{IsLetter}+")
            .unwrap()
            .is_full_match("Abc"));
        assert!(DfdlRegex::new(r"\p{Greek}+")
            .unwrap()
            .is_full_match("Ωμέγα"));
        assert!(DfdlRegex::new(r"\p{IsCyrillic}+")
            .unwrap()
            .is_full_match("Привет"));
        assert!(DfdlRegex::new(r"\p{InBasicLatin}+")
            .unwrap()
            .is_full_match("ABC123!"));
        assert!(!DfdlRegex::new(r"\p{InBasicLatin}")
            .unwrap()
            .is_full_match("é"));
        assert!(DfdlRegex::new(r"\p{Block=Latin-1_Supplement}")
            .unwrap()
            .is_full_match("é"));
        assert!(DfdlRegex::new(r"\p{Alnum}+").unwrap().is_full_match("é12"));
        assert!(DfdlRegex::new(r"[[:xdigit:]]+")
            .unwrap()
            .is_full_match("DeadBeef09"));
        assert!(DfdlRegex::new(r"\h+\v+")
            .unwrap()
            .is_full_match(" \t\u{00A0}\r\n"));
        // Unrecognized Unicode block/property names must fail compilation cleanly.
        assert!(DfdlRegex::new(r"\p{UnknownBlockXYZ}").is_err());
    }

    /// Verifies default `UNICODE_CASE` folding, scoped inline flags (`(?i:...)`), dotall `(?s)`,
    /// and free-spacing/comments mode `(?x)`.
    #[test]
    fn unicode_case_folding_and_inline_flags() {
        // Case-insensitive matching folds non-ASCII letters (`é` <-> `É`, `σ` <-> `Σ`).
        let ci = DfdlRegex::new(r"(?i)café|σ").unwrap();
        assert!(ci.is_full_match("CAFÉ"));
        assert!(ci.is_full_match("Σ"));

        // Negated class under (?i) excludes both 'a' and 'A'
        let neg_ci = DfdlRegex::new(r"(?i)[^a]").unwrap();
        assert!(!neg_ci.is_full_match("A"));
        assert!(!neg_ci.is_full_match("a"));
        assert!(neg_ci.is_full_match("b"));

        // Flag mutation across alternation inside parent group vs isolation
        let scoped = DfdlRegex::new(r"(?i:ab)c").unwrap();
        assert!(scoped.is_full_match("ABc"));
        assert!(!scoped.is_full_match("ABC"));

        // Dotall vs default dot line terminators
        assert!(!DfdlRegex::new(".").unwrap().is_full_match("\u{2028}"));
        assert!(DfdlRegex::new("(?s).").unwrap().is_full_match("\u{2028}"));

        // Comments mode
        let comments = DfdlRegex::new("(?x) a + # match a's\n b {2}").unwrap();
        assert!(comments.is_full_match("aaabb"));
    }

    /// Verifies that possessive quantifiers (`++`, `*+`, `{m,n}+`) and atomic groups `(?>...)`
    /// commit matched input without backtracking into earlier choices.
    #[test]
    fn possessive_quantifiers_and_atomic_groups() {
        // Possessive `a++` consumes all 'a's and refuses to yield one back for trailing `a`.
        let poss_plus = DfdlRegex::new(r"a++a").unwrap();
        assert!(!poss_plus.is_match("aaa"));

        let poss_plus_ok = DfdlRegex::new(r"a++b").unwrap();
        assert!(poss_plus_ok.is_full_match("aaab"));

        let poss_star = DfdlRegex::new(r"a*+a").unwrap();
        assert!(!poss_star.is_match("aa"));

        // Bounded possessive `a{1,3}+` takes at most 3 'a's, leaving the 4th for trailing `a`.
        let poss_range = DfdlRegex::new(r"a{1,3}+a").unwrap();
        assert!(!poss_range.is_match("aaa"));
        assert!(poss_range.is_full_match("aaaa"));

        // Atomic `(?>a|ab)` commits to `a` on `"abc"` and never retries `ab`.
        let atomic_fail = DfdlRegex::new(r"(?>a|ab)c").unwrap();
        assert!(!atomic_fail.is_match("abc"));

        let atomic_ok = DfdlRegex::new(r"(?>ab|a)c").unwrap();
        assert!(atomic_ok.is_full_match("abc"));
    }

    /// Verifies positive/negative lookahead, fixed and bounded-variable lookbehind (including
    /// multi-byte UTF-8), and compile-time rejection of unbounded or backreference lookbehinds.
    #[test]
    fn lookahead_and_lookbehind_full_semantics() {
        // Positive lookahead
        let la = DfdlRegex::new(r".*?(?=END)").unwrap();
        assert_eq!(la.match_prefix_len("abcENDxyz"), Some(3));
        assert_eq!(la.match_prefix_len("ENDxyz"), Some(0));
        assert_eq!(la.match_prefix_len("missing"), None);

        // Password-style multiple prefix lookaheads
        let pw = DfdlRegex::new(r"^(?=.*[A-Z])(?=.*\d).{6,}$").unwrap();
        assert!(pw.is_match("Abc123"));
        assert!(!pw.is_match("abcdef"));
        assert!(!pw.is_match("Ab1"));

        // Negative lookahead
        let nla = DfdlRegex::new(r"foo(?!bar)").unwrap();
        assert!(nla.is_match("foobaz"));
        assert!(!nla.is_match("foobar"));

        // Positive lookbehind (fixed and bounded variable length, including UTF-8 multibyte)
        let lb = DfdlRegex::new(r"(?<=foo)bar").unwrap();
        assert_eq!(
            lb.find("xxfoobar").map(|m| (m.start(), m.end())),
            Some((5, 8))
        );
        assert!(!lb.is_match("xxbar"));

        let lb_var = DfdlRegex::new(r"(?<=a{1,3})b").unwrap();
        assert!(lb_var.is_match("aab"));
        assert!(!lb_var.is_match("xb"));

        let lb_utf8 = DfdlRegex::new(r"(?<=é)x").unwrap();
        assert!(lb_utf8.is_match("caféx"));

        // Negative lookbehind
        let nlb = DfdlRegex::new(r"(?<!un)happy").unwrap();
        assert!(nlb.is_match("very happy"));
        assert!(!nlb.is_match("unhappy"));

        // Unbounded lookbehind and backreferences inside lookbehind must fail compilation
        assert_eq!(
            DfdlRegex::new(r"(?<=a+)b").unwrap_err().kind(),
            RegexErrorKind::InvalidLookbehind
        );
        assert_eq!(
            DfdlRegex::new(r"(?<!a*)b").unwrap_err().kind(),
            RegexErrorKind::InvalidLookbehind
        );
        assert_eq!(
            DfdlRegex::new(r"(a)(?<=\1)b").unwrap_err().kind(),
            RegexErrorKind::InvalidLookbehind
        );
    }

    /// Verifies numbered (`\1`) and named (`\k<name>`) backreferences, case-insensitive
    /// backreferences, captures populated inside lookahead, Java multi-digit backreference
    /// disambiguation, and compile-time errors on undefined backreferences.
    #[test]
    fn captures_and_numbered_or_named_backreferences() {
        let re = DfdlRegex::new(r"([a-z]+)-\1").unwrap();
        assert!(re.is_full_match("ab-ab"));
        assert!(!re.is_full_match("ab-ac"));

        // Under `(?i)`, backreference comparison folds case against the captured text.
        let re_ci = DfdlRegex::new(r"(?i)([a-z]+)-\1").unwrap();
        assert!(re_ci.is_full_match("Ab-aB"));

        let re_named = DfdlRegex::new(r"(?<tag>[a-z]+):\k<tag>").unwrap();
        let caps = re_named.captures("x y foo:foo z").unwrap();
        assert_eq!(caps.name("tag").unwrap().as_str("x y foo:foo z"), "foo");
        assert!(!re_named.is_match("foo:bar"));

        // Captures inside positive lookahead
        let cap_la = DfdlRegex::new(r"(?=(a+))\1b").unwrap();
        assert!(cap_la.is_full_match("aaab"));

        // Java rule: \12 when only 1 capture group exists parses as \1 followed by literal '2'
        let java_br = DfdlRegex::new(r"(a)\12").unwrap();
        assert!(java_br.is_full_match("aa2"));

        // Undefined backreferences must error
        assert_eq!(
            DfdlRegex::new(r"\k<missing>").unwrap_err().kind(),
            RegexErrorKind::InvalidBackreference
        );
        assert_eq!(
            DfdlRegex::new(r"(a)\2").unwrap_err().kind(),
            RegexErrorKind::InvalidBackreference
        );
    }

    /// Verifies Java/ICU line and input boundary anchors (`\Z`, `\z`, `(?m)^`, `(?m)$`, `\G`),
    /// including Unicode U+2028 line separator handling and trailing-newline EOF rules.
    #[test]
    fn anchors_and_java_icu_line_boundaries() {
        // \Z matches before final \r\n or \n, while \z strictly requires EOF
        let z_upper = DfdlRegex::new(r"abc\Z").unwrap();
        assert!(z_upper.is_match("abc"));
        assert!(z_upper.is_match("abc\n"));
        assert!(z_upper.is_match("abc\r\n"));
        assert!(!z_upper.is_match("abc\n\n"));

        let z_lower = DfdlRegex::new(r"abc\z").unwrap();
        assert!(z_lower.is_match("abc"));
        assert!(!z_lower.is_match("abc\n"));

        // Multiline with U+2028 line separator and Java/ICU EOF caret behavior
        let ml = DfdlRegex::new(r"(?m)^line2$").unwrap();
        assert!(ml.is_match("line1\u{2028}line2\u{2028}line3"));

        // After a trailing `\n` at EOF (offset 2), Java `(?m)^` does not match an empty final line.
        let ml_caret = DfdlRegex::new(r"(?m)^").unwrap();
        assert!(ml_caret.find_at("a\n", 2).is_none());
        assert!(ml_caret.is_match(""));

        // \G anchors at search start offset
        let g = DfdlRegex::new(r"\G[a-z]+").unwrap();
        assert_eq!(
            g.find_at("123abc", 3).map(|m| (m.start(), m.end())),
            Some((3, 6))
        );
        assert!(g.find_at("123abc", 0).is_none());
    }

    /// Verifies that malformed repetition/quantifier diagnostics retain Java `PatternSyntaxException`
    /// message phrasing and index context.
    #[test]
    fn invalid_quantifiers_preserve_java_style_messages() {
        let e1 = DfdlRegex::new(r"[a-z]{1, 2}").unwrap_err();
        assert!(
            e1.message().contains("Unclosed counted closure near index"),
            "got: {e1}"
        );

        let e2 = DfdlRegex::new(r"[a-z]{B}").unwrap_err();
        assert!(
            e2.message().contains("Illegal repetition near index"),
            "got: {e2}"
        );

        let e3 = DfdlRegex::new(r"*").unwrap_err();
        assert!(
            e3.message()
                .contains("Dangling meta character '*' near index"),
            "got: {e3}"
        );
    }

    /// Verifies zero-width loop termination (`(a*)*`, `(?>a*)+`, `(a?){2,5}`), full-match
    /// alternation backtracking, and [`MatchError::StepLimitExceeded`] on catastrophic backtracking.
    #[test]
    fn zero_width_loops_and_redos_step_limit() {
        // Must terminate cleanly without infinite loop
        let zw1 = DfdlRegex::new(r"(a*)*").unwrap();
        assert_eq!(zw1.match_prefix_len("aa"), Some(2));
        assert_eq!(zw1.match_prefix_len(""), Some(0));

        let zw2 = DfdlRegex::new(r"(?>a*)+").unwrap();
        assert_eq!(zw2.match_prefix_len("aaa"), Some(3));

        let zw3 = DfdlRegex::new(r"(a?){2,5}").unwrap();
        assert_eq!(zw3.match_prefix_len(""), Some(0));

        // Full match backtracks cleanly on alternation
        assert!(DfdlRegex::new(r"a|ab").unwrap().is_full_match("ab"));

        // ReDoS protection on VM-backed catastrophic backtracking
        let redos = DfdlRegex::with_options(
            r"^(?=a)(a+)+b$",
            CompileOptions {
                max_nesting_depth: 64,
                max_steps: 5_000,
                ..CompileOptions::default()
            },
        )
        .unwrap();
        let input = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaac";
        let err = redos.try_is_match(input).unwrap_err();
        assert_eq!(err, MatchError::StepLimitExceeded { limit: 5_000 });
    }

    /// Verifies that DFDL character entities (such as `%SP;`) are matched literally by the regex
    /// engine rather than being expanded at regex compile time.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §6.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570074)
    #[test]
    fn dfdl_entities_are_treated_literally() {
        let re = DfdlRegex::new("%SP;").unwrap();
        assert!(re.is_full_match("%SP;"));
        assert!(!re.is_full_match(" "));
    }

    /// Verifies [`DfdlRegex::new_xsd_pattern`] compliance with W3C XML Schema 1.0 Part 2 Appendix F:
    /// rejects lookarounds, atomic groups, possessive/reluctant quantifiers, backreferences, `\b`,
    /// `(?:...)`, and inline flags while treating unescaped `^` and `$` as literal characters.
    ///
    /// # Normative References
    /// - [XML Schema 1.0 Regular Expressions](https://www.w3.org/TR/xmlschema-2/#regexs)
    #[test]
    fn xsd_pattern_rejects_lookaround_and_matches_full_string() {
        // Arrange & Act: DFDL-only constructs must fail with `DisallowedConstruct`.
        for forbidden in [
            r"\d\d(?=\D+)",
            r"(?!a)b",
            r"(?<=a)b",
            r"(?<!a)b",
            r"(?>ab|a)c",
            r"a++",
            r"(a)\1",
        ] {
            let err = DfdlRegex::new_xsd_pattern(forbidden).expect_err(forbidden);
            assert_eq!(err.kind(), RegexErrorKind::DisallowedConstruct);
        }

        // Full-string matching validates entire lexical values against the XSD facet.
        let xsd_re = DfdlRegex::new_xsd_pattern(r"[a-z]+").unwrap();
        assert!(xsd_re.is_full_match("abc"));
        assert!(!xsd_re.is_full_match("abc1"));

        let alt_re = DfdlRegex::new_xsd_pattern(r".*(a|e|i|o|u).*").unwrap();
        assert!(alt_re.is_full_match("hello"));
        assert!(!alt_re.is_full_match("rhythm"));

        // Regression pattern for DFDL-708 character class containing escaped `-` and `^`.
        let dfdl708 = DfdlRegex::new_xsd_pattern(r"[.A-Za-z0-9!#$%&'*+\-/=?\^_`{|}~]+").unwrap();
        assert!(dfdl708.is_full_match("john.doe"));
        assert!(!dfdl708.is_full_match("john:doe"));

        // Wave C2: XSD §F treats unescaped ^/$ literally and forbids \b, reluctant, non-capturing, inline flags
        let caret_lit = DfdlRegex::new_xsd_pattern(r"^a$").unwrap();
        assert!(caret_lit.is_full_match("^a$"));
        assert!(!caret_lit.is_full_match("a"));
        for bad in [r"\ba\b", r"a*?", r"(?:a)", r"(?i)abc"] {
            let err = DfdlRegex::new_xsd_pattern(bad).expect_err(bad);
            assert_eq!(err.kind(), RegexErrorKind::DisallowedConstruct);
        }
    }

    /// Verifies that the start-literal prefilter respects multi-byte UTF-8 boundaries, repeated
    /// `find_at` offsets, and patterns that can match an empty string at offset 0.
    #[test]
    fn start_literal_prefilter_preserves_unicode_and_find_at_semantics() {
        // Leading multi-byte UTF-8 literal `'é'` advances across ASCII and non-ASCII bytes cleanly.
        let re = DfdlRegex::new(r"é\d+").unwrap();
        let hay = "zzz café12 thé345";
        let m1 = re.find(hay).unwrap();
        assert_eq!(hay.get(m1.start()..m1.end()), Some("é12"));
        let m2 = re.find_at(hay, m1.end()).unwrap();
        assert_eq!(hay.get(m2.start()..m2.end()), Some("é345"));
        assert_eq!(re.find_at(hay, m2.end()), None);

        // Nullable patterns (`a*`) must still match empty at offset 0 even when prefilter is empty.
        let re_empty_ok = DfdlRegex::new(r"a*").unwrap();
        let me = re_empty_ok.find("xyz").unwrap();
        assert_eq!((me.start(), me.end()), (0, 0));
    }

    /// Verifies [`compiler::StartPrefilter::AsciiBitmap`] optimization across classes, folded
    /// case, and alternations, as well as cross-pattern [`RegexScratch`] reuse.
    #[test]
    fn ascii_bitmap_prefilter_and_scratch_reuse_cover_classes_alternations_and_unicode() {
        // Character class `[a-f]+` lowers to an `AsciiBitmap` prefilter and reuses `create_scratch`.
        let re_hex = DfdlRegex::new(r"[a-f]+").unwrap();
        assert!(matches!(
            re_hex.program.start_prefilter,
            crate::compiler::StartPrefilter::AsciiBitmap(_)
        ));
        let mut scratch = re_hex.create_scratch();
        assert_eq!(
            re_hex
                .find_with_scratch("0123dead45beef", 0, &mut scratch)
                .map(|m| (m.start(), m.end())),
            Some((4, 8))
        );
        assert_eq!(
            re_hex
                .find_with_scratch("0123dead45beef", 8, &mut scratch)
                .map(|m| (m.start(), m.end())),
            Some((10, 14))
        );

        // Case-insensitive literal `(?i)abc` populates both `'a'` and `'A'` bits in `AsciiBitmap`.
        let re_ci = DfdlRegex::new(r"(?i)abc").unwrap();
        assert!(matches!(
            re_ci.program.start_prefilter,
            crate::compiler::StartPrefilter::AsciiBitmap(_)
        ));
        assert_eq!(
            re_ci.find("xxAbCyy").map(|m| (m.start(), m.end())),
            Some((2, 5))
        );

        // Alternation `foo|bar` builds a combined `AsciiBitmap` covering `'f'` and `'b'`.
        let re_alt = DfdlRegex::new(r"foo|bar").unwrap();
        assert!(matches!(
            re_alt.program.start_prefilter,
            crate::compiler::StartPrefilter::AsciiBitmap(_)
        ));
        assert_eq!(
            re_alt.find("zzz bar").map(|m| (m.start(), m.end())),
            Some((4, 7))
        );

        // Unicode `\d+` and `\p{L}+` fall back appropriately without missing non-ASCII starts.
        let re_digit = DfdlRegex::new(r"\d+").unwrap();
        assert_eq!(
            re_digit.find("id=42").map(|m| (m.start(), m.end())),
            Some((3, 5))
        );

        let re_unicode = DfdlRegex::new(r"\p{L}+").unwrap();
        assert_eq!(
            re_unicode.find("123café4").map(|m| (m.start(), m.end())),
            Some((3, 8))
        );

        // Single RegexScratch::new() reused across multiple distinct patterns with differing capture/counter counts
        let mut shared = RegexScratch::new();
        let re_cap = DfdlRegex::new(r"(a{2,3})(b)").unwrap();
        let re_simple = DfdlRegex::new(r"[0-9]+").unwrap();
        assert_eq!(
            re_cap
                .find_with_scratch("xxaab", 0, &mut shared)
                .map(|m| (m.start(), m.end())),
            Some((2, 5))
        );
        assert_eq!(
            re_simple.match_prefix_len_with_scratch("123abc", &mut shared),
            Some(3)
        );
        assert!(re_cap.is_match_at_start_with_scratch("aaab", &mut shared));
        assert!(re_simple.is_full_match_with_scratch("9876", &mut shared));
        assert!(!re_simple.is_full_match_with_scratch("98a", &mut shared));
    }

    /// Verifies that deeply nested lookarounds trigger [`MatchError::LookaroundDepthExceeded`]
    /// at the VM depth cap (`32`) instead of overflowing the native call stack.
    #[test]
    fn nested_lookaround_depth_limit_prevents_stack_overflow() {
        // Arrange: build 34 nested positive lookaheads (exceeding VM cap of 32) with higher parser depth.
        let mut pat = String::new();
        for _ in 0..34 {
            pat.push_str("(?=");
        }
        pat.push('a');
        for _ in 0..34 {
            pat.push(')');
        }
        pat.push('a');
        let re = DfdlRegex::with_options(
            &pat,
            CompileOptions {
                max_nesting_depth: 128,
                max_steps: 100_000,
                ..CompileOptions::default()
            },
        )
        .unwrap();
        // Act & Assert: matching fails cleanly with `LookaroundDepthExceeded { limit: 32 }`.
        let err = re.try_is_match("a").unwrap_err();
        assert_eq!(err, MatchError::LookaroundDepthExceeded { limit: 32 });
    }

    /// Verifies that linear backtracking stack growth hits [`MatchError::BacktrackLimitExceeded`]
    /// before exhausting memory or reaching the step limit.
    #[test]
    fn backtrack_stack_limit_prevents_unbounded_growth() {
        // Skipping undo logging when `backtrack_stack` is empty keeps `a*b` at 1 undo entry
        // per backtrack frame, so `DEFAULT_MAX_BACKTRACK_FRAMES` (65,536) triggers first.
        let re = DfdlRegex::new("a*b").unwrap();
        // Arrange: input longer than `DEFAULT_MAX_BACKTRACK_FRAMES` with no trailing `'b'`.
        let input = "a".repeat(crate::vm::DEFAULT_MAX_BACKTRACK_FRAMES + 16);
        // Act & Assert: VM aborts once `backtrack_stack` reaches `DEFAULT_MAX_BACKTRACK_FRAMES`.
        let err = re.try_is_match(&input).unwrap_err();
        assert_eq!(
            err,
            MatchError::BacktrackLimitExceeded {
                limit: crate::vm::DEFAULT_MAX_BACKTRACK_FRAMES
            }
        );
    }

    /// Verifies that reluctant linear scans keep `undo_log` at O(1) when `backtrack_stack` is
    /// empty, while genuine backtracking still reverts captured slots cleanly.
    #[test]
    fn reluctant_scan_uses_constant_undo_log_and_preserves_capture_rollback() {
        let re = DfdlRegex::with_options(
            r"a*?(?=ZZ)",
            CompileOptions {
                max_steps: 2_000_000,
                ..CompileOptions::default()
            },
        )
        .unwrap();
        let mut input = "a".repeat(200_000);
        input.push_str("ZZ");
        let mut scratch = RegexScratch::default();
        assert_eq!(
            re.try_match_prefix_len_with_scratch_and_steps(&input, &mut scratch, 2_000_000)
                .unwrap(),
            Some(200_000)
        );

        // Ensure capture group 1 from failed branch 1 is reverted cleanly before branch 2 succeeds.
        let cap_re = DfdlRegex::new(r"(a+)(b)|a+c").unwrap();
        let caps = cap_re.try_captures("aaac").unwrap().expect("should match");
        let g0 = caps.get(0).expect("group 0");
        assert_eq!((g0.start, g0.end), (0, 4));
        assert!(caps.get(1).is_none());
    }

    /// Verifies `AUD-016`: custom `CompileOptions` caps (`max_backtrack_frames` and
    /// `max_undo_entries`) are propagated to the VM and enforce exact bounds.
    #[test]
    fn test_aud016_custom_backtrack_and_undo_limits() {
        // Tight backtrack-frame cap must stop `a*b` well below the default 65,536 frames.
        let frame_re = DfdlRegex::with_options(
            "a*b",
            CompileOptions {
                max_nesting_depth: 64,
                max_steps: 100_000,
                max_backtrack_frames: 16,
                max_undo_entries: 10_000,
            },
        )
        .unwrap();
        let err_frames = frame_re.try_is_match(&"a".repeat(32)).unwrap_err();
        assert_eq!(err_frames, MatchError::BacktrackLimitExceeded { limit: 16 });

        // Tight undo-entry cap must stop `a*b` before the backtrack-frame cap triggers.
        let undo_re = DfdlRegex::with_options(
            "a*b",
            CompileOptions {
                max_nesting_depth: 64,
                max_steps: 100_000,
                max_backtrack_frames: 10_000,
                max_undo_entries: 12,
            },
        )
        .unwrap();
        let err_undo = undo_re.try_is_match(&"a".repeat(32)).unwrap_err();
        assert_eq!(err_undo, MatchError::BacktrackLimitExceeded { limit: 12 });

        // `for_work_budget` scales both caps proportionally from a single work budget.
        let scaled = CompileOptions::for_work_budget(4_096);
        assert_eq!(scaled.max_steps, 4_096);
        assert_eq!(scaled.max_backtrack_frames, 256);
        assert_eq!(scaled.max_undo_entries, 512);
    }

    /// Verifies `AUD-03`: lookbehind scanning and backreference matching debit `steps_remaining`,
    /// and `touched_end` accurately reports whether a prefix match depends on the end of `text`.
    #[test]
    fn test_aud03_step_debits_and_eof_probe() {
        // 1. Wide bounded lookbehind must hit `StepLimitExceeded` under a small step budget.
        let lb_re = DfdlRegex::new(r"a+(?<=b.{0,200})").unwrap();
        let lb_input = "a".repeat(250);
        let mut lb_scratch = RegexScratch::default();
        let lb_err = lb_re
            .try_match_prefix_len_with_scratch_and_steps(&lb_input, &mut lb_scratch, 300)
            .unwrap_err();
        assert_eq!(lb_err, MatchError::StepLimitExceeded { limit: 300 });

        // 2. Backreference byte-by-byte comparison must debit `steps_remaining`.
        let br_re = DfdlRegex::new(r"(a+)\1").unwrap();
        let br_input = "a".repeat(200);
        let mut br_scratch = RegexScratch::default();
        let br_err = br_re
            .try_match_prefix_len_with_scratch_and_steps(&br_input, &mut br_scratch, 220)
            .unwrap_err();
        assert_eq!(br_err, MatchError::StepLimitExceeded { limit: 220 });

        // 3. `touched_end`: definitive mismatch/match inside prefix returns `false`;
        //    reaching buffer end returns `true`.
        let lit_re = DfdlRegex::new(r"foo").unwrap();
        let mut scratch = RegexScratch::default();
        assert_eq!(
            lit_re
                .try_match_prefix_len_with_scratch_steps_and_eof_probe("foobar", &mut scratch, 1000)
                .unwrap(),
            (Some(3), false)
        );
        assert_eq!(
            lit_re
                .try_match_prefix_len_with_scratch_steps_and_eof_probe("barbaz", &mut scratch, 1000)
                .unwrap(),
            (None, false)
        );
        assert_eq!(
            lit_re
                .try_match_prefix_len_with_scratch_steps_and_eof_probe("fo", &mut scratch, 1000)
                .unwrap(),
            (None, true)
        );
        assert_eq!(
            lit_re
                .try_match_prefix_len_with_scratch_steps_and_eof_probe("foo", &mut scratch, 1000)
                .unwrap(),
            (Some(3), true)
        );
        let any_re = DfdlRegex::new(r".*END").unwrap();
        assert_eq!(
            any_re
                .try_match_prefix_len_with_scratch_steps_and_eof_probe("abcdef", &mut scratch, 1000)
                .unwrap(),
            (None, true)
        );
    }

    /// Verifies `AUD-09`: `StartPrefilter::AsciiBitmap` does not skip non-ASCII Unicode
    /// case-fold equivalents `U+212A` (Kelvin sign) or `U+017F` (long s) under `(?i)`.
    #[test]
    fn test_aud09_unicode_case_fold_prefilter() {
        let re_k = DfdlRegex::new("(?i)k").unwrap();
        assert!(re_k.is_match("\u{212A}"));
        assert!(re_k.is_match("xx\u{212A}yy"));

        let re_s = DfdlRegex::new("(?i)s").unwrap();
        assert!(re_s.is_match("\u{017F}"));
        assert!(re_s.is_match("xx\u{017F}yy"));
    }

    /// Verifies anchored prefix matching consumes the full match length at offset 0.
    #[test]
    fn plain_pattern_consumes_whole_match() {
        let re = DfdlRegex::new("[a-c]+").unwrap();
        assert_eq!(re.match_prefix_len("abcd"), Some(3));
        assert_eq!(re.match_prefix_len("xabc"), None);
    }

    /// Verifies reluctant quantification paired with positive lookahead stops before terminator.
    #[test]
    fn lazy_lookahead_stops_before_terminator() {
        let re = DfdlRegex::new(".*?(?=END)").unwrap();
        assert_eq!(re.match_prefix_len("abcENDxyz"), Some(3));
        assert_eq!(re.match_prefix_len("ENDxyz"), Some(0));
        assert_eq!(re.match_prefix_len("no terminator"), None);
    }

    /// Verifies positive lookahead containing end-of-input anchor `$`.
    #[test]
    fn lookahead_with_dollar_alternative() {
        let re = DfdlRegex::new(r".*?[^\\](?=,|$)").unwrap();
        assert_eq!(re.match_prefix_len("ab,cd"), Some(2));
        assert_eq!(re.match_prefix_len("abcd"), Some(4));
    }

    /// Verifies top-level alternation mixing lookahead and fixed-length branches.
    #[test]
    fn top_level_alternation_with_lookahead_in_one_branch() {
        let re = DfdlRegex::new("[^END]{0,9}(?=END)|.{10}").unwrap();
        assert_eq!(re.match_prefix_len("abcEND"), Some(3));
        assert_eq!(re.match_prefix_len("0123456789ab"), Some(10));
    }

    /// Verifies `(?= ` inside a character class or escaped `\(` is literal.
    #[test]
    fn lookahead_marker_inside_class_or_escape_is_literal() {
        let re = DfdlRegex::new(r"[(?=]+\(").unwrap();
        assert_eq!(re.match_prefix_len("(?=("), Some(4));
    }

    /// Verifies numbered and named capture groups preceding a lookahead.
    #[test]
    fn capture_groups_before_lookahead_do_not_shift_marker() {
        let re = DfdlRegex::new(r"(\d)(\d)(?=\D+)").unwrap();
        assert_eq!(re.match_prefix_len("12ab"), Some(2));
        let re = DfdlRegex::new(r"(?<n>\d\d)(?=\D+)").unwrap();
        assert_eq!(re.match_prefix_len("12ab"), Some(2));
    }

    /// Verifies DFDL 1.0 Section 19 lookarounds and Table 68 rejections.
    #[test]
    fn section19_lookaround_supported_and_table68_rejected() {
        assert!(DfdlRegex::new("a(?!b)").unwrap().is_match("ac"));
        assert!(!DfdlRegex::new("a(?!b)").unwrap().is_match("ab"));
        assert!(DfdlRegex::new("(?<=a)b").unwrap().is_match("ab"));
        assert!(!DfdlRegex::new("(?<=a)b").unwrap().is_match("cb"));
        assert!(DfdlRegex::new(r"\U0010ffff").is_err());
        assert!(DfdlRegex::new(r"\X").is_err());
        assert!(DfdlRegex::new(r"(?#comment)").is_err());
        assert!(DfdlRegex::new("(unbalanced").is_err());
    }

    /// Verifies `DfdlRegex::is_match` searches unanchored across the entire input string.
    #[test]
    fn is_match_is_unanchored() {
        let re = DfdlRegex::new("b(?=c)").unwrap();
        assert!(re.is_match("abc"));
        assert!(!re.is_match("abd"));
    }
}
