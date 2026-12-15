//! DFDL 1.0 Section 19 regular-expression engine re-export and compatibility tests.
//!
//! Backed by the [`dfdl_regex`] crate implementing the inclusive subset of Java 7+ and ICU
//! regular expressions conforming to UTS #18 Level 1 (`UNICODE_CASE` and `UNICODE_CHARACTER_CLASS`
//! enabled by default), enforcing Table 68 disallowed constructs and supporting lookarounds,
//! atomic groups, possessive quantifiers, and backreferences.
//!
//! Normative reference: [DFDL 1.0 §6.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570074), [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229), [XML Schema 1.0 Regular Expressions](https://www.w3.org/TR/xmlschema-2/#regexs).

pub use dfdl_regex::{
    is_valid_dfdl_regex, Captures, CompileOptions, DfdlRegex, Match, MatchError, RegexError,
    RegexErrorKind, RegexScratch, RegexWarning,
};

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn plain_pattern_consumes_whole_match() {
        let re = DfdlRegex::new("[a-c]+").unwrap();
        assert_eq!(re.match_prefix_len("abcd"), Some(3));
        assert_eq!(re.match_prefix_len("xabc"), None);
    }

    #[test]
    fn lazy_lookahead_stops_before_terminator() {
        let re = DfdlRegex::new(".*?(?=END)").unwrap();
        assert_eq!(re.match_prefix_len("abcENDxyz"), Some(3));
        assert_eq!(re.match_prefix_len("ENDxyz"), Some(0));
        assert_eq!(re.match_prefix_len("no terminator"), None);
    }

    #[test]
    fn lookahead_with_dollar_alternative() {
        let re = DfdlRegex::new(r".*?[^\\](?=,|$)").unwrap();
        assert_eq!(re.match_prefix_len("ab,cd"), Some(2));
        assert_eq!(re.match_prefix_len("abcd"), Some(4));
    }

    #[test]
    fn top_level_alternation_with_lookahead_in_one_branch() {
        let re = DfdlRegex::new("[^END]{0,9}(?=END)|.{10}").unwrap();
        assert_eq!(re.match_prefix_len("abcEND"), Some(3));
        assert_eq!(re.match_prefix_len("0123456789ab"), Some(10));
    }

    #[test]
    fn lookahead_marker_inside_class_or_escape_is_literal() {
        let re = DfdlRegex::new(r"[(?=]+\(").unwrap();
        assert_eq!(re.match_prefix_len("(?=("), Some(4));
    }

    #[test]
    fn capture_groups_before_lookahead_do_not_shift_marker() {
        let re = DfdlRegex::new(r"(\d)(\d)(?=\D+)").unwrap();
        assert_eq!(re.match_prefix_len("12ab"), Some(2));
        let re = DfdlRegex::new(r"(?<n>\d\d)(?=\D+)").unwrap();
        assert_eq!(re.match_prefix_len("12ab"), Some(2));
    }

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

    #[test]
    fn is_match_is_unanchored() {
        let re = DfdlRegex::new("b(?=c)").unwrap();
        assert!(re.is_match("abc"));
        assert!(!re.is_match("abd"));
    }
}
