//! Pest-based parser, validator, and pre-compiled IR for ICU `textNumberPattern` (DFDL §13.6.1–§13.6.2).
//!
//! # Purpose and Architecture Role
//!
//! DFDL delegates text-number formatting and parsing syntax to ICU `DecimalFormat`
//! patterns (`dfdl:textNumberPattern`), extended with virtual decimal (`V`), implied
//! scaling (`P`), and `textNumberRep="zoned"` semantics. Re-parsing the pattern
//! string on every runtime element parse or unparse would be prohibitively expensive
//! and could defer schema errors to runtime. Instead, this module parses and
//! validates `textNumberPattern` once during schema compilation and emits a
//! self-contained `CompiledNumberPattern` stored in `crate::ir::TextNumberExtras`.
//!
//! # Two-Pass Grammar and Diagnostic Pipeline
//!
//! All structural grammar rules live in `number_pattern.pest` and are driven by
//! three Pest entry points:
//! 1. `Rule::strict_pattern`: validates conformant ICU/DFDL patterns (subpattern
//!    splitting on unquoted `;`, all four `*<pad>` placements, quoted and unquoted
//!    affixes, `@` significant digits, `V` virtual decimal, `P` implied scaling,
//!    standard/scientific decimal bodies, and dual integer grouping).
//! 2. `Rule::zoned_pattern`: validates the restricted DFDL §13.6.2 subset for
//!    `textNumberRep="zoned"` and extracts `CompiledZonedPattern`.
//! 3. `Rule::diag_pattern`: fallback lexical tokenizer invoked ONLY when
//!    `strict_pattern` rejects a pattern (to emit exact Schema Definition Error
//!    diagnostics via `diagnose_invalid_pattern`) or when unit tests call
//!    `CompiledNumberPattern::parse_lenient`.
//!
//! # Key Invariants
//!
//! - Quoted literals (`'...'`) and doubled apostrophes (`''`) inside affixes are
//!   unquoted into `clean`, `clean_negate_plus`, and `clean_strip_plus` while
//!   preserving the original `raw` slice.
//! - Each subpattern accepts at most one `*<pad_char>` specifier, and `*` padding
//!   is forbidden on `V` and `P` bodies.
//! - Grouping separators (`,`) are disallowed with scientific notation (`E`), and
//!   presence of `,` or `@` requires `textStandardGroupingSeparator` or
//!   `textStandardDecimalSeparator` to be explicitly defined in the schema.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
//! - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
//! - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
//! - [Unicode LDML Numbers](https://unicode.org/reports/tr35/tr35-numbers.html)
//!
//! # Pattern Anatomy and Subpattern Splitting
//!
//! An ICU `DecimalFormat` pattern is partitioned on an unquoted `;` into a
//! mandatory positive subpattern and an optional negative subpattern:
//!
//! ```text
//! *0'$'#,##0.00;($#,##0.00)
//! │││  │        │ │       │
//! │││  │        │ │       └─ negative suffix (")")
//! │││  │        │ └─ negative prefix ("($")
//! │││  │        └─ unquoted ';' subpattern separator
//! │││  └─ positive standard decimal body ("#,##0.00", grouping=(3,3))
//! ││└─ positive quoted prefix ("'$'" -> clean "$")
//! └─ pad specifier BeforePrefix ("*0")
//! ```
//!
//! When the negative subpattern is omitted, DFDL derives negative affix matching
//! from the positive affixes (`CompiledAffix::clean_negate_plus` when `+` is present,
//! or an implicit leading `-` handled by the runtime parser/unparser).
//!
//! # Numeric Body Variants (`NumberBodyKind`)
//!
//! Every positive subpattern body compiles to one of four mutually exclusive forms:
//! - `Standard`: `#` optional digits, `0-9` mandatory/rounding digits, `,` grouping,
//!   `.` decimal point, and optional `E` / `E+` exponent (`#,##0.00`, `0.###E+0`).
//! - `SignificantDigits`: `@` followed by optional `#` and optional `E` / `E+`
//!   exponent (`@@#`, `@##E+0`). Requires `textStandardDecimalSeparator`.
//! - `VirtualDecimal`: `V` representing an implied decimal point with mandatory
//!   digits after `V` (`#,##0V00`, `+0000V00`).
//! - `ScalingP`: leading or trailing `P` characters representing power-of-10 scaling
//!   without materialized zeros (`PP000`, `##0PP+`).
//!
//! # Lax vs. Strict Affix Policy
//!
//! Under `dfdl:textNumberCheckPolicy="lax"`, affixes composed solely of whitespace
//! or quoted literals (`lax_optional_no_plus`), or additionally unquoted `+`
//! (`lax_optional_allow_plus`), can be skipped if absent in the input text.
//! Standalone `''` escapes and unquoted non-whitespace literals remain mandatory.

extern crate alloc;

use alloc::string::String;

use pest::Parser;

use dfdl_types::error::{DFDLError, DFDLResult};

mod compile;
mod diagnostics;
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;

use compile::compile_strict_subpattern;
pub use compile::compute_dual_grouping_sizes;
pub use diagnostics::validate_zoned_pattern;
use diagnostics::{
    build_diag_affix, compile_diag_subpattern, diagnose_invalid_pattern, tokenize_diag,
    BodyMetrics, DiagToken,
};

/// Private wrapper isolating the Pest-derived parser and generated `Rule` enum.
///
/// `missing_docs` is suppressed inside this submodule because `#[derive(Parser)]`
/// generates the `Rule` enum variants directly from `number_pattern.pest` without
/// doc comments.
mod pest_grammar {
    #![allow(missing_docs)]
    use pest_derive::Parser;

    /// Pest parser generated from `schema/common/number_pattern.pest`.
    #[derive(Parser)]
    #[grammar = "common/number_pattern.pest"]
    pub(super) struct NumberPatternPestParser;
}

use pest_grammar::{NumberPatternPestParser, Rule};

/// Position of `*<pad_char>` padding within an ICU `DecimalFormat` subpattern.
///
/// ICU `DecimalFormat` (and DFDL §13.6.1) allows at most one `*<pad_char>` escape
/// per subpattern to pad formatted numbers up to a fixed format width. The pad
/// character may appear in exactly one of four slots relative to the prefix,
/// numeric body, and suffix. Note that `*` padding is disallowed when the
/// numeric body uses virtual decimal (`V`) or implied scaling (`P`).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
/// - [Unicode LDML Numbers](https://unicode.org/reports/tr35/tr35-numbers.html)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatternPadPos {
    /// `*<pad_char>` precedes the prefix (for example, `*#00` or `*0'$'#,##0.00`).
    ///
    /// Padding characters are inserted/stripped before the prefix text.
    BeforePrefix,
    /// `*<pad_char>` follows the prefix and precedes the numeric body (for example, `$*#00`).
    ///
    /// Padding characters appear between the prefix and the first digit/sign of the body.
    AfterPrefix,
    /// `*<pad_char>` follows the numeric body and precedes the suffix (for example, `00*#USD`).
    ///
    /// Padding characters appear between the last digit of the body and the suffix text.
    BeforeSuffix,
    /// `*<pad_char>` follows the suffix (for example, `00USD*#`).
    ///
    /// Padding characters are inserted/stripped after the suffix text.
    AfterSuffix,
}

/// Pre-compiled prefix or suffix affix of a `textNumberPattern` subpattern.
///
/// Affixes hold literal text, quoted escapes (`'...'` and `''`), sign markers
/// (`+`, `-`), scaling signs (`%`, `‰`), and whitespace surrounding the numeric
/// body. Pre-computing `clean`, `clean_negate_plus`, `clean_strip_plus`, and the
/// `lax_optional_*` flags avoids repeated quote-unescaping and sign-rewriting
/// during runtime parsing and unparsing.
///
/// # Examples
///
/// ```text
/// "+'$'"      -> clean="+$", clean_negate_plus="-$", clean_strip_plus="$",
///                has_unquoted_plus=true, lax_optional_no_plus=false, lax_optional_allow_plus=true
/// "'USD '"    -> clean="USD ", has_whitespace=true,
///                lax_optional_no_plus=true, lax_optional_allow_plus=true
/// "''"        -> clean="'", lax_optional_no_plus=false, lax_optional_allow_plus=false
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
/// - [Unicode LDML Numbers](https://unicode.org/reports/tr35/tr35-numbers.html)
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledAffix {
    /// Raw affix slice from the pattern (excluding any adjacent `*<pad_char>` specifier).
    pub raw: String,
    /// Unquoted literal text (`'...'` unwrapped, doubled `''` collapsed to `'`).
    pub clean: String,
    /// Unquoted text with every unquoted `+` replaced by `-`.
    ///
    /// Used when no explicit negative subpattern is present and the positive
    /// subpattern specifies an unquoted `+` sign indicator.
    pub clean_negate_plus: String,
    /// Unquoted text with every unquoted `+` removed.
    ///
    /// Used during `textNumberCheckPolicy="lax"` parsing when an optional `+`
    /// sign is omitted in the input data.
    pub clean_strip_plus: String,
    /// Whether the affix contains at least one unquoted `+` sign indicator.
    pub has_unquoted_plus: bool,
    /// Whether the unquoted `clean` text contains any Unicode whitespace character.
    pub has_whitespace: bool,
    /// True when the affix is optional under `textNumberCheckPolicy="lax"` (ignoring `+`).
    ///
    /// Only affixes composed purely of whitespace or quoted literals (excluding
    /// escaped `''` and unquoted `+`, `-`, `%`, `‰`, or ordinary characters) are
    /// optional under strict no-plus lax matching.
    pub lax_optional_no_plus: bool,
    /// True when the affix is optional under `textNumberCheckPolicy="lax"` (allowing unquoted `+`).
    ///
    /// Differs from `lax_optional_no_plus` in that unquoted `+` does not clear
    /// this flag, allowing `+` to be treated as optional in lax mode.
    pub lax_optional_allow_plus: bool,
    /// Whether the affix contains an unquoted disallowed special character (`E`, `.`, or `,`).
    ///
    /// Always `false` when compiled through `Rule::strict_pattern` (which rejects
    /// these characters grammatically); set by `build_diag_affix` for error reporting.
    pub has_disallowed_affix_special: bool,
}

/// Default empty `CompiledAffix` implementation.
///
/// An empty affix contains no required characters, so both `lax_optional_no_plus`
/// and `lax_optional_allow_plus` default to `true`.
impl Default for CompiledAffix {
    /// Returns an empty affix where all strings are empty and lax-optional flags are `true`.
    fn default() -> Self {
        Self {
            raw: String::new(),
            clean: String::new(),
            clean_negate_plus: String::new(),
            clean_strip_plus: String::new(),
            has_unquoted_plus: false,
            has_whitespace: false,
            lax_optional_no_plus: true,
            lax_optional_allow_plus: true,
            has_disallowed_affix_special: false,
        }
    }
}

/// Pre-compiled positive or negative subpattern of an ICU `textNumberPattern`.
///
/// An ICU pattern consists of a positive subpattern and an optional negative
/// subpattern separated by an unquoted `;` (for example, `#,##0.00;(#,##0.00)`).
/// Each subpattern is decomposed into an optional `*<pad_char>`, a `prefix`, a
/// numeric `body`, and a `suffix`.
///
/// # Examples
///
/// ```text
/// "*0'$'#,##0.00" -> pad=Some(('0', BeforePrefix)), prefix.clean="$",
///                    body="#,##0.00", body_target_len=8
/// "#,##0V00"      -> body="#,##0V00", body_target_len=7 ('V' excluded)
/// "PP000"         -> body="PP000", body_target_len=3 ('P' excluded)
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompiledNumberSubpattern {
    /// Raw subpattern string slice verbatim from the source pattern.
    pub raw: String,
    /// Leading affix preceding the digit/scaling body.
    pub prefix: CompiledAffix,
    /// Trailing affix following the digit/scaling body.
    pub suffix: CompiledAffix,
    /// Digit/scaling body slice (excluding affixes and `*<pad_char>`).
    pub body: String,
    /// Display target width of `body` in Unicode scalar values, excluding zero-width `V` and `P` markers.
    ///
    /// Used when computing pad widths for fixed-width `*<pad_char>` formatting.
    pub body_target_len: usize,
    /// Optional `*<pad_char>` character and its placement relative to `prefix` and `suffix`.
    pub pad: Option<(char, PatternPadPos)>,
}

/// Structural classification of the positive `textNumberPattern` numeric body.
///
/// DFDL §13.6.1 supports four mutually exclusive body families: standard
/// decimal/scientific (`#`, `0-9`, `,`, `.`, `E`), significant-digit (`@`, `#`, `E`),
/// virtual decimal (`V`), and implied power-of-10 scaling (`P`).
///
/// # Examples
///
/// ```text
/// "#,##0.00" -> Standard { has_decimal: true, ends_with_dot: false, has_exp: false, exp_requires_plus: false }
/// "@##E+0"   -> SignificantDigits { has_exp: true, exp_requires_plus: true }
/// "#,##0V00" -> VirtualDecimal { v_scale: 2 }
/// "PP000"    -> ScalingP { p_left: 2, p_right: 0, digit_slots: 3 }
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
/// - [Unicode LDML Numbers](https://unicode.org/reports/tr35/tr35-numbers.html)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumberBodyKind {
    /// Standard decimal or scientific pattern (`#`, `0-9`, `,`, `.`, `E`).
    Standard {
        /// True if the mantissa contains an unquoted decimal point `.`.
        has_decimal: bool,
        /// True if the mantissa ends with a trailing `.` and has no fraction digits (e.g. `#0.`).
        ends_with_dot: bool,
        /// True if the body includes an `E` exponent specification.
        has_exp: bool,
        /// True if the exponent specifies an explicit `+` sign (`E+0`).
        exp_requires_plus: bool,
    },
    /// Significant-digit pattern (`@` followed by optional `#` and optional `E` exponent).
    SignificantDigits {
        /// True if the body includes an `E` exponent specification.
        has_exp: bool,
        /// True if the exponent specifies an explicit `+` sign (`@##E+0`).
        exp_requires_plus: bool,
    },
    /// Virtual decimal point (`V`) pattern, representing an implied decimal point in text.
    VirtualDecimal {
        /// Number of mandatory digit slots (`0-9`) following `V`.
        v_scale: usize,
    },
    /// Implied decimal scaling (`P`) pattern, multiplying/dividing by `10^p` without storing zeros.
    ScalingP {
        /// Count of leading `P` characters before digits (scales down by `10^-(p_left + digit_slots)`).
        p_left: usize,
        /// Count of trailing `P` characters after digits (scales up by `10^p_right`).
        p_right: usize,
        /// Number of digit slots (`0-9` and `#`) adjacent to `P`.
        digit_slots: usize,
    },
}

/// Default `NumberBodyKind` implementation returning a plain integer `Standard` descriptor.
impl Default for NumberBodyKind {
    /// Returns `NumberBodyKind::Standard` with all boolean flags initialized to `false`.
    fn default() -> Self {
        Self::Standard {
            has_decimal: false,
            ends_with_dot: false,
            has_exp: false,
            exp_requires_plus: false,
        }
    }
}

/// Pre-compiled representation of a `textNumberPattern` for `textNumberRep="zoned"` (DFDL §13.6.2).
///
/// Zoned decimal patterns restrict ICU syntax to digits `0-9` (and optional `#`),
/// at most one leading or trailing `+` sign specifier, and optional virtual decimal
/// (`V`) or implied scaling (`P`) markers. Subpattern separators `;`, padding `*`,
/// grouping `,`, explicit `.`, and scientific `E` are forbidden.
///
/// # Examples
///
/// ```text
/// "+0000V00" -> is_leading=true,  req_digits=6, digit_slots=6, v_scale=2
/// "0000V00+" -> is_trailing=true, req_digits=6, digit_slots=6, v_scale=2
/// "PP000"    -> p_left=2,         req_digits=3, digit_slots=3
/// "##0PP+"   -> is_trailing=true, p_right=2,    req_digits=1, digit_slots=3
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompiledZonedPattern {
    /// True if the pattern begins with a leading `+` sign specifier (`+000`).
    pub is_leading: bool,
    /// True if the pattern ends with a trailing `+` sign specifier (`000+`).
    pub is_trailing: bool,
    /// Mandatory digit count (`0-9`), clamped to at least `1`.
    pub req_digits: usize,
    /// Total digit slots (`0-9` and `#`), clamped to at least `req_digits`.
    pub digit_slots: usize,
    /// Number of virtual decimal fraction digits following `'V'`.
    pub v_scale: usize,
    /// Count of leading implied scaling `'P'` markers (`PP00`).
    pub p_left: usize,
    /// Count of trailing implied scaling `'P'` markers (`00PP`).
    pub p_right: usize,
    /// Pre-computed rounding increment string (e.g. `"0.05"`) derived from pattern digits `1-9`, if any.
    pub pattern_increment: Option<String>,
}

impl CompiledZonedPattern {
    /// Default `"+0"` zoned pattern metadata used when `textNumberPattern` is omitted.
    ///
    /// # Returns
    ///
    /// A `CompiledZonedPattern` with `is_leading = true`, `req_digits = 1`,
    /// `digit_slots = 1`, zero scaling, and no `pattern_increment`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
    #[inline]
    #[must_use]
    pub const fn default_plus_zero() -> Self {
        Self {
            is_leading: true,
            is_trailing: false,
            req_digits: 1,
            digit_slots: 1,
            v_scale: 0,
            p_left: 0,
            p_right: 0,
            pattern_increment: None,
        }
    }

    /// Parses and compiles a zoned pattern using `Rule::zoned_pattern`.
    ///
    /// # Arguments
    ///
    /// - `pat`: Raw `textNumberPattern` string to test against the zoned grammar.
    ///
    /// # Returns
    ///
    /// `Some(CompiledZonedPattern)` when `pat` matches `Rule::zoned_pattern`, or
    /// `None` if `pat` uses features outside the DFDL §13.6.2 zoned subset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
    #[must_use]
    pub fn compile_optional(pat: &str) -> Option<Self> {
        // Bound Pest input length and call budget before parsing (`AUD-F09`).
        const MAX_PEST_INPUT_BYTES: usize = 65_536;
        if pat.len() > MAX_PEST_INPUT_BYTES {
            return None;
        }
        dfdl_core::util::init_pest_call_limit();
        // Parse against the zoned subset; non-zoned patterns yield `None`.
        let mut pairs = NumberPatternPestParser::parse(Rule::zoned_pattern, pat).ok()?;
        let root = pairs.next()?;
        Some(Self::from_pest_pair(root))
    }

    /// Builds a `CompiledZonedPattern` from a validated `Rule::zoned_pattern` Pest AST node.
    ///
    /// # Arguments
    ///
    /// - `root`: Root `Pair<'_, Rule>` produced by parsing `Rule::zoned_pattern`.
    ///
    /// # Returns
    ///
    /// Populated `CompiledZonedPattern` with `req_digits >= 1`, `digit_slots >= req_digits`,
    /// sign placement flags, `V`/`P` scaling counts, and any pattern-derived rounding increment.
    fn from_pest_pair(root: pest::iterators::Pair<'_, Rule>) -> Self {
        let mut is_leading = false;
        let mut is_trailing = false;
        // Tracks whether the numeric body has been visited so `+` before vs. after is distinguished.
        let mut seen_body = false;
        let mut req_digits = 1usize;
        let mut digit_slots = 1usize;
        let mut v_scale = 0usize;
        let mut p_left = 0usize;
        let mut p_right = 0usize;
        let mut pat_inc = None;

        for child in root.into_inner() {
            match child.as_rule() {
                Rule::plus_sign => {
                    // Grammar permits at most one `+`, either before or after `zoned_body`.
                    if seen_body {
                        is_trailing = true;
                    } else {
                        is_leading = true;
                    }
                }
                Rule::zoned_virtual_decimal => {
                    seen_body = true;
                    let raw = child.as_str();
                    let child_start = child.as_span().start();
                    let mut v_offset = None;
                    let mut v_frac = "";
                    // Locate byte offset of `V` relative to `child_start` and capture post-`V` digits.
                    for part in child.into_inner() {
                        match part.as_rule() {
                            Rule::virtual_v => {
                                v_offset = Some(part.as_span().start().saturating_sub(child_start));
                            }
                            Rule::v_frac_part => v_frac = part.as_str(),
                            _ => {}
                        }
                    }
                    // Slice the integer part before `V` to derive any non-zero rounding increment.
                    let before_v = v_offset.and_then(|off| raw.get(..off)).unwrap_or("");
                    v_scale = v_frac.len();
                    // Clamp mandatory digits to >= 1 and total slots (`0-9` and `#`) to >= req_digits.
                    req_digits = raw.chars().filter(char::is_ascii_digit).count().max(1);
                    digit_slots = raw
                        .chars()
                        .filter(|&c| c.is_ascii_digit() || c == '#')
                        .count()
                        .max(req_digits);
                    pat_inc = pattern_increment(before_v, v_frac);
                }
                Rule::scaling_p_body => {
                    seen_body = true;
                    // `scaling_p_body` holds a single child: either `p_leading` or `p_trailing`.
                    if let Some(sub) = child.into_inner().next() {
                        match sub.as_rule() {
                            Rule::p_leading => {
                                // Grammar: `P+ 0+` (all digits after `P` are mandatory `0-9`, no `#`).
                                let mut p_run_len = 0usize;
                                let mut p_digits_str = "";
                                for p in sub.into_inner() {
                                    match p.as_rule() {
                                        Rule::p_run => p_run_len = p.as_str().len(),
                                        Rule::p_digits => p_digits_str = p.as_str(),
                                        _ => {}
                                    }
                                }
                                p_left = p_run_len;
                                req_digits = p_digits_str.len().max(1);
                                digit_slots = req_digits;
                                // Leading `P`s act as implied fractional zero places before `p_digits_str`
                                // (e.g. `PP05` => rounding increment `"0.0005"`).
                                let zeros = "0".repeat(p_left);
                                pat_inc = pattern_increment(
                                    "",
                                    &alloc::format!("{}{}", zeros, p_digits_str),
                                );
                            }
                            Rule::p_trailing => {
                                // Grammar: `#* 0+ P+` (optional `#` slots precede mandatory `0-9` and `P`s).
                                let mut p_hashes_len = 0usize;
                                let mut p_digits_str = "";
                                let mut p_run_len = 0usize;
                                for p in sub.into_inner() {
                                    match p.as_rule() {
                                        Rule::p_hashes => p_hashes_len = p.as_str().len(),
                                        Rule::p_digits => p_digits_str = p.as_str(),
                                        Rule::p_run => p_run_len = p.as_str().len(),
                                        _ => {}
                                    }
                                }
                                p_right = p_run_len;
                                req_digits = p_digits_str.len().max(1);
                                digit_slots = p_hashes_len
                                    .saturating_add(p_digits_str.len())
                                    .max(req_digits);
                                // Trailing `P`s act as implied integer zero places after `p_digits_str`
                                // (e.g. `05PP` => rounding increment `"0500."`).
                                let zeros = "0".repeat(p_right);
                                pat_inc = pattern_increment(
                                    &alloc::format!("{}{}", p_digits_str, zeros),
                                    "",
                                );
                            }
                            _ => {}
                        }
                    }
                }
                Rule::zoned_digits => {
                    seen_body = true;
                    let body = child.as_str();
                    // Integer-only zoned digits: count ASCII `0-9` for required digits and full length for slots.
                    req_digits = body.chars().filter(char::is_ascii_digit).count().max(1);
                    digit_slots = body.len().max(req_digits);
                    pat_inc = pattern_increment(body, "");
                }
                _ => {}
            }
        }

        Self {
            is_leading,
            is_trailing,
            req_digits,
            digit_slots,
            v_scale,
            p_left,
            p_right,
            pattern_increment: pat_inc,
        }
    }
}

/// Pre-compiled representation of an ICU `textNumberPattern` stored in IR `crate::ir::TextNumberExtras`.
///
/// Aggregates both positive and optional negative subpatterns along with
/// structural flags derived from the positive body so runtime number parsers and
/// formatters avoid re-scanning pattern strings.
///
/// # Construction
///
/// - Schema compilation uses `CompiledNumberPattern::compile_and_validate`, which
///   enforces `Rule::strict_pattern`, cross-property checks (`textStandardDecimalSeparator`,
///   `textStandardGroupingSeparator`), and `textNumberRep="zoned"` rules (§13.6.2).
/// - Unit tests may use `CompiledNumberPattern::parse_lenient`, which falls back to
///   `compile_fallback` when exercising non-strict shorthand patterns.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompiledNumberPattern {
    /// Original `textNumberPattern` string verbatim from the DFDL schema.
    pub raw: String,
    /// Positive subpattern (always present in valid patterns).
    ///
    /// Governs positive formatting and supplies the canonical `body_kind`,
    /// `grouping_sizes`, and scaling properties for the entire pattern.
    pub positive: CompiledNumberSubpattern,
    /// Optional non-empty negative subpattern following `;`.
    ///
    /// When `None`, negative values derive their affixes from `positive`
    /// (`clean_negate_plus` when `+` is present, otherwise a leading `-`).
    pub negative: Option<CompiledNumberSubpattern>,
    /// Integer grouping sizes `(primary, secondary)` when `,` appears in the integer body.
    ///
    /// Both values match (e.g. `(3, 3)`) for uniform grouping, or differ (e.g. `(4, 2)`
    /// for `#,##,###0`) when a secondary interval precedes the primary interval.
    pub grouping_sizes: Option<(usize, usize)>,
    /// Power-of-10 scaling implied by unquoted `%` (`2`, i.e. `10^2`) or `‰` (`3`, i.e. `10^3`), or `0` if absent.
    pub scale_pow10: i32,
    /// Structural kind of the positive subpattern body.
    pub body_kind: NumberBodyKind,
    /// True if any affix in either the positive or negative subpattern contains Unicode whitespace.
    pub any_affix_has_whitespace: bool,
    /// True if either subpattern defines a `*<pad_char>` specifier or contains affix whitespace.
    pub any_subpat_allows_ws: bool,
    /// True if an all-zero fractional part (e.g., `5.000`) is permitted when parsing integer types.
    ///
    /// Enabled for `VirtualDecimal`, `SignificantDigits`, and `Standard` patterns
    /// whose decimal point either is trailing (`#0.`) or has mandatory `0-9` fraction digits.
    pub allows_zero_fraction: bool,
    /// True if the positive subpattern body uses unquoted `V` or `P`.
    pub has_vp: bool,
    /// True if the positive subpattern body contains an unquoted `E` exponent marker.
    pub has_exp: bool,
    /// True if the exponent pattern specifies an explicit `+` sign (`E+0`).
    pub exp_requires_plus: bool,
    /// Pre-compiled zoned metadata if the pattern also conforms to `Rule::zoned_pattern` (DFDL §13.6.2).
    ///
    /// Populated eagerly for any pattern that matches `zoned_pattern`, even when
    /// `is_zoned` is `false`, so callers can inspect zoned properties uniformly.
    pub zoned: Option<CompiledZonedPattern>,
}

impl CompiledNumberPattern {
    /// Assembles a `CompiledNumberPattern` from compiled subpatterns and body metrics.
    ///
    /// Computes aggregate whitespace/padding flags across both subpatterns and
    /// eagerly compiles optional `CompiledZonedPattern` metadata when `pat` also
    /// satisfies `Rule::zoned_pattern`.
    ///
    /// # Arguments
    ///
    /// - `pat`: Original `textNumberPattern` string.
    /// - `positive`: Compiled positive subpattern.
    /// - `negative`: Compiled negative subpattern, if a non-empty negative part existed.
    /// - `scale_pow10`: Power-of-10 scaling factor (`0`, `2` for `%`, or `3` for `‰`).
    /// - `metrics`: Structural summary derived from the positive body.
    ///
    /// # Returns
    ///
    /// A fully populated `CompiledNumberPattern` ready for storage in IR.
    fn from_subpatterns(
        pat: &str,
        positive: CompiledNumberSubpattern,
        negative: Option<CompiledNumberSubpattern>,
        scale_pow10: i32,
        metrics: BodyMetrics,
    ) -> Self {
        // Check whether either subpattern's prefix or suffix introduces Unicode whitespace.
        let pos_ws = positive.prefix.has_whitespace || positive.suffix.has_whitespace;
        let neg_ws = negative
            .as_ref()
            .is_some_and(|n| n.prefix.has_whitespace || n.suffix.has_whitespace);
        let any_affix_has_whitespace = pos_ws || neg_ws;
        // Padding (which can use `' '` pad char) or affix whitespace requires runtime parsers
        // to preserve and inspect whitespace around numeric tokens rather than trimming blindly.
        let any_subpat_allows_ws = positive.pad.is_some()
            || pos_ws
            || negative.as_ref().is_some_and(|n| n.pad.is_some() || neg_ws);

        // Eagerly extract zoned metadata if `pat` is valid under `Rule::zoned_pattern`.
        Self {
            raw: String::from(pat),
            positive,
            negative,
            grouping_sizes: metrics.grouping_sizes,
            scale_pow10,
            body_kind: metrics.body_kind,
            any_affix_has_whitespace,
            any_subpat_allows_ws,
            allows_zero_fraction: metrics.allows_zero_fraction,
            has_vp: metrics.has_vp,
            has_exp: metrics.has_exp,
            exp_requires_plus: metrics.exp_requires_plus,
            zoned: CompiledZonedPattern::compile_optional(pat),
        }
    }

    /// Parses, validates, and compiles a `textNumberPattern` at schema compile time (DFDL §13.6.1 / §13.6.2).
    ///
    /// # Arguments
    ///
    /// - `pat`: Raw `dfdl:textNumberPattern` schema property value.
    /// - `is_zoned`: True when `dfdl:textNumberRep="zoned"` (enforces §13.6.2 restrictions).
    /// - `decimal_sep_explicit`: True if `dfdl:textStandardDecimalSeparator` is defined in scope.
    /// - `grouping_sep_explicit`: True if `dfdl:textStandardGroupingSeparator` is defined in scope.
    ///
    /// # Returns
    ///
    /// A compiled `CompiledNumberPattern` containing subpattern affixes, padding,
    /// body classification, grouping intervals, scaling, and optional zoned IR.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if `pat` violates ICU/DFDL pattern
    /// syntax, mixes grouping `,` with scientific `E`, omits required separator
    /// properties when `@` or `,` is present, or violates zoned pattern rules.
    ///
    /// # Examples
    ///
    /// ```text
    /// CompiledNumberPattern::compile_and_validate("#,##0.00;(#,##0.00)", false, true, true)
    ///   => Ok(CompiledNumberPattern { grouping_sizes: Some((3, 3)), has_decimal: true, .. })
    ///
    /// CompiledNumberPattern::compile_and_validate("+0000V00", true, true, true)
    ///   => Ok(CompiledNumberPattern { has_vp: true, zoned: Some(...), .. })
    /// ```
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
    /// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
    pub fn compile_and_validate(
        pat: &str,
        is_zoned: bool,
        decimal_sep_explicit: bool,
        grouping_sep_explicit: bool,
    ) -> DFDLResult<Self> {
        Self::compile_inner(
            pat,
            is_zoned,
            decimal_sep_explicit,
            grouping_sep_explicit,
            true,
        )
    }

    /// Parses a `textNumberPattern` leniently without rejecting non-strict unit test inputs.
    ///
    /// Runs `compile_inner` with `validate = false`, falling back to
    /// `compile_fallback` if `Rule::strict_pattern` fails (for instance on
    /// shorthand patterns with quoted characters inside the body such as `0';'0`).
    ///
    /// # Arguments
    ///
    /// - `pat`: Pattern string to compile in lenient mode.
    ///
    /// # Returns
    ///
    /// A compiled `CompiledNumberPattern` produced either by the strict parser
    /// or by the best-effort `compile_fallback` path.
    pub fn parse_lenient(pat: &str) -> Self {
        Self::compile_inner(pat, false, true, true, false)
            .unwrap_or_else(|_| Self::compile_fallback(pat))
    }

    /// Compiles a `textNumberPattern` without falling back to `compile_fallback` (`SF-14`).
    pub fn try_compile(pat: &str) -> DFDLResult<Self> {
        Self::compile_inner(pat, false, true, true, true)
    }

    /// Best-effort fallback compiler used only by `parse_lenient` when `strict_pattern` rejects `pat`.
    ///
    /// Tokenizes `pat` via `tokenize_diag` and classifies the positive body
    /// (`VirtualDecimal`, `ScalingP`, `SignificantDigits`, or `Standard`) using
    /// heuristic string inspection without emitting `SchemaDefinition` errors.
    ///
    /// # Arguments
    ///
    /// - `pat`: Non-strict pattern string.
    ///
    /// # Returns
    ///
    /// A best-effort `CompiledNumberPattern`.
    fn compile_fallback(pat: &str) -> Self {
        // Tokenize permissively into subpatterns so affixes and bodies can still be split.
        let diag_subs = tokenize_diag(pat);
        let pos_sub = diag_subs
            .first()
            .map(|(raw, toks)| compile_diag_subpattern(raw, toks))
            .unwrap_or_default();
        // Omit empty trailing negative subpattern (`pat;`).
        let neg_sub = diag_subs
            .get(1)
            .filter(|(raw, _)| !raw.is_empty())
            .map(|(raw, toks)| compile_diag_subpattern(raw, toks));
        // Extract `%` / `‰` scaling power from the positive subpattern tokens.
        let scale_pow10 = diag_subs
            .first()
            .map(|(raw, toks)| build_diag_affix(raw, toks).1)
            .unwrap_or(0);
        // Derive integer grouping intervals directly from the extracted body slice.
        let grouping_sizes = match compute_dual_grouping_sizes(&pos_sub.body) {
            (Some(p), Some(s)) => Some((p, s)),
            _ => None,
        };
        let has_vp = pos_sub.body.contains(['V', 'P']);
        // Classify body variant in precedence order: V -> P -> @ -> Standard.
        let body_kind = if let Some((_, after_v)) = pos_sub.body.split_once('V') {
            NumberBodyKind::VirtualDecimal {
                v_scale: after_v
                    .chars()
                    .take_while(|c| matches!(c, '0'..='9' | '#'))
                    .count(),
            }
        } else if pos_sub.body.contains('P') {
            // Count leading `P`s, trailing `P`s, and the digit run between them.
            let p_left = pos_sub.body.bytes().take_while(|&b| b == b'P').count();
            let p_right = pos_sub
                .body
                .bytes()
                .rev()
                .take_while(|&b| b == b'P')
                .count();
            let digit_slots = pos_sub
                .body
                .get(p_left..)
                .unwrap_or("")
                .chars()
                .take_while(|c| matches!(c, '0'..='9' | '#'))
                .count();
            NumberBodyKind::ScalingP {
                p_left,
                p_right,
                digit_slots,
            }
        } else if pos_sub.body.contains('@') {
            // Check optional `E` / `E+` suffix on significant-digit bodies.
            let exp = pos_sub.body.split_once('E').map(|(_, e)| e);
            NumberBodyKind::SignificantDigits {
                has_exp: exp.is_some(),
                exp_requires_plus: exp.is_some_and(|e| e.starts_with('+')),
            }
        } else {
            // Standard decimal or scientific pattern: split mantissa and exponent at `'E'`.
            let (mant, exp) = pos_sub
                .body
                .split_once('E')
                .map_or((pos_sub.body.as_str(), None), |(m, e)| (m, Some(e)));
            NumberBodyKind::Standard {
                has_decimal: mant.contains('.'),
                ends_with_dot: mant.ends_with('.'),
                has_exp: exp.is_some(),
                exp_requires_plus: exp.is_some_and(|e| e.starts_with('+')),
            }
        };
        // Virtual decimal, significant digits, trailing `.`, or `.` with `0-9` allow `.0` integer parsing.
        let allows_zero_fraction = matches!(
            body_kind,
            NumberBodyKind::VirtualDecimal { .. } | NumberBodyKind::SignificantDigits { .. }
        ) || pos_sub
            .body
            .split('E')
            .next()
            .unwrap_or("")
            .split_once('.')
            .is_some_and(|(_, f)| f.is_empty() || f.chars().any(|c| c.is_ascii_digit()));
        // Mirror exponent flags onto top-level `CompiledNumberPattern` fields.
        let (has_exp, exp_requires_plus) = match body_kind {
            NumberBodyKind::Standard {
                has_exp,
                exp_requires_plus,
                ..
            }
            | NumberBodyKind::SignificantDigits {
                has_exp,
                exp_requires_plus,
            } => (has_exp, exp_requires_plus),
            _ => (false, false),
        };
        Self::from_subpatterns(
            pat,
            pos_sub,
            neg_sub,
            scale_pow10,
            BodyMetrics {
                grouping_sizes,
                body_kind,
                allows_zero_fraction,
                has_vp,
                has_exp,
                exp_requires_plus,
            },
        )
    }

    /// Core compilation and validation routine shared by `compile_and_validate` and `parse_lenient`.
    ///
    /// Parses `pat` with `Rule::strict_pattern`, compiles the positive and optional
    /// negative subpatterns, runs cross-subpattern and cross-property semantic
    /// checks when `validate` is `true`, and packages positive-body metrics into
    /// a `CompiledNumberPattern`. Note that structural body metrics (`body_kind`,
    /// `grouping_sizes`, `allows_zero_fraction`, `has_vp`, `has_exp`,
    /// `exp_requires_plus`) are always taken from the positive subpattern per ICU
    /// `DecimalFormat` rules, while error checks (`any_exp`, `any_grouping`,
    /// `any_at`) inspect both positive and negative subpatterns.
    ///
    /// # Arguments
    ///
    /// - `pat`: Raw `textNumberPattern` string.
    /// - `is_zoned`: Whether `textNumberRep="zoned"` semantics apply.
    /// - `decimal_sep_explicit`: Whether `textStandardDecimalSeparator` is defined in schema scope.
    /// - `grouping_sep_explicit`: Whether `textStandardGroupingSeparator` is defined in schema scope.
    /// - `validate`: When `true`, enforces all semantic SDE checks and rejects invalid syntax via
    ///   `diagnose_invalid_pattern`; when `false`, falls back to `compile_fallback` on strict parse failure.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` when `validate` is `true` and any
    /// syntactic or cross-property constraint fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
    /// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
    fn compile_inner(
        pat: &str,
        is_zoned: bool,
        decimal_sep_explicit: bool,
        grouping_sep_explicit: bool,
        validate: bool,
    ) -> DFDLResult<Self> {
        // Bound Pest input length and call budget before parsing (`AUD-F09`).
        const MAX_PEST_INPUT_BYTES: usize = 65_536;
        if pat.len() > MAX_PEST_INPUT_BYTES {
            return Err(DFDLError::limit_static(
                dfdl_types::LimitKind::RegexSteps,
                "Implementation Limit: dfdl:textNumberPattern exceeds 65536 bytes",
            ));
        }
        dfdl_core::util::init_pest_call_limit();
        // Attempt strict PEG grammar parse; branch to SDE diagnostics or lenient fallback on failure.
        let Ok(mut pairs) = NumberPatternPestParser::parse(Rule::strict_pattern, pat) else {
            return if validate {
                Err(diagnose_invalid_pattern(pat, is_zoned))
            } else {
                Ok(Self::compile_fallback(pat))
            };
        };
        // Defensive guard: a successful `strict_pattern` parse always yields a root pair.
        let Some(root) = pairs.next() else {
            return Err(diagnose_invalid_pattern(pat, is_zoned));
        };

        // Extract positive (mandatory) and optional negative subpattern AST nodes.
        let mut pos_pair = None;
        let mut neg_pair = None;
        for child in root.into_inner() {
            match child.as_rule() {
                Rule::pos_subpattern => pos_pair = Some(child),
                Rule::neg_subpattern => neg_pair = Some(child),
                _ => {}
            }
        }
        // Defensive guard: `strict_pattern` guarantees `pos_subpattern` is present.
        let Some(pos_p) = pos_pair else {
            return Err(diagnose_invalid_pattern(pat, is_zoned));
        };

        // Compile positive subpattern and, if present, negative subpattern.
        // Only the positive subpattern's `scale_pow10` drives numeric scaling.
        let (positive, pos_info, scale_pow10) = compile_strict_subpattern(pos_p);
        let (negative, neg_info_opt) = match neg_pair {
            Some(np) => {
                let (ns, ni, _) = compile_strict_subpattern(np);
                (Some(ns), Some(ni))
            }
            None => (None, None),
        };

        // Aggregate feature flags across both positive and negative subpatterns for cross-checks.
        let any_exp = pos_info.has_exp || neg_info_opt.as_ref().is_some_and(|n| n.has_exp);
        let any_grouping =
            pos_info.has_grouping || neg_info_opt.as_ref().is_some_and(|n| n.has_grouping);
        let any_at = pos_info.has_at || neg_info_opt.as_ref().is_some_and(|n| n.has_at);

        if validate {
            // Grouping `,` cannot be combined with scientific notation `E` in either subpattern.
            if any_exp && any_grouping {
                return Err(DFDLError::sde(dfdl_types::SdeKind::InvalidNumberPattern,
                    &alloc::format!(
                        "Schema Definition Error: Invalid textNumberPattern: Cannot have grouping separator in scientific notation '{}'",
                        pat
                    ),
                ));
            }
            // Significant-digit `@` patterns require `textStandardDecimalSeparator` to be defined.
            if any_at && !decimal_sep_explicit {
                return Err(DFDLError::sde_static(
                    dfdl_types::SdeKind::InvalidNumberPattern,
                    "Schema Definition Error: Property textStandardDecimalSeparator is not defined",
                ));
            }
            // Enforce DFDL §13.6.2 zoned restrictions when `textNumberRep="zoned"`.
            // Note: valid patterns containing quoted affixes like `'V'00` are rejected by
            // `zoned_pattern` yet still allowed unless they use forbidden unquoted constructs.
            if is_zoned && NumberPatternPestParser::parse(Rule::zoned_pattern, pat).is_err() {
                let has_decimal = matches!(
                    pos_info.kind,
                    NumberBodyKind::Standard {
                        has_decimal: true,
                        ..
                    }
                );
                // Lowercase unquoted `'e'` is valid in standard affixes but disallowed in zoned patterns.
                let has_unquoted_e = tokenize_diag(pat).iter().any(|(_, toks)| {
                    toks.iter()
                        .any(|t| matches!(t, DiagToken::Unquoted { ch: 'e', .. }))
                });
                // Both leading and trailing `+` (e.g. `+00+`) is invalid in zoned patterns.
                let both_plus =
                    positive.prefix.has_unquoted_plus && positive.suffix.has_unquoted_plus;
                // `+` in a zoned affix is only valid as a standalone leading or trailing `+`.
                let inner_plus = (positive.prefix.has_unquoted_plus && positive.prefix.raw != "+")
                    || (positive.suffix.has_unquoted_plus && positive.suffix.raw != "+");
                // Reject any zoned-incompatible feature (`;`, `*`, `@`, `E`, `e`, `,`, `%`/`‰`, `.`, or bad `+`).
                if negative.is_some()
                    || positive.pad.is_some()
                    || any_at
                    || any_exp
                    || any_grouping
                    || scale_pow10 != 0
                    || has_decimal
                    || has_unquoted_e
                    || both_plus
                    || inner_plus
                {
                    return Err(DFDLError::sde_static(dfdl_types::SdeKind::InvalidNumberPattern,
                        "Schema Definition Error: textNumberPattern for zoned number rep cannot contain '*', '@', 'E', 'e', ';', '.', ',', '%', '‰', or invalid '+'",
                    ));
                }
            }
            // Presence of `,` in either subpattern requires `textStandardGroupingSeparator`.
            if any_grouping && !grouping_sep_explicit {
                return Err(DFDLError::sde_static(dfdl_types::SdeKind::InvalidNumberPattern,
                    "Schema Definition Error: Property textStandardGroupingSeparator is not defined",
                ));
            }
        }

        // Package compiled subpatterns alongside positive-body metrics.
        Ok(Self::from_subpatterns(
            pat,
            positive,
            negative,
            scale_pow10,
            BodyMetrics {
                grouping_sizes: pos_info.grouping_sizes,
                body_kind: pos_info.kind,
                allows_zero_fraction: pos_info.allows_zero_fraction,
                has_vp: pos_info.has_vp,
                has_exp: pos_info.has_exp,
                exp_requires_plus: pos_info.exp_requires_plus,
            },
        ))
    }

    /// Returns the number of virtual fraction digits following `'V'`, if `body_kind` is `VirtualDecimal`.
    ///
    /// # Returns
    ///
    /// `Some(v_scale)` for `NumberBodyKind::VirtualDecimal`, or `None` for all other body kinds.
    ///
    /// # Examples
    ///
    /// ```text
    /// "#,##0V00".v_scale()  == Some(2)
    /// "#,##0.00".v_scale()  == None
    /// ```
    #[inline]
    #[must_use]
    pub const fn v_scale(&self) -> Option<usize> {
        match self.body_kind {
            NumberBodyKind::VirtualDecimal { v_scale } => Some(v_scale),
            _ => None,
        }
    }

    /// Returns whether the pattern body explicitly permits a decimal point.
    ///
    /// # Returns
    ///
    /// - `has_decimal` for `NumberBodyKind::Standard`
    /// - `true` for `NumberBodyKind::SignificantDigits` (implicit decimal point allowed with `@`)
    /// - `false` for `NumberBodyKind::VirtualDecimal` and `NumberBodyKind::ScalingP`
    ///
    /// # Examples
    ///
    /// ```text
    /// "#,##0.00".has_decimal() == true
    /// "@##".has_decimal()      == true
    /// "0000V00".has_decimal()  == false
    /// ```
    #[inline]
    #[must_use]
    pub const fn has_decimal(&self) -> bool {
        match self.body_kind {
            NumberBodyKind::Standard { has_decimal, .. } => has_decimal,
            NumberBodyKind::SignificantDigits { .. } => true,
            NumberBodyKind::VirtualDecimal { .. } | NumberBodyKind::ScalingP { .. } => false,
        }
    }

    /// Returns whether the pattern mantissa ends with a trailing `.` (e.g. `#0.`).
    ///
    /// # Returns
    ///
    /// `true` only for `NumberBodyKind::Standard { ends_with_dot: true, .. }`.
    ///
    /// # Examples
    ///
    /// ```text
    /// "#0.".ends_with_dot()    == true
    /// "#0.0".ends_with_dot()   == false
    /// "#0.E0".ends_with_dot()  == true
    /// ```
    #[inline]
    #[must_use]
    pub const fn ends_with_dot(&self) -> bool {
        matches!(
            self.body_kind,
            NumberBodyKind::Standard {
                ends_with_dot: true,
                ..
            }
        )
    }
}

/// Unit tests covering strict grammar compilation, all 4 pad positions, body kinds,
/// zoned validation, escaped/unclosed quotes, lenient parsing, and exact SDE messages.
/// Extracts a pattern-implied decimal rounding increment from integer and fractional
/// ICU subpattern slices when any digit `'1'..='9'` is present (DFDL 1.0 §13.6).
pub fn pattern_increment(int_pat: &str, frac_pat: &str) -> Option<String> {
    let ip: String = int_pat.chars().filter(char::is_ascii_digit).collect();
    let fp: String = frac_pat.chars().filter(char::is_ascii_digit).collect();
    if !ip
        .bytes()
        .chain(fp.bytes())
        .any(|b| (b'1'..=b'9').contains(&b))
    {
        return None;
    }
    Some(alloc::format!(
        "{}.{}",
        if ip.is_empty() { "0" } else { &ip },
        fp
    ))
}
