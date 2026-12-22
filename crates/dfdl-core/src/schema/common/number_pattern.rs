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
//! self-contained `CompiledNumberPattern` stored in `crate::schema::ir::TextNumberExtras`.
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
use alloc::vec::Vec;

use pest::Parser;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};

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
    #[grammar = "schema/common/number_pattern.pest"]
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
                                digit_slots =
                                    p_hashes_len.saturating_add(p_digits_str.len()).max(req_digits);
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

/// Pre-compiled representation of an ICU `textNumberPattern` stored in IR `crate::schema::ir::TextNumberExtras`.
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

/// Constructs a `SchemaDefinition` error for an invalid `textNumberPattern`.
///
/// Formats the standard DFDL prefix `"Schema Definition Error: Invalid textNumberPattern '<pat>': <detail>"`
/// expected by schema validation tests and diagnostics.
///
/// # Arguments
///
/// - `pat`: The offending `textNumberPattern` string as written in the schema.
/// - `detail`: Specific human-readable reason the pattern failed validation.
///
/// # Returns
///
/// A `DFDLError` of kind `DFDLErrorKind::SchemaDefinition`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
#[inline]
fn sde_invalid(pat: &str, detail: &str) -> DFDLError {
    DFDLError::new(
        DFDLErrorKind::SchemaDefinition,
        &alloc::format!("Schema Definition Error: Invalid textNumberPattern '{}': {}", pat, detail),
    )
}

/// Computes `(primary, secondary)` grouping intervals from a pattern body slice.
///
/// Inspects only the integer portion of `body` (everything before `.` or `V`).
/// Primary grouping is the count of digit/significant slots (`#`, `0-9`, `@`)
/// after the rightmost `,`, and secondary grouping is the count of slots between
/// the second-to-last `,` and the last `,` (defaulting to `primary` when fewer
/// than two commas exist or the secondary group is empty).
///
/// # Arguments
///
/// - `body`: Numeric body slice of a subpattern (excluding affixes and pad specifiers).
///
/// # Returns
///
/// `(Some(primary), Some(secondary))` if at least one `,` is followed by one or
/// more digit slots in the integer portion; otherwise `(None, None)`.
///
/// # Examples
///
/// ```text
/// "#,##0.00"   -> (Some(3), Some(3))  // standard thousands grouping
/// "#,##,###0"  -> (Some(4), Some(2))  // dual grouping (4 primary, 2 secondary)
/// "#,##0,.00"  -> (None, None)        // trailing comma leaves 0 primary slots
/// "0.00"       -> (None, None)        // no grouping separator
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
/// - [Unicode LDML Numbers](https://unicode.org/reports/tr35/tr35-numbers.html)
pub(crate) fn compute_dual_grouping_sizes(body: &str) -> (Option<usize>, Option<usize>) {
    // Strip any fractional (`.`) or virtual decimal (`V`) portion before scanning commas.
    let int_body = body
        .find(['.', 'V'])
        .and_then(|dot| body.get(..dot))
        .unwrap_or(body);
    // No comma in the integer part means grouping is disabled.
    let Some(last_comma) = int_body.rfind(',') else {
        return (None, None);
    };
    let count_slots = |s: &str| {
        s.chars()
            .filter(|c| matches!(c, '#' | '0'..='9' | '@'))
            .count()
    };
    // Primary group size is the slot count to the right of the rightmost comma.
    let primary = count_slots(int_body.get(last_comma.saturating_add(1)..).unwrap_or(""));
    if primary == 0 {
        return (None, None);
    }
    // Secondary group size comes from the immediately preceding comma-delimited segment, if non-empty.
    let secondary = int_body
        .get(..last_comma)
        .unwrap_or("")
        .rfind(',')
        .map(|prev| count_slots(int_body.get(prev.saturating_add(1)..last_comma).unwrap_or("")))
        .filter(|&sec| sec > 0)
        .unwrap_or(primary);
    (Some(primary), Some(secondary))
}

/// Appends unescaped quoted literal content simultaneously to all three affix output buffers.
///
/// Inside ICU quoted literals (`'...'`), two consecutive apostrophes (`''`)
/// represent a single literal apostrophe `'`.
///
/// # Arguments
///
/// - `inner`: Slice inside the enclosing single quotes (with outer quotes already stripped).
/// - `a`: Primary `clean` buffer.
/// - `b`: `clean_negate_plus` buffer.
/// - `c`: `clean_strip_plus` buffer.
fn push_unescaped_quoted(inner: &str, a: &mut String, b: &mut String, c: &mut String) {
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        // Collapse doubled `''` escape sequences into a single literal `'`.
        if ch == '\'' && chars.peek() == Some(&'\'') {
            let _ = chars.next();
        }
        a.push(ch);
        b.push(ch);
        c.push(ch);
    }
}

/// Compiles a strict Pest `Rule::prefix` or `Rule::suffix` node into a `CompiledAffix`.
///
/// Unquotes literals, tracks unquoted `+` sign markers for negative/lax variants,
/// detects `%` (`10^2`) and `‰` (`10^3`) scaling indicators, and computes lax
/// optionality flags.
///
/// # Arguments
///
/// - `pair`: Pest `Pair<'_, Rule>` matching `Rule::prefix` or `Rule::suffix`.
///
/// # Returns
///
/// A tuple `(affix, scale_pow10)` where `scale_pow10` is `2` for `%`, `3` for `‰`,
/// or `0` if neither unquoted scaling symbol appears in this affix.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
/// - [Unicode LDML Numbers](https://unicode.org/reports/tr35/tr35-numbers.html)
fn compile_affix_pair(pair: pest::iterators::Pair<'_, Rule>) -> (CompiledAffix, i32) {
    let raw = String::from(pair.as_str());
    let mut clean = String::with_capacity(raw.len());
    let mut clean_negate_plus = String::with_capacity(raw.len());
    let mut clean_strip_plus = String::with_capacity(raw.len());
    let mut has_unquoted_plus = false;
    let mut lax_optional_no_plus = true;
    let mut lax_optional_allow_plus = true;
    let mut scale_pow10 = 0i32;

    for item in pair.into_inner() {
        match item.as_rule() {
            Rule::escaped_quote => {
                // Standalone `''` outside `'...'` yields a mandatory literal `'`.
                // Neither lax flag may treat an explicit escaped apostrophe as optional.
                clean.push('\'');
                clean_negate_plus.push('\'');
                clean_strip_plus.push('\'');
                lax_optional_no_plus = false;
                lax_optional_allow_plus = false;
            }
            Rule::quoted_literal => {
                // Unwrap outer `'...'` quotes; quoted text remains optional under lax policy.
                // `s` is guaranteed to start and end with `'` by `Rule::quoted_literal`.
                let s = item.as_str();
                let inner = s.get(1..s.len().saturating_sub(1)).unwrap_or("");
                push_unescaped_quoted(inner, &mut clean, &mut clean_negate_plus, &mut clean_strip_plus);
            }
            Rule::plus_sign => {
                // Unquoted `+` maps to `+` in `clean`, `-` in `clean_negate_plus`, and empty in `clean_strip_plus`.
                // Because `clean_strip_plus` omits `+`, `lax_optional_allow_plus` remains unchanged.
                has_unquoted_plus = true;
                clean.push('+');
                clean_negate_plus.push('-');
                lax_optional_no_plus = false;
            }
            Rule::percent_sign | Rule::permille_sign | Rule::minus_sign | Rule::affix_literal => {
                // Record the first unquoted `%` (`10^2`) or `‰` (`10^3`) scaling symbol.
                // Subsequent scaling symbols in the same affix do not multiply `scale_pow10`.
                if item.as_rule() == Rule::percent_sign && scale_pow10 == 0 {
                    scale_pow10 = 2;
                } else if item.as_rule() == Rule::permille_sign && scale_pow10 == 0 {
                    scale_pow10 = 3;
                }
                let s = item.as_str();
                clean.push_str(s);
                clean_negate_plus.push_str(s);
                clean_strip_plus.push_str(s);
                // Non-whitespace unquoted literal text is required even under lax matching.
                lax_optional_no_plus = false;
                lax_optional_allow_plus = false;
            }
            Rule::affix_ws => {
                // Whitespace is preserved verbatim but leaves lax-optional flags enabled.
                let s = item.as_str();
                clean.push_str(s);
                clean_negate_plus.push_str(s);
                clean_strip_plus.push_str(s);
            }
            _ => {}
        }
    }

    let has_whitespace = clean.chars().any(char::is_whitespace);
    (
        CompiledAffix {
            raw,
            clean,
            clean_negate_plus,
            clean_strip_plus,
            has_unquoted_plus,
            has_whitespace,
            lax_optional_no_plus,
            lax_optional_allow_plus,
            has_disallowed_affix_special: false,
        },
        scale_pow10,
    )
}

/// Extracts `(primary, secondary)` grouping intervals and comma presence from a Pest integer AST node.
///
/// Accepts either `Rule::grouped_int_with_dot` or `Rule::grouped_int_no_dot`.
/// Note that a trailing comma immediately before `.` or `V` (e.g. `#,##0,.00`)
/// is permitted by the strict grammar and sets `has_comma = true` (so schema
/// validation still requires `textStandardGroupingSeparator`), while returning
/// `None` for active grouping sizes because no digit slots follow the last comma.
///
/// # Arguments
///
/// - `pair`: Pest `Pair<'_, Rule>` matching `grouped_int_with_dot` or `grouped_int_no_dot`.
///
/// # Returns
///
/// `(grouping_sizes, has_comma)` where `grouping_sizes` is `Some((primary, secondary))`
/// when valid non-empty intervals exist, and `has_comma` indicates whether any `,`
/// separator appeared in the integer body.
fn extract_grouping_from_int_node(pair: pest::iterators::Pair<'_, Rule>) -> (Option<(usize, usize)>, bool) {
    let is_with_dot = pair.as_rule() == Rule::grouped_int_with_dot;
    // Trailing `,` directly under `grouped_int_with_dot` invalidates interval grouping
    // because no digit slots follow the final separator before `.` or `V`.
    let has_trailing_comma =
        is_with_dot && pair.clone().into_inner().any(|p| p.as_rule() == Rule::group_sep);
    // Unwrap `grouped_int_no_dot` when invoked on `grouped_int_with_dot`.
    let no_dot = if is_with_dot {
        pair.into_inner().find(|p| p.as_rule() == Rule::grouped_int_no_dot)
    } else {
        Some(pair)
    };
    let Some(no_dot) = no_dot else {
        return (None, has_trailing_comma);
    };

    let mut seg_lens: Vec<usize> = Vec::new();
    let mut cur_sep_run = 0usize;
    let mut has_comma = has_trailing_comma;

    // Collect digit-slot counts per comma-delimited segment.
    for child in no_dot.into_inner() {
        match child.as_rule() {
            Rule::group_sep => {
                has_comma = true;
                cur_sep_run = cur_sep_run.saturating_add(1);
                // Consecutive commas (e.g. `#,,000`) insert a zero-length segment between them.
                if cur_sep_run > 1 {
                    seg_lens.push(0);
                }
            }
            Rule::hash_only_seg | Rule::mixed_or_digit_seg | Rule::digit_only_seg => {
                // Reset consecutive-separator tracker and record this segment's character width.
                cur_sep_run = 0;
                seg_lens.push(child.as_str().chars().count());
            }
            _ => {}
        }
    }

    // Require at least one comma, no trailing comma, and at least two segments (`left,right`).
    if !has_comma || has_trailing_comma || seg_lens.len() < 2 {
        return (None, has_comma);
    }
    // Empty primary group (e.g. trailing comma) disables runtime grouping insertion.
    let primary = seg_lens.last().copied().unwrap_or(0);
    if primary == 0 {
        return (None, has_comma);
    }
    // Use the penultimate segment for secondary grouping if present and non-empty;
    // consecutive commas (`prev == 0`) fall back to `primary`.
    let secondary = if seg_lens.len() >= 3 {
        let prev = seg_lens.get(seg_lens.len().saturating_sub(2)).copied().unwrap_or(0);
        if prev == 0 { primary } else { prev }
    } else {
        primary
    };
    (Some((primary, secondary)), true)
}

/// Intermediate structural metadata extracted while compiling a strict subpattern body.
#[derive(Default)]
struct BodyCompileInfo {
    /// Classified numeric body variant (`Standard`, `SignificantDigits`, `VirtualDecimal`, or `ScalingP`).
    kind: NumberBodyKind,
    /// Extracted `(primary, secondary)` integer grouping sizes, if valid.
    grouping_sizes: Option<(usize, usize)>,
    /// True if any `,` grouping separator appeared in the integer body (even if trailing).
    has_grouping: bool,
    /// True if the body uses `@` significant-digit notation.
    has_at: bool,
    /// True if the body uses `V` (virtual decimal) or `P` (implied scaling).
    has_vp: bool,
    /// True if the body contains an `E` exponent clause.
    has_exp: bool,
    /// True if the exponent clause requires an explicit `+` sign (`E+`).
    exp_requires_plus: bool,
    /// True if an all-zero fractional part is allowed for integer types.
    allows_zero_fraction: bool,
}

/// Compiles a strict Pest numeric body node into its raw string, target width, and `BodyCompileInfo`.
///
/// Handles all four `positive_body` alternatives (`sig_digits_body`,
/// `virtual_decimal_body`, `scaling_p_body`, `standard_body`). Computes
/// `target_len` by counting all scalar characters in the body excluding
/// zero-width `V` and `P` markers.
///
/// # Arguments
///
/// - `pair`: Pest `Pair<'_, Rule>` matching one of the four strict body rules.
///
/// # Returns
///
/// `(raw_body, body_target_len, info)` summarizing the body text, display width
/// for padding, and structural classification flags.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
fn compile_body_pair(pair: pest::iterators::Pair<'_, Rule>) -> (String, usize, BodyCompileInfo) {
    let raw = String::from(pair.as_str());
    // `V` and `P` do not occupy characters in the formatted text representation.
    let target_len = raw.chars().filter(|&c| c != 'V' && c != 'P').count();
    let mut info = BodyCompileInfo::default();

    let parse_exponent = |exp_pair: pest::iterators::Pair<'_, Rule>| -> bool {
        exp_pair
            .into_inner()
            .any(|c| c.as_rule() == Rule::exp_plus)
    };

    match pair.as_rule() {
        Rule::sig_digits_body => {
            // `@` significant-digit mode: requires explicit decimal separator in schema.
            info.has_at = true;
            // Significant-digit patterns may emit fractional `.0` digits for integer values.
            info.allows_zero_fraction = true;
            for child in pair.into_inner() {
                if child.as_rule() == Rule::exponent {
                    info.has_exp = true;
                    info.exp_requires_plus = parse_exponent(child);
                }
            }
            info.kind = NumberBodyKind::SignificantDigits {
                has_exp: info.has_exp,
                exp_requires_plus: info.exp_requires_plus,
            };
        }
        Rule::virtual_decimal_body => {
            // `V` virtual decimal mode: optional grouped integer part before `V` and mandatory digits after.
            info.has_vp = true;
            // Virtual decimal patterns represent fractional places without `.`, so `.0` is valid for ints.
            info.allows_zero_fraction = true;
            let mut v_scale = 0usize;
            for child in pair.into_inner() {
                match child.as_rule() {
                    Rule::grouped_int_with_dot => {
                        let (grp, has_comma) = extract_grouping_from_int_node(child);
                        info.grouping_sizes = grp;
                        info.has_grouping = has_comma;
                    }
                    Rule::v_frac_part => v_scale = child.as_str().chars().count(),
                    _ => {}
                }
            }
            info.kind = NumberBodyKind::VirtualDecimal { v_scale };
        }
        Rule::scaling_p_body => {
            // `P` implied scaling mode: strictly leading `P+0+` or strictly trailing `#*0+P+`.
            info.has_vp = true;
            let mut p_left = 0usize;
            let mut p_right = 0usize;
            let mut digit_slots = 0usize;
            for branch in pair.into_inner() {
                match branch.as_rule() {
                    Rule::p_leading => {
                        // Leading `P`s count toward `p_left`; trailing `0-9` digits count toward `digit_slots`.
                        for c in branch.into_inner() {
                            match c.as_rule() {
                                Rule::p_run => p_left = c.as_str().chars().count(),
                                Rule::p_digits => digit_slots = digit_slots.saturating_add(c.as_str().chars().count()),
                                _ => {}
                            }
                        }
                    }
                    Rule::p_trailing => {
                        // Trailing `P`s count toward `p_right`; `#` and `0-9` sum into `digit_slots`.
                        for c in branch.into_inner() {
                            match c.as_rule() {
                                Rule::p_run => p_right = c.as_str().chars().count(),
                                Rule::p_hashes | Rule::p_digits => {
                                    digit_slots = digit_slots.saturating_add(c.as_str().chars().count());
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
            }
            info.kind = NumberBodyKind::ScalingP {
                p_left,
                p_right,
                digit_slots,
            };
        }
        Rule::standard_body => {
            let mut has_decimal = false;
            let mut ends_with_dot = false;
            let mut has_frac_mandatory = false;
            let mut has_frac_part = false;
            // `standard_body` wraps either `sci_body` or `decimal_body`.
            if let Some(inner) = pair.into_inner().next() {
                for child in inner.into_inner() {
                    match child.as_rule() {
                        Rule::grouped_int_with_dot | Rule::grouped_int_no_dot => {
                            let (grp, has_comma) = extract_grouping_from_int_node(child);
                            info.grouping_sizes = grp;
                            info.has_grouping = has_comma;
                        }
                        Rule::decimal_dot => {
                            has_decimal = true;
                            // Tentatively mark trailing `.`; cleared if `frac_part` follows.
                            ends_with_dot = true;
                        }
                        Rule::frac_part => {
                            ends_with_dot = false;
                            has_frac_part = true;
                            // Mandatory `0-9` in fraction allows all-zero `.00` for integer values.
                            has_frac_mandatory = child
                                .into_inner()
                                .any(|f| f.as_rule() == Rule::frac_mandatory);
                        }
                        Rule::exponent => {
                            info.has_exp = true;
                            info.exp_requires_plus = parse_exponent(child);
                        }
                        _ => {}
                    }
                }
            }
            // Zero fractions are permitted if `.` has no fraction digits (e.g. `0.`) or at least one mandatory `0` (e.g. `0.0#`).
            info.allows_zero_fraction = has_decimal && (!has_frac_part || has_frac_mandatory);
            info.kind = NumberBodyKind::Standard {
                has_decimal,
                ends_with_dot,
                has_exp: info.has_exp,
                exp_requires_plus: info.exp_requires_plus,
            };
        }
        _ => {}
    }

    (raw, target_len, info)
}

/// Compiles a single strict `Rule::pos_subpattern` or `Rule::neg_subpattern` AST node.
///
/// Extracts any `*<pad_char>` placement, compiles `prefix` and `suffix` affixes,
/// compiles the numeric body (if present; negative subpatterns may be prefix-only
/// in ICU, such as `#;'text'`), and resolves the subpattern's `%`/`‰` scaling power.
///
/// # Arguments
///
/// - `pair`: Pest `Pair<'_, Rule>` matching `pos_subpattern` or `neg_subpattern`.
///
/// # Returns
///
/// `(subpattern, body_info, scale_pow10)` where `scale_pow10` is taken from the
/// prefix if non-zero, otherwise from the suffix.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
fn compile_strict_subpattern(
    pair: pest::iterators::Pair<'_, Rule>,
) -> (CompiledNumberSubpattern, BodyCompileInfo, i32) {
    let raw = String::from(pair.as_str());
    let mut prefix = CompiledAffix::default();
    let mut suffix = CompiledAffix::default();
    let mut pad: Option<(char, PatternPadPos)> = None;
    let mut body = String::new();
    let mut body_target_len = 0usize;
    let mut info = BodyCompileInfo::default();
    let mut scale_pow10 = 0i32;

    // Grammar ordering in `pos_subpattern` / `neg_subpattern` ensures at most one pad rule matches.
    for child in pair.into_inner() {
        match child.as_rule() {
            // Pad rules always match `*` followed by 1 char, so `.chars().nth(1)` extracts the pad char.
            Rule::pad_before_prefix => {
                if let Some(ch) = child.as_str().chars().nth(1) {
                    pad = Some((ch, PatternPadPos::BeforePrefix));
                }
            }
            Rule::pad_after_prefix => {
                if let Some(ch) = child.as_str().chars().nth(1) {
                    pad = Some((ch, PatternPadPos::AfterPrefix));
                }
            }
            Rule::pad_before_suffix => {
                if let Some(ch) = child.as_str().chars().nth(1) {
                    pad = Some((ch, PatternPadPos::BeforeSuffix));
                }
            }
            Rule::pad_after_suffix => {
                if let Some(ch) = child.as_str().chars().nth(1) {
                    pad = Some((ch, PatternPadPos::AfterSuffix));
                }
            }
            Rule::prefix => {
                let (aff, sc) = compile_affix_pair(child);
                prefix = aff;
                // Preserve first non-zero scaling factor encountered across affixes.
                if scale_pow10 == 0 {
                    scale_pow10 = sc;
                }
            }
            Rule::suffix => {
                let (aff, sc) = compile_affix_pair(child);
                suffix = aff;
                // Only take suffix scaling when prefix did not specify `%` or `‰`.
                if scale_pow10 == 0 {
                    scale_pow10 = sc;
                }
            }
            Rule::sig_digits_body
            | Rule::virtual_decimal_body
            | Rule::scaling_p_body
            | Rule::standard_body => {
                // Delegate numeric body classification and target display width computation.
                let (b, tlen, binfo) = compile_body_pair(child);
                body = b;
                body_target_len = tlen;
                info = binfo;
            }
            _ => {}
        }
    }

    (
        CompiledNumberSubpattern {
            raw,
            prefix,
            suffix,
            body,
            body_target_len,
            pad,
        },
        info,
        scale_pow10,
    )
}

/// Lexical token emitted by the permissive `Rule::diag_pattern` grammar.
///
/// Used exclusively by `diagnose_invalid_pattern` (when `Rule::strict_pattern`
/// rejects a pattern) and `CompiledNumberPattern::compile_fallback` (for lenient
/// unit test inputs). Byte spans `(start, end)` are relative to the enclosing
/// subpattern slice.
///
/// # Variants
///
/// - `EscapedQuote`: standalone `''` outside a quoted literal (`start..end`).
/// - `Quoted`: balanced `'...'` literal with `inner` slice (`start..end`).
/// - `UnclosedQuote`: unterminated `'` run reaching subpattern end (`start..end`).
/// - `Pad`: `*<ch>` escape sequence (`start..end`, pad char `ch`).
/// - `DanglingStar`: trailing `*` with no following char (`start..start+1`).
/// - `Special`: disallowed unquoted `\u{00A4}` or `_` (`start..end`, char `ch`).
/// - `Unquoted`: any other unquoted scalar char (`start..end`, char `ch`).
#[derive(Clone, Copy)]
enum DiagToken<'a> {
    /// Standalone doubled apostrophe `''` representing a literal `'`.
    EscapedQuote { start: usize, end: usize },
    /// Closed single-quoted literal `'...'` with inner slice exposed for unescaping.
    Quoted { start: usize, end: usize, inner: &'a str },
    /// Unterminated single quote `'...` extending to subpattern or pattern end.
    UnclosedQuote { start: usize, end: usize },
    /// Complete two-character pad specifier `*<ch>`.
    Pad { start: usize, end: usize, ch: char },
    /// Trailing `*` without a following pad character (`0*`).
    DanglingStar { start: usize },
    /// Unquoted special character forbidden in patterns (`\u{00A4}` currency sign or `_`).
    Special { start: usize, end: usize, ch: char },
    /// Any other single unquoted character (digits, `#`, `@`, `V`, `P`, `E`, `.`, `,`, `+`, `-`, etc.).
    Unquoted { start: usize, end: usize, ch: char },
}

/// Returns the subpattern-relative half-open byte span `(start, end)` of a `DiagToken`.
///
/// # Arguments
///
/// - `tok`: Diagnostic token whose span is requested.
///
/// # Returns
///
/// Half-open byte range `(start, end)` relative to the start of its subpattern.
/// `DanglingStar` spans exactly 1 byte (`*`).
fn diag_token_span(tok: &DiagToken<'_>) -> (usize, usize) {
    match *tok {
        DiagToken::EscapedQuote { start, end }
        | DiagToken::Quoted { start, end, .. }
        | DiagToken::UnclosedQuote { start, end }
        | DiagToken::Pad { start, end, .. }
        | DiagToken::Special { start, end, .. }
        | DiagToken::Unquoted { start, end, .. } => (start, end),
        // `*` is a single ASCII byte, so end = start + 1.
        DiagToken::DanglingStar { start } => (start, start.saturating_add(1)),
    }
}

/// Tokenizes `pat` into `;`-delimited subpatterns using the permissive `Rule::diag_pattern` grammar.
///
/// Unlike `Rule::strict_pattern`, `Rule::diag_pattern` accepts arbitrary input
/// sequences without failing on syntax errors (unclosed quotes, dangling `*`,
/// misplaced special characters, >2 `;` separators, etc.), converting them into
/// structured `DiagToken` values for error diagnosis or lenient compilation.
///
/// # Arguments
///
/// - `pat`: Raw `textNumberPattern` input string.
///
/// # Returns
///
/// A vector of `(subpattern_raw, tokens)` pairs, one per unquoted `;`-separated
/// subpattern. Token byte offsets are normalized relative to `subpattern_raw`.
fn tokenize_diag(pat: &str) -> Vec<(&str, Vec<DiagToken<'_>>)> {
    let mut out = Vec::new();
    // Parse permissively; `diag_pattern` matches `SOI ~ ... ~ EOI` so failure is only defensive.
    let Ok(mut pairs) = NumberPatternPestParser::parse(Rule::diag_pattern, pat) else {
        return out;
    };
    let Some(root) = pairs.next() else {
        return out;
    };
    for sub in root.into_inner() {
        // Skip `subpattern_sep` (`;`) tokens and retain only `diag_subpattern` nodes.
        if sub.as_rule() != Rule::diag_subpattern {
            continue;
        }
        // Normalize token spans relative to the start of this subpattern.
        let base = sub.as_span().start();
        let raw = sub.as_str();
        let mut toks = Vec::new();
        for item in sub.into_inner() {
            let sp = item.as_span();
            let start = sp.start().saturating_sub(base);
            let end = sp.end().saturating_sub(base);
            match item.as_rule() {
                Rule::escaped_quote => toks.push(DiagToken::EscapedQuote { start, end }),
                Rule::quoted_literal => {
                    // Strip outer quotes while keeping inner doubled apostrophes intact for later unescaping.
                    let s = item.as_str();
                    toks.push(DiagToken::Quoted {
                        start,
                        end,
                        inner: s.get(1..s.len().saturating_sub(1)).unwrap_or(""),
                    });
                }
                Rule::unclosed_quote => toks.push(DiagToken::UnclosedQuote { start, end }),
                Rule::pad_escape => {
                    // Extract the character immediately after `*`.
                    if let Some(ch) = item.as_str().chars().nth(1) {
                        toks.push(DiagToken::Pad { start, end, ch });
                    }
                }
                Rule::dangling_star => toks.push(DiagToken::DanglingStar { start }),
                Rule::disallowed_special => {
                    // Captures `\u{00A4}` (currency sign) or `_` for targeted SDE reporting.
                    if let Some(ch) = item.as_str().chars().next() {
                        toks.push(DiagToken::Special { start, end, ch });
                    }
                }
                Rule::diag_unquoted_char => {
                    // Captures any remaining single character (digits, markers, signs, literals).
                    if let Some(ch) = item.as_str().chars().next() {
                        toks.push(DiagToken::Unquoted { start, end, ch });
                    }
                }
                _ => {}
            }
        }
        out.push((raw, toks));
    }
    out
}

/// Locates the inclusive byte bounds `(start, end_incl)` of the numeric body within diagnostic tokens.
///
/// Scans for the first and last unquoted body marker (`#`, `0-9`, `@`, `P`, `V`),
/// and extends the bounds by 1 byte to include an immediately adjacent leading
/// `.` (e.g. `.00`) or trailing `.` (e.g. `00.`).
///
/// # Arguments
///
/// - `toks`: Token slice for a single diagnostic subpattern.
///
/// # Returns
///
/// `Some((start_byte, end_byte_inclusive))` relative to the subpattern when at
/// least one digit or scaling marker exists, or `None` for bodyless subpatterns
/// such as `";'text'"`.
fn find_diag_body_bounds(toks: &[DiagToken<'_>]) -> Option<(usize, usize)> {
    let (mut first, mut last, mut prev_dot, mut trail_dot) = (None, None, None, None);
    for t in toks {
        if let DiagToken::Unquoted { start, ch, .. } = *t {
            if matches!(ch, '#' | '0'..='9' | '@' | 'P' | 'V') {
                if first.is_none() {
                    first = Some(start);
                }
                last = Some(start);
                // Any subsequent digit/marker supersedes a previously seen trailing `.`.
                trail_dot = None;
            } else if ch == '.' {
                // Track a `.` immediately preceding the first digit, or immediately following the last digit.
                if first.is_none() {
                    prev_dot = Some(start);
                } else if last.is_some_and(|e| e.saturating_add(1) == start) {
                    trail_dot = Some(start);
                }
            }
        }
    }
    let (mut s, mut e) = (first?, last?);
    // Attach an immediately adjacent leading `.` (e.g. `.00`) to the body span.
    if prev_dot.is_some_and(|d| d.saturating_add(1) == s) {
        s = s.saturating_sub(1);
    }
    // Attach an immediately adjacent trailing `.` (e.g. `00.`) to the body span.
    if trail_dot.is_some_and(|d| d == e.saturating_add(1)) {
        e = e.saturating_add(1);
    }
    Some((s, e))
}

/// Builds a `CompiledAffix` from diagnostic tokens (used in fallback compilation and SDE inspection).
///
/// Unlike `compile_affix_pair`, this tolerates malformed tokens (`UnclosedQuote`,
/// `DanglingStar`, embedded `Pad`, and disallowed special characters `E`, `.`, `,`)
/// and records `has_disallowed_affix_special = true` when unquoted `E`, `.`, or `,`
/// appear in an affix.
///
/// # Arguments
///
/// - `raw`: Raw affix substring slice from the pattern.
/// - `toks`: Diagnostic tokens falling within the affix span.
///
/// # Returns
///
/// `(compiled_affix, scale_pow10)` where `scale_pow10` is `2` (`%`), `3` (`‰`), or `0`.
fn build_diag_affix(raw: &str, toks: &[DiagToken<'_>]) -> (CompiledAffix, i32) {
    let mut clean = String::with_capacity(raw.len());
    let mut clean_negate_plus = String::with_capacity(raw.len());
    let mut clean_strip_plus = String::with_capacity(raw.len());
    let mut has_unquoted_plus = false;
    let mut lax_optional_no_plus = true;
    let mut lax_optional_allow_plus = true;
    let mut has_disallowed_affix_special = false;
    let mut scale_pow10 = 0i32;

    for tok in toks {
        match *tok {
            DiagToken::EscapedQuote { .. } => {
                // Standalone `''` yields a mandatory literal `'` in all affix buffers.
                push_unescaped_quoted("'", &mut clean, &mut clean_negate_plus, &mut clean_strip_plus);
                lax_optional_no_plus = false;
                lax_optional_allow_plus = false;
            }
            DiagToken::Quoted { inner, .. } => {
                // Balanced `'...'` quotes are optional under `textNumberCheckPolicy="lax"`.
                push_unescaped_quoted(inner, &mut clean, &mut clean_negate_plus, &mut clean_strip_plus);
            }
            DiagToken::UnclosedQuote { start, end } => {
                // Skip the opening `'` and preserve remaining unclosed text in fallback mode.
                // Leaving `lax_optional_*` untouched mirrors `Quoted` for incomplete test patterns.
                let sl = raw.get(start.saturating_add(1)..end).unwrap_or("");
                push_unescaped_quoted(sl, &mut clean, &mut clean_negate_plus, &mut clean_strip_plus);
            }
            DiagToken::Pad { ch, .. } => {
                // Any residual `*<ch>` inside a fallback affix is retained literally as `*` + `ch`
                // (e.g. a second or misplaced pad specifier that could not be hoisted to `pad`).
                for buf in [&mut clean, &mut clean_negate_plus, &mut clean_strip_plus] {
                    buf.push('*');
                    buf.push(ch);
                }
                lax_optional_no_plus = false;
                lax_optional_allow_plus = false;
            }
            DiagToken::DanglingStar { .. } => {
                // Preserve a trailing `*` as a mandatory literal character in fallback affixes.
                push_unescaped_quoted("*", &mut clean, &mut clean_negate_plus, &mut clean_strip_plus);
                lax_optional_no_plus = false;
                lax_optional_allow_plus = false;
            }
            DiagToken::Special { ch, .. } | DiagToken::Unquoted { ch, .. } => {
                // Unquoted `E`, `.`, and `,` are illegal inside affixes under strict ICU rules.
                if matches!(ch, 'E' | '.' | ',') {
                    has_disallowed_affix_special = true;
                }
                // Record only the first `%` (`10^2`) or `‰` (`10^3`) scaling marker encountered.
                if ch == '%' && scale_pow10 == 0 {
                    scale_pow10 = 2;
                } else if ch == '‰' && scale_pow10 == 0 {
                    scale_pow10 = 3;
                }
                if ch == '+' {
                    // Unquoted `+` becomes `-` in `clean_negate_plus` and is omitted in `clean_strip_plus`.
                    has_unquoted_plus = true;
                    clean.push('+');
                    clean_negate_plus.push('-');
                    lax_optional_no_plus = false;
                } else {
                    // All other characters are copied identically across all three affix buffers.
                    for buf in [&mut clean, &mut clean_negate_plus, &mut clean_strip_plus] {
                        buf.push(ch);
                    }
                    // Non-whitespace characters disqualify the affix from being lax-optional.
                    if !ch.is_whitespace() {
                        lax_optional_no_plus = false;
                        lax_optional_allow_plus = false;
                    }
                }
            }
        }
    }

    let has_whitespace = clean.chars().any(char::is_whitespace);
    (
        CompiledAffix {
            raw: String::from(raw),
            clean,
            clean_negate_plus,
            clean_strip_plus,
            has_unquoted_plus,
            has_whitespace,
            lax_optional_no_plus,
            lax_optional_allow_plus,
            has_disallowed_affix_special,
        },
        scale_pow10,
    )
}

/// Compiles a diagnostic token slice into a `CompiledNumberSubpattern`.
///
/// Partitions tokens around `find_diag_body_bounds` into prefix, body, and suffix,
/// computes `body_target_len` (excluding `V` and `P` and collapsing `''` inside
/// quoted tokens), and extracts a single `*<ch>` pad specifier if placed at an
/// outer or inner boundary of the prefix or suffix.
///
/// # Arguments
///
/// - `raw`: Raw subpattern slice.
/// - `toks`: Diagnostic tokens belonging to `raw`.
///
/// # Returns
///
/// A best-effort `CompiledNumberSubpattern` for error diagnosis or `parse_lenient`.
fn compile_diag_subpattern(raw: &str, toks: &[DiagToken<'_>]) -> CompiledNumberSubpattern {
    // If no digit/scaling markers exist, treat the entire subpattern as a prefix affix.
    let Some((b_start, b_end_incl)) = find_diag_body_bounds(toks) else {
        let (prefix, _) = build_diag_affix(raw, toks);
        return CompiledNumberSubpattern {
            raw: String::from(raw),
            prefix,
            ..CompiledNumberSubpattern::default()
        };
    };
    // Note: `b_end_incl` is the start byte of the final single-byte body marker (`#`, `0-9`,
    // `@`, `P`, `V`, or trailing `.`), so adding 1 yields the exclusive byte end `b_end`.
    let b_end = b_end_incl.saturating_add(1);
    let mut pre = Vec::new();
    let mut suf = Vec::new();
    let mut body_target_len = 0usize;
    // Partition tokens into prefix (before body), suffix (after body), and body width contributions.
    // Malformed interior tokens (`UnclosedQuote`, `Pad`, `DanglingStar`) do not add to display width.
    for t in toks {
        let (s, e) = diag_token_span(t);
        if e <= b_start {
            pre.push(*t);
        } else if s >= b_end {
            suf.push(*t);
        } else if !matches!(t, DiagToken::UnclosedQuote { .. } | DiagToken::Pad { .. } | DiagToken::DanglingStar { .. }) {
            let add = match *t {
                DiagToken::Quoted { inner, .. } => {
                    // Count logical characters inside a quoted body fragment after unescaping `''`.
                    let (mut n, mut it) = (0usize, inner.chars().peekable());
                    while let Some(c) = it.next() {
                        if c == '\'' && it.peek() == Some(&'\'') {
                            let _ = it.next();
                        }
                        n = n.saturating_add(1);
                    }
                    n
                }
                // Virtual decimal (`V`) and scaling (`P`) markers occupy 0 output characters.
                DiagToken::Unquoted { ch: 'V' | 'P', .. } => 0,
                _ => 1,
            };
            body_target_len = body_target_len.saturating_add(add);
        }
    }

    let mut pad = None;
    let mut pre_raw = raw.get(..b_start).unwrap_or("");
    let mut suf_raw = raw.get(b_end..).unwrap_or("");
    // Extract a `*<ch>` pad specifier if positioned at the start or end of `pre`, or start/end of `suf`.
    // Only outer/inner boundary slots are valid ICU pad positions; any interior `*<ch>`
    // leaves `pad == None` so `diagnose_invalid_pattern` can flag it as misplaced.
    if let Some(idx) = pre.iter().position(|t| matches!(t, DiagToken::Pad { .. })) {
        if let Some(DiagToken::Pad { start, end, ch }) = pre.get(idx).copied() {
            if idx == 0 {
                // `*<ch>` before the prefix (`BeforePrefix`): trim `*<ch>` from `pre_raw` start.
                pad = Some((ch, PatternPadPos::BeforePrefix));
                let _ = pre.remove(0);
                pre_raw = raw.get(end..b_start).unwrap_or("");
            } else if idx.saturating_add(1) == pre.len() {
                // `*<ch>` between prefix and body (`AfterPrefix`): trim `*<ch>` from `pre_raw` end.
                pad = Some((ch, PatternPadPos::AfterPrefix));
                let _ = pre.pop();
                pre_raw = raw.get(..start).unwrap_or("");
            }
        }
    } else if let Some(idx) = suf.iter().position(|t| matches!(t, DiagToken::Pad { .. })) {
        if let Some(DiagToken::Pad { start, end, ch }) = suf.get(idx).copied() {
            if idx == 0 {
                // `*<ch>` between body and suffix (`BeforeSuffix`): trim `*<ch>` from `suf_raw` start.
                pad = Some((ch, PatternPadPos::BeforeSuffix));
                let _ = suf.remove(0);
                suf_raw = raw.get(end..).unwrap_or("");
            } else if idx.saturating_add(1) == suf.len() {
                // `*<ch>` after the suffix (`AfterSuffix`): trim `*<ch>` from `suf_raw` end.
                pad = Some((ch, PatternPadPos::AfterSuffix));
                let _ = suf.pop();
                suf_raw = raw.get(b_end..start).unwrap_or("");
            }
        }
    }

    let (prefix, _) = build_diag_affix(pre_raw, &pre);
    let (suffix, _) = build_diag_affix(suf_raw, &suf);
    CompiledNumberSubpattern {
        raw: String::from(raw),
        prefix,
        suffix,
        body: String::from(raw.get(b_start..b_end).unwrap_or("")),
        body_target_len,
        pad,
    }
}

/// Fallback diagnostic classifier run ONLY after `Rule::strict_pattern` fails, to emit exact SDE messages.
///
/// Inspects the pattern via `tokenize_diag` and checks error conditions in a
/// deterministic priority order so DFDL schema diagnostics identify the root
/// syntax violation.
///
/// # Error Priority Order
///
/// 1. Leading `;` (empty positive subpattern, with zoned `V` hint when `is_zoned`).
/// 2. Per-subpattern lexical errors on the first two subpatterns:
///    disallowed special (`\u{00A4}`, `_`), dangling `*`, multiple `*`, unclosed `'`,
///    misplaced `*`, `*` combined with `V`/`P`, `E`/`.`/`,` in affixes, or quotes in body.
/// 3. More than two `;`-delimited subpatterns.
/// 4. Grouping `,` combined with scientific `E` across the unquoted pattern.
/// 5. Positive body syntax: empty body, duplicate `.`/`V`/`E`, `@` violations,
///    `V` violations, `P` violations, `E` violations, or generic syntax fallback.
///
/// # Arguments
///
/// - `pat`: Invalid `textNumberPattern` string that failed `Rule::strict_pattern`.
/// - `is_zoned`: Whether the enclosing element uses `textNumberRep="zoned"`.
///
/// # Returns
///
/// A `DFDLError` of kind `DFDLErrorKind::SchemaDefinition` with a targeted message.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
fn diagnose_invalid_pattern(pat: &str, is_zoned: bool) -> DFDLError {
    // Empty positive part (`;...`) is always invalid; zoned patterns also flag `'V'` presence.
    if pat.starts_with(';') {
        if is_zoned && pat.contains('V') {
            return DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Invalid textNumberPattern: A positive part is required in the pattern; zoned textNumberPattern must contain only digits 0-9",
            );
        }
        return DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: Invalid textNumberPattern: A positive part is required in the pattern",
        );
    }

    let diag_subs = tokenize_diag(pat);
    // Concatenate unquoted characters across subpatterns to detect cross-subpattern `E`+`,` or `V` errors.
    let mut unquoted_full = String::new();
    for (idx, (raw, toks)) in diag_subs.iter().enumerate() {
        let mut pad_count = 0usize;
        let mut has_dangling_star = false;
        let mut has_unclosed = false;
        let mut has_vp = false;
        let mut unquoted = String::new();

        // Scan tokens in this subpattern for lexical anomalies before structural checks.
        for t in toks {
            match *t {
                DiagToken::Pad { .. } => pad_count = pad_count.saturating_add(1),
                DiagToken::DanglingStar { .. } => {
                    // Count dangling `*` toward `pad_count` so `*0*` triggers "multiple pad specifiers".
                    pad_count = pad_count.saturating_add(1);
                    has_dangling_star = true;
                }
                DiagToken::UnclosedQuote { .. } => has_unclosed = true,
                DiagToken::Special { ch, .. } => {
                    // Reject `\u{00A4}` (currency) or `_` in positive/negative subpatterns.
                    if idx < 2 {
                        return sde_invalid(pat, &alloc::format!("unquoted special character '{}' is not allowed", ch));
                    }
                }
                DiagToken::Unquoted { ch, .. } => {
                    if ch == 'V' || ch == 'P' {
                        has_vp = true;
                    }
                    unquoted.push(ch);
                }
                _ => {}
            }
        }

        // Validate subpattern-level rules for the positive (idx 0) and negative (idx 1) parts.
        // Excess subpatterns (`idx >= 2`) are reported separately below as multiple `;` separators.
        if idx < 2 {
            if has_dangling_star {
                // Report multiple `*` before dangling `*` when two pad escapes appear in one subpattern.
                if pad_count > 1 {
                    return sde_invalid(pat, "multiple pad specifiers '*' are not allowed");
                }
                return DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Invalid textNumberPattern: Malformed pattern: pad character missing after '*' in \"{}\"",
                        pat
                    ),
                );
            }
            if pad_count > 1 {
                return sde_invalid(pat, "multiple pad specifiers '*' are not allowed");
            }
            if has_unclosed {
                return sde_invalid(pat, "unclosed single quote in subpattern");
            }
            let comp = compile_diag_subpattern(raw, toks);
            // A pad specifier inside the body or without a body is misplaced.
            if pad_count > 0 && (comp.pad.is_none() || comp.body.is_empty()) {
                return sde_invalid(pat, "misplaced pad specifier '*' in subpattern");
            }
            // DFDL §13.6.1 forbids combining `*` padding with `V` or `P` scaling.
            if pad_count > 0 && has_vp {
                return sde_invalid(pat, "pad specifier '*' cannot be combined with 'V' or 'P'");
            }
            // Unquoted `E`, `.`, and `,` are only legal inside the numeric body, never in affixes.
            if comp.prefix.has_disallowed_affix_special || comp.suffix.has_disallowed_affix_special {
                return sde_invalid(pat, "unquoted special character ('E', '.', or ',') is not allowed in pattern affix");
            }
            // Quotes inside the digit body (e.g. `0';'0`) are rejected under strict validation.
            if comp.body.contains('\'') {
                return sde_invalid(pat, "quoted literal is not allowed inside digit pattern body");
            }
        }

        if idx > 0 {
            unquoted_full.push(';');
        }
        unquoted_full.push_str(&unquoted);
    }

    // At most two subpatterns (positive ; negative) are allowed.
    if diag_subs.len() > 2 {
        return sde_invalid(pat, "multiple ';' subpattern separators are not allowed");
    }
    // ICU forbids grouping separators alongside scientific exponent notation.
    if unquoted_full.contains('E') && unquoted_full.contains(',') {
        return DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!("Schema Definition Error: Invalid textNumberPattern: Cannot have grouping separator in scientific notation '{}'", pat),
        );
    }

    // Inspect the positive subpattern body to pinpoint structural digit/marker errors.
    let pos_sub = diag_subs
        .first()
        .map(|(raw, toks)| compile_diag_subpattern(raw, toks))
        .unwrap_or_default();
    let body = pos_sub.body.as_str();
    // Positive subpattern must contain at least one digit or scaling slot.
    if body.is_empty() {
        return sde_invalid(pat, "missing digit pattern in positive subpattern");
    }
    // At most one `.`, `V`, or `E` marker may appear in the positive body.
    if body.bytes().filter(|&b| b == b'.').count() > 1
        || body.bytes().filter(|&b| b == b'V').count() > 1
        || body.bytes().filter(|&b| b == b'E').count() > 1
    {
        return sde_invalid(pat, "duplicate '.', 'V', or 'E' in pattern");
    }
    // `@` significant-digit patterns cannot mix with `0-9`, `.`, `V`, or `P`.
    if body.contains('@') {
        if body.contains(['.', 'V', 'P']) || body.bytes().any(|b| b.is_ascii_digit()) {
            return sde_invalid(pat, "significant-digit '@' cannot be combined with '0'-'9', '.', 'V', or 'P'");
        }
        return sde_invalid(pat, "invalid significant-digit '@' pattern");
    }
    // `V` virtual decimal cannot mix with `.`, `E`, `P`, or non-digit slots after `V`.
    if unquoted_full.contains('V') {
        if body.contains(['.', 'E', 'P']) {
            return sde_invalid(pat, "'V' cannot be combined with '.', 'P', or 'E'");
        }
        return sde_invalid(
            pat,
            "In textNumberPattern with 'V', pattern must consist of '#', then digits 0-9 then 'V' then digits 0-9 (the portion after 'V' must contain only digits 0-9)",
        );
    }
    // Fall back to category-specific messages for remaining `P`, `E`, or general syntax errors.
    if body.contains('P') {
        return sde_invalid(pat, "invalid 'P' scaling pattern");
    }
    if body.contains('E') {
        return sde_invalid(pat, "invalid exponent pattern");
    }
    sde_invalid(pat, "invalid pattern syntax")
}

/// Validates a `textNumberPattern` for `textNumberRep="zoned"` against DFDL §13.6.2 using `Rule::zoned_pattern`.
///
/// # Arguments
///
/// - `pat`: Raw `textNumberPattern` string to validate for zoned numeric representation.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if `pat` contains both leading and
/// trailing `+` signs, or contains characters/constructs outside digits `0-9`,
/// optional `#`, a single leading or trailing `+`, `V`, or `P`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
pub fn validate_zoned_pattern(pat: &str) -> DFDLResult<()> {
    // Fast path: pattern satisfies the strict `zoned_pattern` PEG rule.
    if NumberPatternPestParser::parse(Rule::zoned_pattern, pat).is_ok() {
        return Ok(());
    }
    // Emit a specific message when `+` appears on both ends (e.g. `+000+`).
    if pat.starts_with('+') && pat.ends_with('+') && pat.len() > 1 {
        return Err(sde_invalid(
            pat,
            "zoned textNumberPattern may either begin or end with '+', not both",
        ));
    }
    Err(sde_invalid(
        pat,
        "zoned textNumberPattern must contain only digits 0-9 (plus optional '+', 'V', or 'P')",
    ))
}

/// Finalized structural summary passed from strict or fallback body compilation into `CompiledNumberPattern`.
struct BodyMetrics {
    /// Integer `(primary, secondary)` grouping sizes, if valid.
    grouping_sizes: Option<(usize, usize)>,
    /// Classified positive body variant.
    body_kind: NumberBodyKind,
    /// Whether integer parsing permits an all-zero fractional part.
    allows_zero_fraction: bool,
    /// Whether the positive body uses `V` or `P`.
    has_vp: bool,
    /// Whether the positive body uses `E` scientific notation.
    has_exp: bool,
    /// Whether the scientific exponent specifies `+` (`E+`).
    exp_requires_plus: bool,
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
        Self::compile_inner(pat, is_zoned, decimal_sep_explicit, grouping_sep_explicit, true)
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
        Self::compile_inner(pat, false, true, true, false).unwrap_or_else(|_| Self::compile_fallback(pat))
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
                v_scale: after_v.chars().take_while(|c| matches!(c, '0'..='9' | '#')).count(),
            }
        } else if pos_sub.body.contains('P') {
            // Count leading `P`s, trailing `P`s, and the digit run between them.
            let p_left = pos_sub.body.bytes().take_while(|&b| b == b'P').count();
            let p_right = pos_sub.body.bytes().rev().take_while(|&b| b == b'P').count();
            let digit_slots = pos_sub
                .body
                .get(p_left..)
                .unwrap_or("")
                .chars()
                .take_while(|c| matches!(c, '0'..='9' | '#'))
                .count();
            NumberBodyKind::ScalingP { p_left, p_right, digit_slots }
        } else if pos_sub.body.contains('@') {
            // Check optional `E` / `E+` suffix on significant-digit bodies.
            let exp = pos_sub.body.split_once('E').map(|(_, e)| e);
            NumberBodyKind::SignificantDigits {
                has_exp: exp.is_some(),
                exp_requires_plus: exp.is_some_and(|e| e.starts_with('+')),
            }
        } else {
            // Standard decimal or scientific pattern: split mantissa and exponent at `'E'`.
            let (mant, exp) = pos_sub.body.split_once('E').map_or((pos_sub.body.as_str(), None), |(m, e)| (m, Some(e)));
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
            NumberBodyKind::Standard { has_exp, exp_requires_plus, .. }
            | NumberBodyKind::SignificantDigits { has_exp, exp_requires_plus } => (has_exp, exp_requires_plus),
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
        let any_grouping = pos_info.has_grouping || neg_info_opt.as_ref().is_some_and(|n| n.has_grouping);
        let any_at = pos_info.has_at || neg_info_opt.as_ref().is_some_and(|n| n.has_at);

        if validate {
            // Grouping `,` cannot be combined with scientific notation `E` in either subpattern.
            if any_exp && any_grouping {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Invalid textNumberPattern: Cannot have grouping separator in scientific notation '{}'",
                        pat
                    ),
                ));
            }
            // Significant-digit `@` patterns require `textStandardDecimalSeparator` to be defined.
            if any_at && !decimal_sep_explicit {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Property textStandardDecimalSeparator is not defined",
                ));
            }
            // Enforce DFDL §13.6.2 zoned restrictions when `textNumberRep="zoned"`.
            // Note: valid patterns containing quoted affixes like `'V'00` are rejected by
            // `zoned_pattern` yet still allowed unless they use forbidden unquoted constructs.
            if is_zoned && NumberPatternPestParser::parse(Rule::zoned_pattern, pat).is_err() {
                let has_decimal = matches!(
                    pos_info.kind,
                    NumberBodyKind::Standard { has_decimal: true, .. }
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
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: textNumberPattern for zoned number rep cannot contain '*', '@', 'E', 'e', ';', '.', ',', '%', '‰', or invalid '+'",
                    ));
                }
            }
            // Presence of `,` in either subpattern requires `textStandardGroupingSeparator`.
            if any_grouping && !grouping_sep_explicit {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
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
    if !ip.bytes().chain(fp.bytes()).any(|b| (b'1'..=b'9').contains(&b)) {
        return None;
    }
    Some(alloc::format!("{}.{}", if ip.is_empty() { "0" } else { &ip }, fp))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    /// Verifies quoted/unquoted affixes, dual subpatterns, grouping sizes, and all four `*<pad>` positions.
    #[test]
    fn compiles_standard_affixes_quotes_and_pads() {
        // Arrange & Act: compile a dual-subpattern currency format with `BeforePrefix` pad (`*0`) and quoted `$`.
        let p = CompiledNumberPattern::compile_and_validate("*0'$'#,##0.00;($#,##0.00)", false, true, true)
            .unwrap();
        // Assert: positive pad, unquoted prefix, body, grouping `(3, 3)`, and negative affixes match.
        assert_eq!(p.positive.pad, Some(('0', PatternPadPos::BeforePrefix)));
        assert_eq!(p.positive.prefix.clean, "$");
        assert_eq!(p.positive.body, "#,##0.00");
        assert_eq!(p.grouping_sizes, Some((3, 3)));
        let neg = p.negative.as_ref().unwrap();
        assert_eq!(neg.prefix.clean, "($");
        assert_eq!(neg.suffix.clean, ")");

        // Assert: remaining three `*<pad>` positions (`AfterPrefix`, `BeforeSuffix`, `AfterSuffix`).
        let after_pre = CompiledNumberPattern::compile_and_validate("$*##0", false, true, true).unwrap();
        assert_eq!(after_pre.positive.pad, Some(('#', PatternPadPos::AfterPrefix)));
        let before_suf = CompiledNumberPattern::compile_and_validate("00*_USD", false, true, true).unwrap();
        assert_eq!(before_suf.positive.pad, Some(('_', PatternPadPos::BeforeSuffix)));
        let after_suf = CompiledNumberPattern::compile_and_validate("00USD*_", false, true, true).unwrap();
        assert_eq!(after_suf.positive.pad, Some(('_', PatternPadPos::AfterSuffix)));
    }

    /// Verifies `@`, `V`, leading/trailing `P`, dual grouping, `%`/`‰`, invalid pattern rejection, and zoned §13.6.2 rules.
    #[test]
    fn compiles_all_body_kinds_and_pest_validations() {
        // Significant digits with `+`-signed exponent (`@##E+0`).
        let sig = CompiledNumberPattern::compile_and_validate("@##E+0", false, true, true).unwrap();
        assert_eq!(
            sig.body_kind,
            NumberBodyKind::SignificantDigits {
                has_exp: true,
                exp_requires_plus: true
            }
        );

        // Virtual decimal `V` with integer grouping (`#,##0V00`).
        let v = CompiledNumberPattern::compile_and_validate("#,##0V00", false, true, true).unwrap();
        assert_eq!(v.body_kind, NumberBodyKind::VirtualDecimal { v_scale: 2 });
        assert_eq!(v.grouping_sizes, Some((3, 3)));

        // Leading implied scaling (`PP000`) and trailing implied scaling with `+` suffix (`##0PP+`).
        let pl = CompiledNumberPattern::compile_and_validate("PP000", false, true, true).unwrap();
        assert_eq!(pl.body_kind, NumberBodyKind::ScalingP { p_left: 2, p_right: 0, digit_slots: 3 });

        let pr = CompiledNumberPattern::compile_and_validate("##0PP+", false, true, true).unwrap();
        assert_eq!(pr.body_kind, NumberBodyKind::ScalingP { p_left: 0, p_right: 2, digit_slots: 3 });
        assert_eq!(pr.positive.suffix.clean, "+");

        // Dual grouping (`(4, 2)`), un-dotted grouping (`(3, 3)`), bodyless negative subpattern, and lax quoted prefix.
        let dual = CompiledNumberPattern::compile_and_validate("#,##,###0", false, true, true).unwrap();
        assert_eq!(dual.grouping_sizes, Some((4, 2)));
        let no_dot_grp = CompiledNumberPattern::compile_and_validate("#,##0", false, true, true).unwrap();
        assert_eq!(no_dot_grp.grouping_sizes, Some((3, 3)));
        let neg_text_only = CompiledNumberPattern::compile_and_validate("#;'text'", false, true, true).unwrap();
        assert_eq!(neg_text_only.negative.unwrap().prefix.clean, "text");
        let lax_q = CompiledNumberPattern::compile_and_validate("'optional:'0000", false, true, true).unwrap();
        assert!(lax_q.positive.prefix.lax_optional_no_plus && lax_q.positive.suffix.lax_optional_no_plus);

        // Percent (`%` -> `10^2`) and permille (`\u{2030}` -> `10^3`) scaling powers.
        let pct = CompiledNumberPattern::compile_and_validate("0.00%", false, true, true).unwrap();
        assert_eq!(pct.scale_pow10, 2);
        let perm = CompiledNumberPattern::compile_and_validate("0.0\u{2030}", false, true, true).unwrap();
        assert_eq!(perm.scale_pow10, 3);

        // Matrix of malformed standard/scientific/V/P/@ patterns that must fail strict validation.
        for invalid in [
            "0#", "0.#0", "0,#", "#,##0,#", "#,##0,", ",V00", "#0V0#", "PP#0", "##PP", "P0P",
            "#,##0E0", ".E0", "@,@@", "#@", "*000V00", "00PP*0",
        ] {
            assert!(
                CompiledNumberPattern::compile_and_validate(invalid, false, true, true).is_err(),
                "expected pattern '{}' to be rejected",
                invalid
            );
        }

        // Direct `validate_zoned_pattern` checks for valid and invalid §13.6.2 zoned forms.
        assert!(validate_zoned_pattern("+0000V00").is_ok());
        assert!(validate_zoned_pattern("0000V00+").is_ok());
        assert!(validate_zoned_pattern("PP000").is_ok());
        assert!(validate_zoned_pattern("##0PP+").is_ok());
        assert!(validate_zoned_pattern("+0000+").is_err());
        assert!(validate_zoned_pattern("00V0#").is_err());

        // Integrated `compile_and_validate(..., is_zoned = true, ...)` checks for zoned IR and rejections.
        let p_zoned = CompiledNumberPattern::compile_and_validate("+0000V00", true, true, true).unwrap();
        let z = p_zoned.zoned.as_ref().unwrap();
        assert!(z.is_leading && !z.is_trailing);
        assert_eq!((z.req_digits, z.digit_slots, z.v_scale), (6, 6, 2));
        // Quoted `'V'` is treated as an affix rather than a zoned virtual decimal pattern.
        let p_quoted_v = CompiledNumberPattern::compile_and_validate("'V'00", true, true, true).unwrap();
        assert!(p_quoted_v.zoned.is_none());
        assert!(CompiledNumberPattern::compile_and_validate("+00@00", true, true, true).is_err());
        assert!(CompiledNumberPattern::compile_and_validate("+0000+", true, true, true).is_err());
    }

    /// Verifies quoted `;` literals, lenient fallback with quoted body text, and `*;` pad character.
    #[test]
    fn handles_escaped_quotes_and_pad_before_semicolon() {
        // Quoted `;` in suffixes must not split subpatterns prematurely.
        let p = CompiledNumberPattern::compile_and_validate("0';';(-0';')", false, true, true)
            .unwrap();
        assert_eq!(p.positive.body, "0");
        assert_eq!(p.positive.suffix.clean, ";");
        let neg = p.negative.as_ref().unwrap();
        assert_eq!(neg.prefix.clean, "(-");
        assert_eq!(neg.suffix.clean, ";)");

        // Lenient parser accepts quoted characters inside the digit body via `compile_fallback`.
        let lenient = CompiledNumberPattern::parse_lenient("0';'0;(-0';'0)");
        assert_eq!(lenient.positive.body, "0';'0");

        // `;` immediately following `*` is the pad character rather than a subpattern separator.
        let pad_semi = CompiledNumberPattern::compile_and_validate("*;00", false, true, true)
            .unwrap();
        assert_eq!(pad_semi.positive.pad, Some((';', PatternPadPos::BeforePrefix)));
        assert_eq!(pad_semi.positive.body, "00");
        assert!(pad_semi.negative.is_none());
    }

    /// Verifies exact `SchemaDefinition` error message contracts produced by `diagnose_invalid_pattern` and `compile_inner`.
    #[test]
    fn preserves_exact_sde_messages() {
        // Duplicate `*` pad specifier in a single subpattern.
        let err = CompiledNumberPattern::compile_and_validate("*0*10", false, true, true)
            .unwrap_err();
        assert!(err.message.as_str().contains("multiple pad specifiers '*' are not allowed"));

        // Trailing `*` with missing pad character.
        let err2 = CompiledNumberPattern::compile_and_validate("0*", false, true, true)
            .unwrap_err();
        assert!(err2.message.as_str().contains("pad character missing after '*'"));

        // Unclosed single quote literal.
        let err3 = CompiledNumberPattern::compile_and_validate("'unclosed0", false, true, true)
            .unwrap_err();
        assert!(err3.message.as_str().contains("unclosed single quote in subpattern"));

        // Grouping `,` combined with scientific notation `E`.
        let err4 = CompiledNumberPattern::compile_and_validate("#,##0E0", false, true, true)
            .unwrap_err();
        assert!(err4.message.as_str().contains("Cannot have grouping separator in scientific notation"));
    }
}
