//! DFDL 1.0 Section 19 regular-expression engine re-export and compatibility tests.
//!
//! # Architecture Role
//! Exposes the standalone `#![no_std]` `dfdl_regex` crate inside `dfdl_core::pattern`
//! for use by `dfdl:lengthKind="pattern"` scanning, `dfdl:assert` / `dfdl:discriminator`
//! with `testKind="pattern"`, and XML Schema `xs:pattern` facet validation.
//!
//! # Key Invariants
//! - Implements the inclusive subset of Java 7+ and ICU regular expressions conforming to
//!   UTS #18 Level 1 (`UNICODE_CASE` and `UNICODE_CHARACTER_CLASS` enabled by default).
//! - Enforces DFDL 1.0 Table 68 disallowed constructs (e.g., `\Uhhhhhhhh`, `\X`, `(?#...)`)
//!   at pattern compilation time while supporting lookarounds, atomic groups, possessive
//!   quantifiers, and backreferences.
//! - `DfdlRegex::match_prefix_len` performs an anchored prefix match starting at byte index `0`
//!   (the semantics required by `dfdl:lengthKind="pattern"`), whereas `DfdlRegex::is_match`
//!   searches anywhere in the input string (`unanchored`).
//!
//! # Normative References
//! - [DFDL 1.0 §6.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570074) (DFDL Regular Expressions)
//! - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (`dfdl:assert` and `dfdl:discriminator`)
//! - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`dfdl:lengthKind="pattern"`)
//! - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) (Regular Expression Syntax and Table 68)
//! - [XML Schema 1.0 Regular Expressions](https://www.w3.org/TR/xmlschema-2/#regexs)

// Re-export the compiled pattern handle, scratch buffers, options, capture views,
// validation helper, and diagnostic error/warning types from `dfdl_regex`.
pub use dfdl_regex::{
    is_valid_dfdl_regex, Captures, CompileOptions, DfdlRegex, Match, MatchError, RegexError,
    RegexErrorKind, RegexScratch, RegexWarning,
};

/// Compiles an XML Schema `xs:pattern` facet regex, deferring only `DisallowedConstruct` errors.
///
/// Constructs disallowed by the XSD Part 2 subset (such as lookarounds in `regexLookaheadFail2`
/// or `\Q...\E` / `\h`) return `Ok(None)` so runtime `dfdl:checkConstraints(.)` / facet checks
/// report `ValidationKind::FacetPattern` as expected by Daffodil TDML tests. Genuine syntax or
/// compiler-limit errors fail immediately with `SdeKind::InvalidRegex` (`SF-05`).
pub fn compile_xsd_pattern_or_defer(
    pattern: &str,
) -> dfdl_types::error::DFDLResult<Option<DfdlRegex>> {
    match DfdlRegex::new_xsd_pattern(pattern) {
        Ok(re) => Ok(Some(re)),
        Err(err) if err.kind == RegexErrorKind::DisallowedConstruct => Ok(None),
        Err(err) => Err(dfdl_types::error::DFDLError::sde(
            dfdl_types::SdeKind::InvalidRegex,
            &alloc::format!(
                "Schema Definition Error: Invalid xs:pattern facet '{}': {}",
                pattern,
                err
            ),
        )),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
/// Integration and regression tests verifying DFDL 1.0 Section 19 pattern semantics.
mod tests {
    use super::*;

    /// Verifies anchored prefix matching consumes the full match length at offset 0
    /// and rejects inputs whose match does not begin at byte 0.
    #[test]
    fn plain_pattern_consumes_whole_match() {
        // Arrange: compile a greedy character-class pattern.
        let re = DfdlRegex::new("[a-c]+").unwrap();
        // Assert: leading `"abc"` yields byte length 3; non-leading `"xabc"` returns `None`.
        assert_eq!(re.match_prefix_len("abcd"), Some(3));
        assert_eq!(re.match_prefix_len("xabc"), None);
    }

    /// Verifies reluctant quantification paired with positive lookahead stops immediately
    /// before the terminator without consuming the terminator bytes.
    ///
    /// Models the canonical `dfdl:lengthKind="pattern"` delimiter-scanning idiom.
    #[test]
    fn lazy_lookahead_stops_before_terminator() {
        // Arrange: lazy wildcard terminated by zero-width lookahead `(?=END)`.
        let re = DfdlRegex::new(".*?(?=END)").unwrap();
        // Assert: stops at index 3 before `"END"`, returns 0 at immediate `"END"`, and fails if absent.
        assert_eq!(re.match_prefix_len("abcENDxyz"), Some(3));
        assert_eq!(re.match_prefix_len("ENDxyz"), Some(0));
        assert_eq!(re.match_prefix_len("no terminator"), None);
    }

    /// Verifies positive lookahead containing end-of-input anchor `$` matches either
    /// before a delimiter or at EOF without consuming the delimiter.
    #[test]
    fn lookahead_with_dollar_alternative() {
        // Arrange: lazy scan ending on non-backslash followed by `,` or end-of-string `$`.
        let re = DfdlRegex::new(r".*?[^\\](?=,|$)").unwrap();
        // Assert: matches up to `,` on delimited input and full length at EOF.
        assert_eq!(re.match_prefix_len("ab,cd"), Some(2));
        assert_eq!(re.match_prefix_len("abcd"), Some(4));
    }

    /// Verifies top-level alternation where one branch ends in a lookahead and another
    /// branch is a plain fixed-length fallback.
    #[test]
    fn top_level_alternation_with_lookahead_in_one_branch() {
        // Arrange: first branch matches up to 9 non-terminator chars before `END`; second takes 10 chars.
        let re = DfdlRegex::new("[^END]{0,9}(?=END)|.{10}").unwrap();
        // Assert: first branch wins on `"abcEND"` (length 3); second branch matches 10-char fallback.
        assert_eq!(re.match_prefix_len("abcEND"), Some(3));
        assert_eq!(re.match_prefix_len("0123456789ab"), Some(10));
    }

    /// Verifies characters `(?= ` inside a character class `[...]` and escaped `\(`
    /// are parsed as literal characters rather than lookahead group openers.
    #[test]
    fn lookahead_marker_inside_class_or_escape_is_literal() {
        // Arrange: `[` class containing `(`, `?`, `=` followed by literal `(`.
        let re = DfdlRegex::new(r"[(?=]+\(").unwrap();
        // Assert: matches all 4 literal characters `"(?=("`.
        assert_eq!(re.match_prefix_len("(?=("), Some(4));
    }

    /// Verifies numbered and named capture groups preceding a lookahead do not corrupt
    /// match boundaries or prefix-length reporting.
    #[test]
    fn capture_groups_before_lookahead_do_not_shift_marker() {
        // Numbered capture groups `(\d)(\d)` followed by lookahead `(?=\D+)`.
        let re = DfdlRegex::new(r"(\d)(\d)(?=\D+)").unwrap();
        assert_eq!(re.match_prefix_len("12ab"), Some(2));
        // Named capture group `(?<n>\d\d)` followed by lookahead `(?=\D+)`.
        let re = DfdlRegex::new(r"(?<n>\d\d)(?=\D+)").unwrap();
        assert_eq!(re.match_prefix_len("12ab"), Some(2));
    }

    /// Verifies DFDL 1.0 Section 19 lookarounds are supported while Table 68 disallowed
    /// constructs and malformed syntax are rejected at compile time.
    #[test]
    fn section19_lookaround_supported_and_table68_rejected() {
        // Section 19 supports negative lookahead and bounded lookbehind natively
        assert!(DfdlRegex::new("a(?!b)").unwrap().is_match("ac"));
        assert!(!DfdlRegex::new("a(?!b)").unwrap().is_match("ab"));
        assert!(DfdlRegex::new("(?<=a)b").unwrap().is_match("ab"));
        assert!(!DfdlRegex::new("(?<=a)b").unwrap().is_match("cb"));

        // Table 68 disallowed constructs and unbalanced syntax remain rejected
        assert!(DfdlRegex::new(r"\U0010ffff").is_err());
        assert!(DfdlRegex::new(r"\X").is_err());
        assert!(DfdlRegex::new(r"(?#comment)").is_err());
        assert!(DfdlRegex::new("(unbalanced").is_err());
    }

    /// Verifies `DfdlRegex::is_match` searches unanchored across the entire input string,
    /// contrasting with the anchored prefix semantics of `match_prefix_len`.
    #[test]
    fn is_match_is_unanchored() {
        // Arrange: pattern matching `'b'` only when followed by `'c'`.
        let re = DfdlRegex::new("b(?=c)").unwrap();
        // Assert: matches `"bc"` inside `"abc"` at offset 1, and rejects `"abd"`.
        assert!(re.is_match("abc"));
        assert!(!re.is_match("abd"));
    }
}
