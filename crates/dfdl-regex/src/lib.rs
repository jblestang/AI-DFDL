//! DFDL 1.0 Section 19 regular expression engine (`#![no_std]` + `alloc`).
//!
//! Implements the inclusive subset common to Java 7+ and ICU regular expressions
//! conforming to Unicode Technical Standard #18 Level 1, with `UNICODE_CASE` and
//! `UNICODE_CHARACTER_CLASS` enabled by default as mandated by OGF DFDL 1.0 Section 19.
//!
//! Features include:
//! - Strict enforcement of Table 68 disallowed constructs (`\N{...}`, `\X`, `\Uhhhhhhhh`,
//!   `(?#...)`, `(?w)`, `(?d)`, `(?u)`, `(?U)`, `\p{java...}`)
//! - Section 19 portability warnings for `\w` / `\W`
//! - Greedy, reluctant, and possessive quantifiers; atomic groups `(?>...)`
//! - Positive/negative lookahead and bounded-length lookbehind
//! - Capturing groups (numbered and `(?<name>...)`) with `\1` and `\k<name>` backreferences
//! - Nested character classes, `&&` intersection/subtraction, POSIX classes, and Unicode blocks
//! - Native `#![no_std]` ReDoS-bounded iterative backtracking bytecode VM (zero `regex` crate dependency)
//!
//! Normative reference: [DFDL 1.0 §6.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570074), [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229), [XML Schema 1.0 Regular Expressions](https://www.w3.org/TR/xmlschema-2/#regexs).

#![cfg_attr(not(feature = "std"), no_std)]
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
    vm_match_anchored, vm_match_anchored_with_scratch, vm_search_from,
    vm_search_from_with_scratch, VmScratch, VmSlots,
};

/// Reusable VM scratch buffer context shared across pattern evaluations.
#[derive(Debug, Clone, Default)]
pub struct RegexScratch(VmScratch);

impl RegexScratch {
    /// Creates an empty [`RegexScratch`] reusable across any sequence of [`DfdlRegex`] evaluations.
    #[must_use]
    pub const fn new() -> Self {
        Self(VmScratch::new())
    }
}

/// Default maximum parenthesis and character-class nesting depth allowed during parsing.
pub const DEFAULT_MAX_NESTING_DEPTH: usize = 64;

/// Default maximum VM execution steps permitted per match attempt (ReDoS guard).
pub const DEFAULT_MAX_STEPS: usize = 32_000_000;

/// Configuration limits controlling pattern compilation and backtracking execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CompileOptions {
    /// Maximum allowed nesting depth for groups and character classes.
    pub max_nesting_depth: usize,
    /// Maximum VM execution steps allowed per search/match invocation.
    pub max_steps: usize,
}

impl Default for CompileOptions {
    fn default() -> Self {
        Self {
            max_nesting_depth: DEFAULT_MAX_NESTING_DEPTH,
            max_steps: DEFAULT_MAX_STEPS,
        }
    }
}

/// Byte-offset match span within an input `&str`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Match {
    /// Inclusive UTF-8 start byte offset.
    start: usize,
    /// Exclusive UTF-8 end byte offset.
    end: usize,
}

impl Match {
    /// Returns the inclusive UTF-8 start byte offset of this match.
    #[must_use]
    pub const fn start(&self) -> usize {
        self.start
    }

    /// Returns the exclusive UTF-8 end byte offset of this match.
    #[must_use]
    pub const fn end(&self) -> usize {
        self.end
    }

    /// Returns the matched byte length.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.end.saturating_sub(self.start)
    }

    /// Returns `true` if the match consumed zero bytes.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.start >= self.end
    }

    /// Extracts the matched slice from `text` safely without panicking.
    #[must_use]
    pub fn as_str<'t>(&self, text: &'t str) -> &'t str {
        text.get(self.start..self.end).unwrap_or("")
    }
}

/// Capture group offsets extracted from a successful regex match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Captures {
    slots: Vec<Option<usize>>,
    named_groups: BTreeMap<String, usize>,
}

impl Captures {
    /// Returns the match span for capture group `index` (`0` is the overall match).
    #[must_use]
    pub fn get(&self, index: usize) -> Option<Match> {
        let s_idx = index.checked_mul(2)?;
        let e_idx = s_idx.checked_add(1)?;
        let start = (*self.slots.get(s_idx)?)?;
        let end = (*self.slots.get(e_idx)?)?;
        Some(Match { start, end })
    }

    /// Returns the match span for the named capture group `name`.
    #[must_use]
    pub fn name(&self, name: &str) -> Option<Match> {
        let &index = self.named_groups.get(name)?;
        self.get(index)
    }

    /// Returns total capture slots count (1 + number of capturing groups).
    #[must_use]
    pub fn len(&self) -> usize {
        self.slots.len() / 2
    }

    /// Returns `true` if no capture groups (not even group 0) exist.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
}

/// Compiled DFDL 1.0 Section 19 regular expression.
#[derive(Debug, Clone)]
pub struct DfdlRegex {
    pattern: String,
    options: CompileOptions,
    named_groups: BTreeMap<String, usize>,
    warnings: Vec<RegexWarning>,
    program: Program,
}

impl PartialEq for DfdlRegex {
    fn eq(&self, other: &Self) -> bool {
        self.pattern == other.pattern && self.options == other.options
    }
}

impl Eq for DfdlRegex {}

impl DfdlRegex {
    /// Compiles `pattern` under default [`CompileOptions`] enforcing full DFDL Section 19 rules.
    ///
    /// # Errors
    /// Returns [`RegexError`] on syntax errors, Table 68 disallowed constructs, invalid Unicode
    /// properties/blocks, unbounded lookbehinds, undefined backreferences, or nesting overflows.
    pub fn new(pattern: &str) -> Result<Self, RegexError> {
        Self::with_options(pattern, CompileOptions::default())
    }

    /// Compiles `pattern` with explicit [`CompileOptions`].
    ///
    /// # Errors
    /// Returns [`RegexError`] if validation or compilation fails.
    pub fn with_options(pattern: &str, options: CompileOptions) -> Result<Self, RegexError> {
        let parsed = parse(pattern, options.max_nesting_depth)?;
        let program = compile_ast(&parsed.root, parsed.capture_count)?;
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
    /// Rejects lookarounds, atomic groups, possessive quantifiers, and backreferences per
    /// XML Schema Part 2 Appendix F.
    ///
    /// # Errors
    /// Returns [`RegexError`] if the pattern is invalid or uses unsupported constructs.
    pub fn new_xsd_pattern(pattern: &str) -> Result<Self, RegexError> {
        Self::xsd_with_options(pattern, CompileOptions::default())
    }

    /// Compiles a W3C XML Schema 1.0 `xs:pattern` facet with explicit [`CompileOptions`].
    ///
    /// # Errors
    /// Returns [`RegexError`] if validation or compilation fails.
    pub fn xsd_with_options(pattern: &str, options: CompileOptions) -> Result<Self, RegexError> {
        let mut parsed = parse(pattern, options.max_nesting_depth)?;
        if parsed.has_inline_flags {
            return Err(RegexError::disallowed(
                "Inline flags are not supported in W3C XML Schema xs:pattern facets",
                0,
            ));
        }
        validate_xsd_pattern(&mut parsed.root)?;
        let program = compile_ast(&parsed.root, parsed.capture_count)?;
        Ok(Self {
            pattern: pattern.to_string(),
            options,
            named_groups: parsed.named_groups,
            warnings: parsed.warnings,
            program,
        })
    }

    /// Returns the original pattern string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.pattern
    }

    /// Returns the [`CompileOptions`] used to compile this pattern.
    #[must_use]
    pub const fn options(&self) -> CompileOptions {
        self.options
    }

    /// Returns non-fatal DFDL Section 19 portability warnings emitted during compilation (e.g. `\w`).
    #[must_use]
    pub fn warnings(&self) -> &[RegexWarning] {
        &self.warnings
    }

    /// Unanchored search: returns `true` if `pattern` matches anywhere in `text`,
    /// returning `Err` only if the VM step limit is exceeded.
    ///
    /// # Errors
    /// Returns [`MatchError::StepLimitExceeded`] if VM execution exhausts `options.max_steps`.
    pub fn try_is_match(&self, text: &str) -> Result<bool, MatchError> {
        Ok(vm_search_from(&self.program, text, 0, self.options.max_steps)?.is_some())
    }

    /// Unanchored search convenience wrapper returning `false` if step budget is exceeded.
    #[must_use]
    pub fn is_match(&self, text: &str) -> bool {
        self.try_is_match(text).unwrap_or(false)
    }

    /// Anchored check at byte offset `0`: returns `true` if a prefix of `text` matches `pattern`.
    ///
    /// Matches Java `Matcher.lookingAt()` semantics required by `dfdl:assert` / `dfdl:discriminator`
    /// with `testKind="pattern"`.
    ///
    /// # Errors
    /// Returns [`MatchError::StepLimitExceeded`] if VM execution exhausts `options.max_steps`.
    pub fn try_is_match_at_start(&self, text: &str) -> Result<bool, MatchError> {
        Ok(self.try_match_prefix_len(text)?.is_some())
    }

    /// Convenience wrapper for [`Self::try_is_match_at_start`] returning `false` on step overflow.
    #[must_use]
    pub fn is_match_at_start(&self, text: &str) -> bool {
        self.try_is_match_at_start(text).unwrap_or(false)
    }

    /// Full-string match check: returns `true` if `pattern` matches the entirety of `text` (`0..text.len()`).
    ///
    /// # Errors
    /// Returns [`MatchError::StepLimitExceeded`] if VM execution exhausts `options.max_steps`.
    pub fn try_is_full_match(&self, text: &str) -> Result<bool, MatchError> {
        Ok(
            vm_match_anchored(&self.program, text, 0, Some(text.len()), self.options.max_steps)?
                .is_some(),
        )
    }

    /// Convenience wrapper for [`Self::try_is_full_match`] returning `false` on step overflow.
    #[must_use]
    pub fn is_full_match(&self, text: &str) -> bool {
        self.try_is_full_match(text).unwrap_or(false)
    }

    /// Searches for the first match starting from byte offset `start` in `text`.
    ///
    /// # Errors
    /// Returns [`MatchError::StepLimitExceeded`] if VM execution exhausts `options.max_steps`.
    pub fn try_find_at(&self, text: &str, start: usize) -> Result<Option<Match>, MatchError> {
        if start > text.len() {
            return Ok(None);
        }
        let Some(slots) = vm_search_from(&self.program, text, start, self.options.max_steps)?
        else {
            return Ok(None);
        };
        Ok(slots_to_match(&slots))
    }

    /// Convenience wrapper for [`Self::try_find_at`] returning `None` on step overflow.
    #[must_use]
    pub fn find_at(&self, text: &str, start: usize) -> Option<Match> {
        self.try_find_at(text, start).ok().flatten()
    }

    /// Allocates reusable VM scratch buffers sized for this compiled pattern.
    #[must_use]
    pub fn create_scratch(&self) -> RegexScratch {
        RegexScratch(VmScratch::for_program(&self.program))
    }

    /// Searches for the first match starting from `start` while reusing `scratch`.
    ///
    /// # Errors
    /// Returns [`MatchError::StepLimitExceeded`] if VM execution exhausts `options.max_steps`.
    pub fn try_find_with_scratch(
        &self,
        text: &str,
        start: usize,
        scratch: &mut RegexScratch,
    ) -> Result<Option<Match>, MatchError> {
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

    /// Convenience wrapper for [`Self::try_find_with_scratch`] returning `None` on step overflow.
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

    /// Searches for the first match anywhere in `text`.
    ///
    /// # Errors
    /// Returns [`MatchError::StepLimitExceeded`] if VM execution exhausts `options.max_steps`.
    pub fn try_find(&self, text: &str) -> Result<Option<Match>, MatchError> {
        self.try_find_at(text, 0)
    }

    /// Searches for the first match anywhere in `text`, returning `None` on mismatch or step overflow.
    #[must_use]
    pub fn find(&self, text: &str) -> Option<Match> {
        self.try_find(text).ok().flatten()
    }

    /// Anchored prefix match at offset `0` returning consumed byte length (excluding lookahead).
    ///
    /// Implements `dfdl:lengthKind="pattern"` semantics (`Matcher.lookingAt()`).
    ///
    /// # Errors
    /// Returns [`MatchError::StepLimitExceeded`] if VM execution exhausts `options.max_steps`.
    pub fn try_match_prefix_len(&self, text: &str) -> Result<Option<usize>, MatchError> {
        let Some(slots) =
            vm_match_anchored(&self.program, text, 0, None, self.options.max_steps)?
        else {
            return Ok(None);
        };
        Ok(slots_to_match(&slots).map(|m| m.end()))
    }

    /// Convenience wrapper for [`Self::try_match_prefix_len`] returning `None` on step overflow.
    #[must_use]
    pub fn match_prefix_len(&self, text: &str) -> Option<usize> {
        self.try_match_prefix_len(text).ok().flatten()
    }

    /// Anchored prefix match at offset `0` reusing caller-supplied `scratch`.
    ///
    /// # Errors
    /// Returns [`MatchError::StepLimitExceeded`] if VM execution exhausts `options.max_steps`.
    pub fn try_match_prefix_len_with_scratch(
        &self,
        text: &str,
        scratch: &mut RegexScratch,
    ) -> Result<Option<usize>, MatchError> {
        let Some(slots) = vm_match_anchored_with_scratch(
            &self.program,
            text,
            0,
            None,
            self.options.max_steps,
            &mut scratch.0,
        )?
        else {
            return Ok(None);
        };
        Ok(slots_to_match(&slots).map(|m| m.end()))
    }

    /// Convenience wrapper for [`Self::try_match_prefix_len_with_scratch`] returning `None` on step overflow.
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
    /// # Errors
    /// Returns [`MatchError::StepLimitExceeded`] if VM execution exhausts `options.max_steps`.
    pub fn try_is_match_at_start_with_scratch(
        &self,
        text: &str,
        scratch: &mut RegexScratch,
    ) -> Result<bool, MatchError> {
        Ok(self.try_match_prefix_len_with_scratch(text, scratch)?.is_some())
    }

    /// Convenience wrapper for [`Self::try_is_match_at_start_with_scratch`] returning `false` on step overflow.
    #[must_use]
    pub fn is_match_at_start_with_scratch(
        &self,
        text: &str,
        scratch: &mut RegexScratch,
    ) -> bool {
        self.try_is_match_at_start_with_scratch(text, scratch)
            .unwrap_or(false)
    }

    /// Full-string match check reusing caller-supplied `scratch`.
    ///
    /// # Errors
    /// Returns [`MatchError::StepLimitExceeded`] if VM execution exhausts `options.max_steps`.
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

    /// Convenience wrapper for [`Self::try_is_full_match_with_scratch`] returning `false` on step overflow.
    #[must_use]
    pub fn is_full_match_with_scratch(
        &self,
        text: &str,
        scratch: &mut RegexScratch,
    ) -> bool {
        self.try_is_full_match_with_scratch(text, scratch)
            .unwrap_or(false)
    }

    /// Searches from `start` and returns full capture group spans if matched.
    ///
    /// # Errors
    /// Returns [`MatchError::StepLimitExceeded`] if VM execution exhausts `options.max_steps`.
    pub fn try_captures_at(&self, text: &str, start: usize) -> Result<Option<Captures>, MatchError> {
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

    /// Convenience wrapper for [`Self::try_captures_at`].
    #[must_use]
    pub fn captures_at(&self, text: &str, start: usize) -> Option<Captures> {
        self.try_captures_at(text, start).ok().flatten()
    }

    /// Searches from offset `0` and returns capture group spans if matched.
    ///
    /// # Errors
    /// Returns [`MatchError::StepLimitExceeded`] if VM execution exhausts `options.max_steps`.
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
#[must_use]
pub fn is_valid_dfdl_regex(pattern: &str) -> bool {
    DfdlRegex::new(pattern).is_ok()
}

/// Extracts group 0 match span from VM capture slots.
fn slots_to_match(slots: &VmSlots) -> Option<Match> {
    let start = (*slots.first()?)?;
    let end = (*slots.get(1)?)?;
    Some(Match { start, end })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn table68_disallowed_constructs_return_disallowed_error() {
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

    #[test]
    fn word_class_emits_portability_warning() {
        let re = DfdlRegex::new(r"\w+").unwrap();
        assert_eq!(re.warnings().len(), 1);
        assert!(matches!(
            re.warnings().first(),
            Some(RegexWarning::WordClassPortability { offset: 0 })
        ));
        assert!(re.is_match("hello_42"));

        let re2 = DfdlRegex::new(r"[^\W]+").unwrap();
        assert_eq!(re2.warnings().len(), 1);
        assert!(re2.is_full_match("café"));
    }

    #[test]
    fn octal_control_hex_and_surrogate_pair_escapes() {
        let re = DfdlRegex::new(r"\07\077\0377\cA\e\a\f").unwrap();
        assert!(re.is_full_match("\x07\x3F\u{FF}\x01\x1B\x07\x0C"));

        assert!(DfdlRegex::new(r"\0").is_err());

        let hex_re = DfdlRegex::new(r"\x41\x{0042}\x{1F600}\u0043\uD83D\uDE00").unwrap();
        assert!(hex_re.is_full_match("AB\u{1F600}C\u{1F600}"));
        assert!(DfdlRegex::new(r"\uD83D").is_err()); // lone surrogate rejected
    }

    #[test]
    fn quote_escape_works_outside_and_inside_char_classes() {
        let re = DfdlRegex::new(r"\Q[a-z]+(?=x)\E").unwrap();
        assert!(re.is_full_match("[a-z]+(?=x)"));

        let cls_re = DfdlRegex::new(r"[\Qa-z\E]+").unwrap();
        assert!(cls_re.is_full_match("a-za-"));
        assert!(!cls_re.is_full_match("b"));
    }

    #[test]
    fn nested_classes_intersection_and_subtraction() {
        let union_re = DfdlRegex::new(r"[a-d[m-p]]").unwrap();
        assert!(union_re.is_full_match("b"));
        assert!(union_re.is_full_match("n"));
        assert!(!union_re.is_full_match("g"));

        let intersect_re = DfdlRegex::new(r"[a-z&&[def]]").unwrap();
        assert!(intersect_re.is_full_match("d"));
        assert!(!intersect_re.is_full_match("a"));

        let subtract_re = DfdlRegex::new(r"[a-z&&[^aeiou]]").unwrap();
        assert!(subtract_re.is_full_match("b"));
        assert!(!subtract_re.is_full_match("e"));

        let lead_bracket = DfdlRegex::new(r"[]a]+").unwrap();
        assert!(lead_bracket.is_full_match("]a]"));

        let neg_lead_bracket = DfdlRegex::new(r"[^]a]").unwrap();
        assert!(!neg_lead_bracket.is_full_match("]"));
        assert!(!neg_lead_bracket.is_full_match("a"));
        assert!(neg_lead_bracket.is_full_match("b"));
    }

    #[test]
    fn unicode_properties_posix_scripts_and_blocks() {
        assert!(DfdlRegex::new(r"\p{L}+").unwrap().is_full_match("αβγ"));
        assert!(DfdlRegex::new(r"\p{IsLetter}+").unwrap().is_full_match("Abc"));
        assert!(DfdlRegex::new(r"\p{Greek}+").unwrap().is_full_match("Ωμέγα"));
        assert!(DfdlRegex::new(r"\p{IsCyrillic}+").unwrap().is_full_match("Привет"));
        assert!(DfdlRegex::new(r"\p{InBasicLatin}+").unwrap().is_full_match("ABC123!"));
        assert!(!DfdlRegex::new(r"\p{InBasicLatin}").unwrap().is_full_match("é"));
        assert!(DfdlRegex::new(r"\p{Block=Latin-1_Supplement}").unwrap().is_full_match("é"));
        assert!(DfdlRegex::new(r"\p{Alnum}+").unwrap().is_full_match("é12"));
        assert!(DfdlRegex::new(r"[[:xdigit:]]+").unwrap().is_full_match("DeadBeef09"));
        assert!(DfdlRegex::new(r"\h+\v+").unwrap().is_full_match(" \t\u{00A0}\r\n"));
        assert!(DfdlRegex::new(r"\p{UnknownBlockXYZ}").is_err());
    }

    #[test]
    fn unicode_case_folding_and_inline_flags() {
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

    #[test]
    fn possessive_quantifiers_and_atomic_groups() {
        let poss_plus = DfdlRegex::new(r"a++a").unwrap();
        assert!(!poss_plus.is_match("aaa"));

        let poss_plus_ok = DfdlRegex::new(r"a++b").unwrap();
        assert!(poss_plus_ok.is_full_match("aaab"));

        let poss_star = DfdlRegex::new(r"a*+a").unwrap();
        assert!(!poss_star.is_match("aa"));

        let poss_range = DfdlRegex::new(r"a{1,3}+a").unwrap();
        assert!(!poss_range.is_match("aaa"));
        assert!(poss_range.is_full_match("aaaa"));

        let atomic_fail = DfdlRegex::new(r"(?>a|ab)c").unwrap();
        assert!(!atomic_fail.is_match("abc"));

        let atomic_ok = DfdlRegex::new(r"(?>ab|a)c").unwrap();
        assert!(atomic_ok.is_full_match("abc"));
    }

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
        assert_eq!(lb.find("xxfoobar").map(|m| (m.start(), m.end())), Some((5, 8)));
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

    #[test]
    fn captures_and_numbered_or_named_backreferences() {
        let re = DfdlRegex::new(r"([a-z]+)-\1").unwrap();
        assert!(re.is_full_match("ab-ab"));
        assert!(!re.is_full_match("ab-ac"));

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

        let ml_caret = DfdlRegex::new(r"(?m)^").unwrap();
        assert!(ml_caret.find_at("a\n", 2).is_none());
        assert!(ml_caret.is_match(""));

        // \G anchors at search start offset
        let g = DfdlRegex::new(r"\G[a-z]+").unwrap();
        assert_eq!(g.find_at("123abc", 3).map(|m| (m.start(), m.end())), Some((3, 6)));
        assert!(g.find_at("123abc", 0).is_none());
    }

    #[test]
    fn invalid_quantifiers_preserve_java_style_messages() {
        let e1 = DfdlRegex::new(r"[a-z]{1, 2}").unwrap_err();
        assert!(e1.message().contains("Unclosed counted closure near index"), "got: {e1}");

        let e2 = DfdlRegex::new(r"[a-z]{B}").unwrap_err();
        assert!(e2.message().contains("Illegal repetition near index"), "got: {e2}");

        let e3 = DfdlRegex::new(r"*").unwrap_err();
        assert!(e3.message().contains("Dangling meta character '*' near index"), "got: {e3}");
    }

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
            },
        )
        .unwrap();
        let input = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaac";
        let err = redos.try_is_match(input).unwrap_err();
        assert_eq!(err, MatchError::StepLimitExceeded { limit: 5_000 });
    }

    #[test]
    fn dfdl_entities_are_treated_literally() {
        let re = DfdlRegex::new("%SP;").unwrap();
        assert!(re.is_full_match("%SP;"));
        assert!(!re.is_full_match(" "));
    }

    #[test]
    fn xsd_pattern_rejects_lookaround_and_matches_full_string() {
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

        let xsd_re = DfdlRegex::new_xsd_pattern(r"[a-z]+").unwrap();
        assert!(xsd_re.is_full_match("abc"));
        assert!(!xsd_re.is_full_match("abc1"));

        let alt_re = DfdlRegex::new_xsd_pattern(r".*(a|e|i|o|u).*").unwrap();
        assert!(alt_re.is_full_match("hello"));
        assert!(!alt_re.is_full_match("rhythm"));

        let dfdl708 =
            DfdlRegex::new_xsd_pattern(r"[.A-Za-z0-9!#$%&'*+\-/=?\^_`{|}~]+").unwrap();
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

    #[test]
    fn start_literal_prefilter_preserves_unicode_and_find_at_semantics() {
        let re = DfdlRegex::new(r"é\d+").unwrap();
        let hay = "zzz café12 thé345";
        let m1 = re.find(hay).unwrap();
        assert_eq!(hay.get(m1.start()..m1.end()), Some("é12"));
        let m2 = re.find_at(hay, m1.end()).unwrap();
        assert_eq!(hay.get(m2.start()..m2.end()), Some("é345"));
        assert_eq!(re.find_at(hay, m2.end()), None);

        let re_empty_ok = DfdlRegex::new(r"a*").unwrap();
        let me = re_empty_ok.find("xyz").unwrap();
        assert_eq!((me.start(), me.end()), (0, 0));
    }

    #[test]
    fn ascii_bitmap_prefilter_and_scratch_reuse_cover_classes_alternations_and_unicode() {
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

        let re_ci = DfdlRegex::new(r"(?i)abc").unwrap();
        assert!(matches!(
            re_ci.program.start_prefilter,
            crate::compiler::StartPrefilter::AsciiBitmap(_)
        ));
        assert_eq!(re_ci.find("xxAbCyy").map(|m| (m.start(), m.end())), Some((2, 5)));

        let re_alt = DfdlRegex::new(r"foo|bar").unwrap();
        assert!(matches!(
            re_alt.program.start_prefilter,
            crate::compiler::StartPrefilter::AsciiBitmap(_)
        ));
        assert_eq!(re_alt.find("zzz bar").map(|m| (m.start(), m.end())), Some((4, 7)));

        let re_digit = DfdlRegex::new(r"\d+").unwrap();
        assert_eq!(re_digit.find("id=42").map(|m| (m.start(), m.end())), Some((3, 5)));

        let re_unicode = DfdlRegex::new(r"\p{L}+").unwrap();
        assert_eq!(re_unicode.find("123café4").map(|m| (m.start(), m.end())), Some((3, 8)));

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
        assert_eq!(re_simple.match_prefix_len_with_scratch("123abc", &mut shared), Some(3));
        assert!(re_cap.is_match_at_start_with_scratch("aaab", &mut shared));
        assert!(re_simple.is_full_match_with_scratch("9876", &mut shared));
        assert!(!re_simple.is_full_match_with_scratch("98a", &mut shared));
    }

    #[test]
    fn nested_lookaround_depth_limit_prevents_stack_overflow() {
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
            },
        )
        .unwrap();
        let err = re.try_is_match("a").unwrap_err();
        assert_eq!(err, MatchError::LookaroundDepthExceeded { limit: 32 });
    }

    #[test]
    fn backtrack_stack_limit_prevents_unbounded_growth() {
        // Greedy `a*` appends undo records and backtrack frames linearly per matched 'a';
        // >262,144 'a's hits the undo/backtrack bounded cap cleanly before 32M VM steps.
        let re = DfdlRegex::new("a*b").unwrap();
        let input = "a".repeat(crate::vm::DEFAULT_MAX_BACKTRACK_FRAMES + 16);
        let err = re.try_is_match(&input).unwrap_err();
        assert_eq!(
            err,
            MatchError::BacktrackLimitExceeded {
                limit: crate::vm::DEFAULT_MAX_UNDO_ENTRIES
            }
        );
    }
}
