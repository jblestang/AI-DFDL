//! Pest-based parser, validator, and pre-compiled IR for ICU `textNumberPattern` (DFDL §13.6.1–§13.6.2).
//!
//! All structural grammar rules (subpattern splitting, all 4 `*<pad>` placements,
//! affixes, quotes, `@` significant digits, `V` virtual decimal, `P` implied scaling,
//! standard/scientific decimal bodies, dual integer grouping, and zoned patterns)
//! live in `number_pattern.pest` and compile once during schema resolution into
//! [`CompiledNumberPattern`].
//!
//! Normative reference: [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166), [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167), [Unicode LDML Numbers](https://unicode.org/reports/tr35/tr35-numbers.html).

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use pest::Parser;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};

mod pest_grammar {
    #![allow(missing_docs)]
    use pest_derive::Parser;

    #[derive(Parser)]
    #[grammar = "schema/common/number_pattern.pest"]
    pub(super) struct NumberPatternPestParser;
}

use pest_grammar::{NumberPatternPestParser, Rule};

/// Position of `*<pad_char>` padding within an ICU DecimalFormat subpattern.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatternPadPos {
    /// `*<pad_char>` precedes the prefix (`*#00`).
    BeforePrefix,
    /// `*<pad_char>` follows the prefix and precedes the numeric body (`$*#00`).
    AfterPrefix,
    /// `*<pad_char>` follows the numeric body and precedes the suffix (`00*#USD`).
    BeforeSuffix,
    /// `*<pad_char>` follows the suffix (`00USD*#`).
    AfterSuffix,
}

/// Pre-compiled prefix or suffix affix of a `textNumberPattern` subpattern.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledAffix {
    /// Raw affix slice from the pattern (excluding `*<pad_char>`).
    pub raw: String,
    /// Unquoted literal text (`'...'` unwrapped, `''` collapsed to `'`).
    pub clean: String,
    /// Unquoted text with unquoted `+` replaced by `-` (used when positive pattern has `+`).
    pub clean_negate_plus: String,
    /// Unquoted text with unquoted `+` removed (used in lax fallback when `+` is omitted).
    pub clean_strip_plus: String,
    /// Whether the affix contains at least one unquoted `+` sign indicator.
    pub has_unquoted_plus: bool,
    /// Whether the unquoted affix contains any Unicode whitespace.
    pub has_whitespace: bool,
    /// True when the affix is optional under `textNumberCheckPolicy="lax"` (ignoring `+`).
    pub lax_optional_no_plus: bool,
    /// True when the affix is optional under `textNumberCheckPolicy="lax"` (allowing unquoted `+`).
    pub lax_optional_allow_plus: bool,
    /// Whether the affix contains an unquoted disallowed special char (`E`, `.`, or `,`).
    pub has_disallowed_affix_special: bool,
}

impl Default for CompiledAffix {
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
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompiledNumberSubpattern {
    /// Raw subpattern string slice.
    pub raw: String,
    /// Leading affix before the digit/scaling body.
    pub prefix: CompiledAffix,
    /// Trailing affix after the digit/scaling body.
    pub suffix: CompiledAffix,
    /// Digit/scaling body slice (excluding affixes and `*<pad_char>`).
    pub body: String,
    /// Display target width of `body` (excluding `V` and `P`).
    pub body_target_len: usize,
    /// Optional `*<pad_char>` padding specification and placement.
    pub pad: Option<(char, PatternPadPos)>,
}

/// Structural classification of the positive `textNumberPattern` body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumberBodyKind {
    /// Standard decimal or scientific pattern (`#`, `0-9`, `,`, `.`, `E`).
    Standard {
        /// True if body contains `.`.
        has_decimal: bool,
        /// True if mantissa ends with `.` (e.g. `#0.`).
        ends_with_dot: bool,
        /// True if body contains `E`.
        has_exp: bool,
        /// True if exponent requires explicit `+`/`-` (`E+0`).
        exp_requires_plus: bool,
    },
    /// Significant-digit pattern (`@` / `#` with optional `E`).
    SignificantDigits {
        /// True if body contains `E`.
        has_exp: bool,
        /// True if exponent requires explicit `+`/`-`.
        exp_requires_plus: bool,
    },
    /// Virtual decimal point (`V`) pattern.
    VirtualDecimal {
        /// Number of digit slots following `V`.
        v_scale: usize,
    },
    /// Implied scaling (`P`) pattern.
    ScalingP {
        /// Leading `P` count.
        p_left: usize,
        /// Trailing `P` count.
        p_right: usize,
        /// Digit slots (`0-9` / `#`) adjacent to `P`.
        digit_slots: usize,
    },
}

impl Default for NumberBodyKind {
    fn default() -> Self {
        Self::Standard {
            has_decimal: false,
            ends_with_dot: false,
            has_exp: false,
            exp_requires_plus: false,
        }
    }
}

/// Pre-compiled representation of a `textNumberPattern` for `textNumberRep="zoned"` (§13.6.2).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompiledZonedPattern {
    /// True if the pattern begins with a leading `+` sign specifier.
    pub is_leading: bool,
    /// True if the pattern ends with a trailing `+` sign specifier.
    pub is_trailing: bool,
    /// Mandatory digit count (`0-9`), clamped to at least `1`.
    pub req_digits: usize,
    /// Total digit slots (`0-9` and `#`), clamped to at least `req_digits`.
    pub digit_slots: usize,
    /// Number of virtual decimal digits after `'V'`.
    pub v_scale: usize,
    /// Leading implied scaling (`'P'`) count.
    pub p_left: usize,
    /// Trailing implied scaling (`'P'`) count.
    pub p_right: usize,
    /// Pre-computed rounding increment string (`"0.05"` etc.) derived from pattern digits `1-9`.
    pub pattern_increment: Option<String>,
}

impl CompiledZonedPattern {
    /// Default `"+0"` zoned pattern metadata used when `textNumberPattern` is omitted.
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

    /// Parses and compiles a zoned pattern using `Rule::zoned_pattern`, returning `None` if invalid.
    #[must_use]
    pub fn compile_optional(pat: &str) -> Option<Self> {
        let mut pairs = NumberPatternPestParser::parse(Rule::zoned_pattern, pat).ok()?;
        let root = pairs.next()?;
        Some(Self::from_pest_pair(root))
    }

    fn from_pest_pair(root: pest::iterators::Pair<'_, Rule>) -> Self {
        use crate::kernel::shared::rounding::pattern_increment;

        let mut is_leading = false;
        let mut is_trailing = false;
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
                    for part in child.into_inner() {
                        match part.as_rule() {
                            Rule::virtual_v => {
                                v_offset = Some(part.as_span().start().saturating_sub(child_start));
                            }
                            Rule::v_frac_part => v_frac = part.as_str(),
                            _ => {}
                        }
                    }
                    let before_v = v_offset.and_then(|off| raw.get(..off)).unwrap_or("");
                    v_scale = v_frac.len();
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
                    if let Some(sub) = child.into_inner().next() {
                        match sub.as_rule() {
                            Rule::p_leading => {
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
                                let zeros = "0".repeat(p_left);
                                pat_inc = pattern_increment(
                                    "",
                                    &alloc::format!("{}{}", zeros, p_digits_str),
                                );
                            }
                            Rule::p_trailing => {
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

/// Pre-compiled representation of an ICU `textNumberPattern` stored in IR [`crate::schema::ir::TextNumberExtras`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompiledNumberPattern {
    /// Original pattern string.
    pub raw: String,
    /// Positive subpattern.
    pub positive: CompiledNumberSubpattern,
    /// Optional non-empty negative subpattern.
    pub negative: Option<CompiledNumberSubpattern>,
    /// Integer grouping sizes `(primary, secondary)` when `,` appears in the integer body.
    pub grouping_sizes: Option<(usize, usize)>,
    /// Power-of-10 scaling implied by unquoted `%` (`2`) or `‰` (`3`), or `0` if absent.
    pub scale_pow10: i32,
    /// Structural kind of the positive subpattern body.
    pub body_kind: NumberBodyKind,
    /// True if any affix in positive or negative subpattern contains whitespace.
    pub any_affix_has_whitespace: bool,
    /// True if any subpattern has a pad specifier or affix whitespace.
    pub any_subpat_allows_ws: bool,
    /// True if an all-zero fractional part (e.g., `5.000`) is permitted for integer types.
    pub allows_zero_fraction: bool,
    /// True if the positive subpattern contains unquoted `V` or `P`.
    pub has_vp: bool,
    /// True if the positive subpattern body contains unquoted `E`.
    pub has_exp: bool,
    /// True if the exponent pattern specifies `+` (`E+`).
    pub exp_requires_plus: bool,
    /// Pre-compiled zoned metadata if the pattern conforms to `zoned_pattern` (§13.6.2).
    pub zoned: Option<CompiledZonedPattern>,
}

#[inline]
fn sde_invalid(pat: &str, detail: &str) -> DFDLError {
    DFDLError::new(
        DFDLErrorKind::SchemaDefinition,
        &alloc::format!("Schema Definition Error: Invalid textNumberPattern '{}': {}", pat, detail),
    )
}

/// Computes `(primary, secondary)` grouping intervals from a pattern body slice.
pub(crate) fn compute_dual_grouping_sizes(body: &str) -> (Option<usize>, Option<usize>) {
    let int_body = body
        .find(['.', 'V'])
        .and_then(|dot| body.get(..dot))
        .unwrap_or(body);
    let Some(last_comma) = int_body.rfind(',') else {
        return (None, None);
    };
    let count_slots = |s: &str| {
        s.chars()
            .filter(|c| matches!(c, '#' | '0'..='9' | '@'))
            .count()
    };
    let primary = count_slots(int_body.get(last_comma.saturating_add(1)..).unwrap_or(""));
    if primary == 0 {
        return (None, None);
    }
    let secondary = int_body
        .get(..last_comma)
        .unwrap_or("")
        .rfind(',')
        .map(|prev| count_slots(int_body.get(prev.saturating_add(1)..last_comma).unwrap_or("")))
        .filter(|&sec| sec > 0)
        .unwrap_or(primary);
    (Some(primary), Some(secondary))
}

fn push_unescaped_quoted(inner: &str, a: &mut String, b: &mut String, c: &mut String) {
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\'' && chars.peek() == Some(&'\'') {
            let _ = chars.next();
        }
        a.push(ch);
        b.push(ch);
        c.push(ch);
    }
}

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
                clean.push('\'');
                clean_negate_plus.push('\'');
                clean_strip_plus.push('\'');
                lax_optional_no_plus = false;
                lax_optional_allow_plus = false;
            }
            Rule::quoted_literal => {
                let s = item.as_str();
                let inner = s.get(1..s.len().saturating_sub(1)).unwrap_or("");
                push_unescaped_quoted(inner, &mut clean, &mut clean_negate_plus, &mut clean_strip_plus);
            }
            Rule::plus_sign => {
                has_unquoted_plus = true;
                clean.push('+');
                clean_negate_plus.push('-');
                lax_optional_no_plus = false;
            }
            Rule::percent_sign | Rule::permille_sign | Rule::minus_sign | Rule::affix_literal => {
                if item.as_rule() == Rule::percent_sign && scale_pow10 == 0 {
                    scale_pow10 = 2;
                } else if item.as_rule() == Rule::permille_sign && scale_pow10 == 0 {
                    scale_pow10 = 3;
                }
                let s = item.as_str();
                clean.push_str(s);
                clean_negate_plus.push_str(s);
                clean_strip_plus.push_str(s);
                lax_optional_no_plus = false;
                lax_optional_allow_plus = false;
            }
            Rule::affix_ws => {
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

fn extract_grouping_from_int_node(pair: pest::iterators::Pair<'_, Rule>) -> (Option<(usize, usize)>, bool) {
    let is_with_dot = pair.as_rule() == Rule::grouped_int_with_dot;
    let has_trailing_comma =
        is_with_dot && pair.clone().into_inner().any(|p| p.as_rule() == Rule::group_sep);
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

    for child in no_dot.into_inner() {
        match child.as_rule() {
            Rule::group_sep => {
                has_comma = true;
                cur_sep_run = cur_sep_run.saturating_add(1);
                if cur_sep_run > 1 {
                    seg_lens.push(0);
                }
            }
            Rule::hash_only_seg | Rule::mixed_or_digit_seg | Rule::digit_only_seg => {
                cur_sep_run = 0;
                seg_lens.push(child.as_str().chars().count());
            }
            _ => {}
        }
    }

    if !has_comma || has_trailing_comma || seg_lens.len() < 2 {
        return (None, has_comma);
    }
    let primary = seg_lens.last().copied().unwrap_or(0);
    if primary == 0 {
        return (None, has_comma);
    }
    let secondary = if seg_lens.len() >= 3 {
        let prev = seg_lens.get(seg_lens.len().saturating_sub(2)).copied().unwrap_or(0);
        if prev == 0 { primary } else { prev }
    } else {
        primary
    };
    (Some((primary, secondary)), true)
}

#[derive(Default)]
struct BodyCompileInfo {
    kind: NumberBodyKind,
    grouping_sizes: Option<(usize, usize)>,
    has_grouping: bool,
    has_at: bool,
    has_vp: bool,
    has_exp: bool,
    exp_requires_plus: bool,
    allows_zero_fraction: bool,
}

fn compile_body_pair(pair: pest::iterators::Pair<'_, Rule>) -> (String, usize, BodyCompileInfo) {
    let raw = String::from(pair.as_str());
    let target_len = raw.chars().filter(|&c| c != 'V' && c != 'P').count();
    let mut info = BodyCompileInfo::default();

    let parse_exponent = |exp_pair: pest::iterators::Pair<'_, Rule>| -> bool {
        exp_pair
            .into_inner()
            .any(|c| c.as_rule() == Rule::exp_plus)
    };

    match pair.as_rule() {
        Rule::sig_digits_body => {
            info.has_at = true;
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
            info.has_vp = true;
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
            info.has_vp = true;
            let mut p_left = 0usize;
            let mut p_right = 0usize;
            let mut digit_slots = 0usize;
            for branch in pair.into_inner() {
                match branch.as_rule() {
                    Rule::p_leading => {
                        for c in branch.into_inner() {
                            match c.as_rule() {
                                Rule::p_run => p_left = c.as_str().chars().count(),
                                Rule::p_digits => digit_slots = digit_slots.saturating_add(c.as_str().chars().count()),
                                _ => {}
                            }
                        }
                    }
                    Rule::p_trailing => {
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
                            ends_with_dot = true;
                        }
                        Rule::frac_part => {
                            ends_with_dot = false;
                            has_frac_part = true;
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

    for child in pair.into_inner() {
        match child.as_rule() {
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
                if scale_pow10 == 0 {
                    scale_pow10 = sc;
                }
            }
            Rule::suffix => {
                let (aff, sc) = compile_affix_pair(child);
                suffix = aff;
                if scale_pow10 == 0 {
                    scale_pow10 = sc;
                }
            }
            Rule::sig_digits_body
            | Rule::virtual_decimal_body
            | Rule::scaling_p_body
            | Rule::standard_body => {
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

#[derive(Clone, Copy)]
enum DiagToken<'a> {
    EscapedQuote { start: usize, end: usize },
    Quoted { start: usize, end: usize, inner: &'a str },
    UnclosedQuote { start: usize, end: usize },
    Pad { start: usize, end: usize, ch: char },
    DanglingStar { start: usize },
    Special { start: usize, end: usize, ch: char },
    Unquoted { start: usize, end: usize, ch: char },
}

fn diag_token_span(tok: &DiagToken<'_>) -> (usize, usize) {
    match *tok {
        DiagToken::EscapedQuote { start, end }
        | DiagToken::Quoted { start, end, .. }
        | DiagToken::UnclosedQuote { start, end }
        | DiagToken::Pad { start, end, .. }
        | DiagToken::Special { start, end, .. }
        | DiagToken::Unquoted { start, end, .. } => (start, end),
        DiagToken::DanglingStar { start } => (start, start.saturating_add(1)),
    }
}

fn tokenize_diag(pat: &str) -> Vec<(&str, Vec<DiagToken<'_>>)> {
    let mut out = Vec::new();
    let Ok(mut pairs) = NumberPatternPestParser::parse(Rule::diag_pattern, pat) else {
        return out;
    };
    let Some(root) = pairs.next() else {
        return out;
    };
    for sub in root.into_inner() {
        if sub.as_rule() != Rule::diag_subpattern {
            continue;
        }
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
                    let s = item.as_str();
                    toks.push(DiagToken::Quoted {
                        start,
                        end,
                        inner: s.get(1..s.len().saturating_sub(1)).unwrap_or(""),
                    });
                }
                Rule::unclosed_quote => toks.push(DiagToken::UnclosedQuote { start, end }),
                Rule::pad_escape => {
                    if let Some(ch) = item.as_str().chars().nth(1) {
                        toks.push(DiagToken::Pad { start, end, ch });
                    }
                }
                Rule::dangling_star => toks.push(DiagToken::DanglingStar { start }),
                Rule::disallowed_special => {
                    if let Some(ch) = item.as_str().chars().next() {
                        toks.push(DiagToken::Special { start, end, ch });
                    }
                }
                Rule::diag_unquoted_char => {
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

fn find_diag_body_bounds(toks: &[DiagToken<'_>]) -> Option<(usize, usize)> {
    let (mut first, mut last, mut prev_dot, mut trail_dot) = (None, None, None, None);
    for t in toks {
        if let DiagToken::Unquoted { start, ch, .. } = *t {
            if matches!(ch, '#' | '0'..='9' | '@' | 'P' | 'V') {
                if first.is_none() {
                    first = Some(start);
                }
                last = Some(start);
                trail_dot = None;
            } else if ch == '.' {
                if first.is_none() {
                    prev_dot = Some(start);
                } else if last.is_some_and(|e| e.saturating_add(1) == start) {
                    trail_dot = Some(start);
                }
            }
        }
    }
    let (mut s, mut e) = (first?, last?);
    if prev_dot.is_some_and(|d| d.saturating_add(1) == s) {
        s = s.saturating_sub(1);
    }
    if trail_dot.is_some_and(|d| d == e.saturating_add(1)) {
        e = e.saturating_add(1);
    }
    Some((s, e))
}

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
                push_unescaped_quoted("'", &mut clean, &mut clean_negate_plus, &mut clean_strip_plus);
                lax_optional_no_plus = false;
                lax_optional_allow_plus = false;
            }
            DiagToken::Quoted { inner, .. } => {
                push_unescaped_quoted(inner, &mut clean, &mut clean_negate_plus, &mut clean_strip_plus);
            }
            DiagToken::UnclosedQuote { start, end } => {
                let sl = raw.get(start.saturating_add(1)..end).unwrap_or("");
                push_unescaped_quoted(sl, &mut clean, &mut clean_negate_plus, &mut clean_strip_plus);
            }
            DiagToken::Pad { ch, .. } => {
                for buf in [&mut clean, &mut clean_negate_plus, &mut clean_strip_plus] {
                    buf.push('*');
                    buf.push(ch);
                }
                lax_optional_no_plus = false;
                lax_optional_allow_plus = false;
            }
            DiagToken::DanglingStar { .. } => {
                push_unescaped_quoted("*", &mut clean, &mut clean_negate_plus, &mut clean_strip_plus);
                lax_optional_no_plus = false;
                lax_optional_allow_plus = false;
            }
            DiagToken::Special { ch, .. } | DiagToken::Unquoted { ch, .. } => {
                if matches!(ch, 'E' | '.' | ',') {
                    has_disallowed_affix_special = true;
                }
                if ch == '%' && scale_pow10 == 0 {
                    scale_pow10 = 2;
                } else if ch == '‰' && scale_pow10 == 0 {
                    scale_pow10 = 3;
                }
                if ch == '+' {
                    has_unquoted_plus = true;
                    clean.push('+');
                    clean_negate_plus.push('-');
                    lax_optional_no_plus = false;
                } else {
                    for buf in [&mut clean, &mut clean_negate_plus, &mut clean_strip_plus] {
                        buf.push(ch);
                    }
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

fn compile_diag_subpattern(raw: &str, toks: &[DiagToken<'_>]) -> CompiledNumberSubpattern {
    let Some((b_start, b_end_incl)) = find_diag_body_bounds(toks) else {
        let (prefix, _) = build_diag_affix(raw, toks);
        return CompiledNumberSubpattern {
            raw: String::from(raw),
            prefix,
            ..CompiledNumberSubpattern::default()
        };
    };
    let b_end = b_end_incl.saturating_add(1);
    let mut pre = Vec::new();
    let mut suf = Vec::new();
    let mut body_target_len = 0usize;
    for t in toks {
        let (s, e) = diag_token_span(t);
        if e <= b_start {
            pre.push(*t);
        } else if s >= b_end {
            suf.push(*t);
        } else if !matches!(t, DiagToken::UnclosedQuote { .. } | DiagToken::Pad { .. } | DiagToken::DanglingStar { .. }) {
            let add = match *t {
                DiagToken::Quoted { inner, .. } => {
                    let (mut n, mut it) = (0usize, inner.chars().peekable());
                    while let Some(c) = it.next() {
                        if c == '\'' && it.peek() == Some(&'\'') {
                            let _ = it.next();
                        }
                        n = n.saturating_add(1);
                    }
                    n
                }
                DiagToken::Unquoted { ch: 'V' | 'P', .. } => 0,
                _ => 1,
            };
            body_target_len = body_target_len.saturating_add(add);
        }
    }

    let mut pad = None;
    let mut pre_raw = raw.get(..b_start).unwrap_or("");
    let mut suf_raw = raw.get(b_end..).unwrap_or("");
    if let Some(idx) = pre.iter().position(|t| matches!(t, DiagToken::Pad { .. })) {
        if let Some(DiagToken::Pad { start, end, ch }) = pre.get(idx).copied() {
            if idx == 0 {
                pad = Some((ch, PatternPadPos::BeforePrefix));
                let _ = pre.remove(0);
                pre_raw = raw.get(end..b_start).unwrap_or("");
            } else if idx.saturating_add(1) == pre.len() {
                pad = Some((ch, PatternPadPos::AfterPrefix));
                let _ = pre.pop();
                pre_raw = raw.get(..start).unwrap_or("");
            }
        }
    } else if let Some(idx) = suf.iter().position(|t| matches!(t, DiagToken::Pad { .. })) {
        if let Some(DiagToken::Pad { start, end, ch }) = suf.get(idx).copied() {
            if idx == 0 {
                pad = Some((ch, PatternPadPos::BeforeSuffix));
                let _ = suf.remove(0);
                suf_raw = raw.get(end..).unwrap_or("");
            } else if idx.saturating_add(1) == suf.len() {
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

/// Fallback diagnostic classifier run ONLY after `strict_pattern` fails to emit exact SDE messages.
fn diagnose_invalid_pattern(pat: &str, is_zoned: bool) -> DFDLError {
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
    let mut unquoted_full = String::new();
    for (idx, (raw, toks)) in diag_subs.iter().enumerate() {
        let mut pad_count = 0usize;
        let mut has_dangling_star = false;
        let mut has_unclosed = false;
        let mut has_vp = false;
        let mut unquoted = String::new();

        for t in toks {
            match *t {
                DiagToken::Pad { .. } => pad_count = pad_count.saturating_add(1),
                DiagToken::DanglingStar { .. } => {
                    pad_count = pad_count.saturating_add(1);
                    has_dangling_star = true;
                }
                DiagToken::UnclosedQuote { .. } => has_unclosed = true,
                DiagToken::Special { ch, .. } => {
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

        if idx < 2 {
            if has_dangling_star {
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
            if pad_count > 0 && (comp.pad.is_none() || comp.body.is_empty()) {
                return sde_invalid(pat, "misplaced pad specifier '*' in subpattern");
            }
            if pad_count > 0 && has_vp {
                return sde_invalid(pat, "pad specifier '*' cannot be combined with 'V' or 'P'");
            }
            if comp.prefix.has_disallowed_affix_special || comp.suffix.has_disallowed_affix_special {
                return sde_invalid(pat, "unquoted special character ('E', '.', or ',') is not allowed in pattern affix");
            }
            if comp.body.contains('\'') {
                return sde_invalid(pat, "quoted literal is not allowed inside digit pattern body");
            }
        }

        if idx > 0 {
            unquoted_full.push(';');
        }
        unquoted_full.push_str(&unquoted);
    }

    if diag_subs.len() > 2 {
        return sde_invalid(pat, "multiple ';' subpattern separators are not allowed");
    }
    if unquoted_full.contains('E') && unquoted_full.contains(',') {
        return DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!("Schema Definition Error: Invalid textNumberPattern: Cannot have grouping separator in scientific notation '{}'", pat),
        );
    }

    let pos_sub = diag_subs
        .first()
        .map(|(raw, toks)| compile_diag_subpattern(raw, toks))
        .unwrap_or_default();
    let body = pos_sub.body.as_str();
    if body.is_empty() {
        return sde_invalid(pat, "missing digit pattern in positive subpattern");
    }
    if body.bytes().filter(|&b| b == b'.').count() > 1
        || body.bytes().filter(|&b| b == b'V').count() > 1
        || body.bytes().filter(|&b| b == b'E').count() > 1
    {
        return sde_invalid(pat, "duplicate '.', 'V', or 'E' in pattern");
    }
    if body.contains('@') {
        if body.contains(['.', 'V', 'P']) || body.bytes().any(|b| b.is_ascii_digit()) {
            return sde_invalid(pat, "significant-digit '@' cannot be combined with '0'-'9', '.', 'V', or 'P'");
        }
        return sde_invalid(pat, "invalid significant-digit '@' pattern");
    }
    if unquoted_full.contains('V') {
        if body.contains(['.', 'E', 'P']) {
            return sde_invalid(pat, "'V' cannot be combined with '.', 'P', or 'E'");
        }
        return sde_invalid(
            pat,
            "In textNumberPattern with 'V', pattern must consist of '#', then digits 0-9 then 'V' then digits 0-9 (the portion after 'V' must contain only digits 0-9)",
        );
    }
    if body.contains('P') {
        return sde_invalid(pat, "invalid 'P' scaling pattern");
    }
    if body.contains('E') {
        return sde_invalid(pat, "invalid exponent pattern");
    }
    sde_invalid(pat, "invalid pattern syntax")
}

/// Validates a `textNumberPattern` for `textNumberRep="zoned"` against DFDL §13.6.2 using `zoned_pattern`.
pub fn validate_zoned_pattern(pat: &str) -> DFDLResult<()> {
    if NumberPatternPestParser::parse(Rule::zoned_pattern, pat).is_ok() {
        return Ok(());
    }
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

struct BodyMetrics {
    grouping_sizes: Option<(usize, usize)>,
    body_kind: NumberBodyKind,
    allows_zero_fraction: bool,
    has_vp: bool,
    has_exp: bool,
    exp_requires_plus: bool,
}

impl CompiledNumberPattern {
    fn from_subpatterns(
        pat: &str,
        positive: CompiledNumberSubpattern,
        negative: Option<CompiledNumberSubpattern>,
        scale_pow10: i32,
        metrics: BodyMetrics,
    ) -> Self {
        let pos_ws = positive.prefix.has_whitespace || positive.suffix.has_whitespace;
        let neg_ws = negative
            .as_ref()
            .is_some_and(|n| n.prefix.has_whitespace || n.suffix.has_whitespace);
        let any_affix_has_whitespace = pos_ws || neg_ws;
        let any_subpat_allows_ws = positive.pad.is_some()
            || pos_ws
            || negative.as_ref().is_some_and(|n| n.pad.is_some() || neg_ws);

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

    /// Parses, validates, and compiles a `textNumberPattern` at schema compile time (§13.6.1).
    pub fn compile_and_validate(
        pat: &str,
        is_zoned: bool,
        decimal_sep_explicit: bool,
        grouping_sep_explicit: bool,
    ) -> DFDLResult<Self> {
        Self::compile_inner(pat, is_zoned, decimal_sep_explicit, grouping_sep_explicit, true)
    }

    /// Parses a `textNumberPattern` leniently without rejecting non-strict unit test inputs.
    pub fn parse_lenient(pat: &str) -> Self {
        Self::compile_inner(pat, false, true, true, false).unwrap_or_else(|_| Self::compile_fallback(pat))
    }

    fn compile_fallback(pat: &str) -> Self {
        let diag_subs = tokenize_diag(pat);
        let pos_sub = diag_subs
            .first()
            .map(|(raw, toks)| compile_diag_subpattern(raw, toks))
            .unwrap_or_default();
        let neg_sub = diag_subs
            .get(1)
            .filter(|(raw, _)| !raw.is_empty())
            .map(|(raw, toks)| compile_diag_subpattern(raw, toks));
        let scale_pow10 = diag_subs
            .first()
            .map(|(raw, toks)| build_diag_affix(raw, toks).1)
            .unwrap_or(0);
        let grouping_sizes = match compute_dual_grouping_sizes(&pos_sub.body) {
            (Some(p), Some(s)) => Some((p, s)),
            _ => None,
        };
        let has_vp = pos_sub.body.contains(['V', 'P']);
        let body_kind = if let Some((_, after_v)) = pos_sub.body.split_once('V') {
            NumberBodyKind::VirtualDecimal {
                v_scale: after_v.chars().take_while(|c| matches!(c, '0'..='9' | '#')).count(),
            }
        } else if pos_sub.body.contains('P') {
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
            let exp = pos_sub.body.split_once('E').map(|(_, e)| e);
            NumberBodyKind::SignificantDigits {
                has_exp: exp.is_some(),
                exp_requires_plus: exp.is_some_and(|e| e.starts_with('+')),
            }
        } else {
            let (mant, exp) = pos_sub.body.split_once('E').map_or((pos_sub.body.as_str(), None), |(m, e)| (m, Some(e)));
            NumberBodyKind::Standard {
                has_decimal: mant.contains('.'),
                ends_with_dot: mant.ends_with('.'),
                has_exp: exp.is_some(),
                exp_requires_plus: exp.is_some_and(|e| e.starts_with('+')),
            }
        };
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

    fn compile_inner(
        pat: &str,
        is_zoned: bool,
        decimal_sep_explicit: bool,
        grouping_sep_explicit: bool,
        validate: bool,
    ) -> DFDLResult<Self> {
        let Ok(mut pairs) = NumberPatternPestParser::parse(Rule::strict_pattern, pat) else {
            return if validate {
                Err(diagnose_invalid_pattern(pat, is_zoned))
            } else {
                Ok(Self::compile_fallback(pat))
            };
        };
        let Some(root) = pairs.next() else {
            return Err(diagnose_invalid_pattern(pat, is_zoned));
        };

        let mut pos_pair = None;
        let mut neg_pair = None;
        for child in root.into_inner() {
            match child.as_rule() {
                Rule::pos_subpattern => pos_pair = Some(child),
                Rule::neg_subpattern => neg_pair = Some(child),
                _ => {}
            }
        }
        let Some(pos_p) = pos_pair else {
            return Err(diagnose_invalid_pattern(pat, is_zoned));
        };

        let (positive, pos_info, scale_pow10) = compile_strict_subpattern(pos_p);
        let (negative, neg_info_opt) = match neg_pair {
            Some(np) => {
                let (ns, ni, _) = compile_strict_subpattern(np);
                (Some(ns), Some(ni))
            }
            None => (None, None),
        };

        let any_exp = pos_info.has_exp || neg_info_opt.as_ref().is_some_and(|n| n.has_exp);
        let any_grouping = pos_info.has_grouping || neg_info_opt.as_ref().is_some_and(|n| n.has_grouping);
        let any_at = pos_info.has_at || neg_info_opt.as_ref().is_some_and(|n| n.has_at);

        if validate {
            if any_exp && any_grouping {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Invalid textNumberPattern: Cannot have grouping separator in scientific notation '{}'",
                        pat
                    ),
                ));
            }
            if any_at && !decimal_sep_explicit {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Property textStandardDecimalSeparator is not defined",
                ));
            }
            if is_zoned && NumberPatternPestParser::parse(Rule::zoned_pattern, pat).is_err() {
                let has_decimal = matches!(
                    pos_info.kind,
                    NumberBodyKind::Standard { has_decimal: true, .. }
                );
                let has_unquoted_e = tokenize_diag(pat).iter().any(|(_, toks)| {
                    toks.iter()
                        .any(|t| matches!(t, DiagToken::Unquoted { ch: 'e', .. }))
                });
                let both_plus =
                    positive.prefix.has_unquoted_plus && positive.suffix.has_unquoted_plus;
                let inner_plus = (positive.prefix.has_unquoted_plus && positive.prefix.raw != "+")
                    || (positive.suffix.has_unquoted_plus && positive.suffix.raw != "+");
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
            if any_grouping && !grouping_sep_explicit {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Property textStandardGroupingSeparator is not defined",
                ));
            }
        }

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
    #[inline]
    #[must_use]
    pub const fn v_scale(&self) -> Option<usize> {
        match self.body_kind {
            NumberBodyKind::VirtualDecimal { v_scale } => Some(v_scale),
            _ => None,
        }
    }

    /// Returns whether the pattern body explicitly permits a decimal point.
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

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn compiles_standard_affixes_quotes_and_pads() {
        let p = CompiledNumberPattern::compile_and_validate("*0'$'#,##0.00;($#,##0.00)", false, true, true)
            .unwrap();
        assert_eq!(p.positive.pad, Some(('0', PatternPadPos::BeforePrefix)));
        assert_eq!(p.positive.prefix.clean, "$");
        assert_eq!(p.positive.body, "#,##0.00");
        assert_eq!(p.grouping_sizes, Some((3, 3)));
        let neg = p.negative.as_ref().unwrap();
        assert_eq!(neg.prefix.clean, "($");
        assert_eq!(neg.suffix.clean, ")");

        let after_pre = CompiledNumberPattern::compile_and_validate("$*##0", false, true, true).unwrap();
        assert_eq!(after_pre.positive.pad, Some(('#', PatternPadPos::AfterPrefix)));
        let before_suf = CompiledNumberPattern::compile_and_validate("00*_USD", false, true, true).unwrap();
        assert_eq!(before_suf.positive.pad, Some(('_', PatternPadPos::BeforeSuffix)));
        let after_suf = CompiledNumberPattern::compile_and_validate("00USD*_", false, true, true).unwrap();
        assert_eq!(after_suf.positive.pad, Some(('_', PatternPadPos::AfterSuffix)));
    }

    #[test]
    fn compiles_all_body_kinds_and_pest_validations() {
        let sig = CompiledNumberPattern::compile_and_validate("@##E+0", false, true, true).unwrap();
        assert_eq!(
            sig.body_kind,
            NumberBodyKind::SignificantDigits {
                has_exp: true,
                exp_requires_plus: true
            }
        );

        let v = CompiledNumberPattern::compile_and_validate("#,##0V00", false, true, true).unwrap();
        assert_eq!(v.body_kind, NumberBodyKind::VirtualDecimal { v_scale: 2 });
        assert_eq!(v.grouping_sizes, Some((3, 3)));

        let pl = CompiledNumberPattern::compile_and_validate("PP000", false, true, true).unwrap();
        assert_eq!(pl.body_kind, NumberBodyKind::ScalingP { p_left: 2, p_right: 0, digit_slots: 3 });

        let pr = CompiledNumberPattern::compile_and_validate("##0PP+", false, true, true).unwrap();
        assert_eq!(pr.body_kind, NumberBodyKind::ScalingP { p_left: 0, p_right: 2, digit_slots: 3 });
        assert_eq!(pr.positive.suffix.clean, "+");

        let dual = CompiledNumberPattern::compile_and_validate("#,##,###0", false, true, true).unwrap();
        assert_eq!(dual.grouping_sizes, Some((4, 2)));
        let no_dot_grp = CompiledNumberPattern::compile_and_validate("#,##0", false, true, true).unwrap();
        assert_eq!(no_dot_grp.grouping_sizes, Some((3, 3)));
        let neg_text_only = CompiledNumberPattern::compile_and_validate("#;'text'", false, true, true).unwrap();
        assert_eq!(neg_text_only.negative.unwrap().prefix.clean, "text");
        let lax_q = CompiledNumberPattern::compile_and_validate("'optional:'0000", false, true, true).unwrap();
        assert!(lax_q.positive.prefix.lax_optional_no_plus && lax_q.positive.suffix.lax_optional_no_plus);

        let pct = CompiledNumberPattern::compile_and_validate("0.00%", false, true, true).unwrap();
        assert_eq!(pct.scale_pow10, 2);
        let perm = CompiledNumberPattern::compile_and_validate("0.0\u{2030}", false, true, true).unwrap();
        assert_eq!(perm.scale_pow10, 3);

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

        assert!(validate_zoned_pattern("+0000V00").is_ok());
        assert!(validate_zoned_pattern("0000V00+").is_ok());
        assert!(validate_zoned_pattern("PP000").is_ok());
        assert!(validate_zoned_pattern("##0PP+").is_ok());
        assert!(validate_zoned_pattern("+0000+").is_err());
        assert!(validate_zoned_pattern("00V0#").is_err());
        let p_zoned = CompiledNumberPattern::compile_and_validate("+0000V00", true, true, true).unwrap();
        let z = p_zoned.zoned.as_ref().unwrap();
        assert!(z.is_leading && !z.is_trailing);
        assert_eq!((z.req_digits, z.digit_slots, z.v_scale), (6, 6, 2));
        let p_quoted_v = CompiledNumberPattern::compile_and_validate("'V'00", true, true, true).unwrap();
        assert!(p_quoted_v.zoned.is_none());
        assert!(CompiledNumberPattern::compile_and_validate("+00@00", true, true, true).is_err());
        assert!(CompiledNumberPattern::compile_and_validate("+0000+", true, true, true).is_err());
    }

    #[test]
    fn handles_escaped_quotes_and_pad_before_semicolon() {
        let p = CompiledNumberPattern::compile_and_validate("0';';(-0';')", false, true, true)
            .unwrap();
        assert_eq!(p.positive.body, "0");
        assert_eq!(p.positive.suffix.clean, ";");
        let neg = p.negative.as_ref().unwrap();
        assert_eq!(neg.prefix.clean, "(-");
        assert_eq!(neg.suffix.clean, ";)");

        let lenient = CompiledNumberPattern::parse_lenient("0';'0;(-0';'0)");
        assert_eq!(lenient.positive.body, "0';'0");

        let pad_semi = CompiledNumberPattern::compile_and_validate("*;00", false, true, true)
            .unwrap();
        assert_eq!(pad_semi.positive.pad, Some((';', PatternPadPos::BeforePrefix)));
        assert_eq!(pad_semi.positive.body, "00");
        assert!(pad_semi.negative.is_none());
    }

    #[test]
    fn preserves_exact_sde_messages() {
        let err = CompiledNumberPattern::compile_and_validate("*0*10", false, true, true)
            .unwrap_err();
        assert!(err.message.as_str().contains("multiple pad specifiers '*' are not allowed"));

        let err2 = CompiledNumberPattern::compile_and_validate("0*", false, true, true)
            .unwrap_err();
        assert!(err2.message.as_str().contains("pad character missing after '*'"));

        let err3 = CompiledNumberPattern::compile_and_validate("'unclosed0", false, true, true)
            .unwrap_err();
        assert!(err3.message.as_str().contains("unclosed single quote in subpattern"));

        let err4 = CompiledNumberPattern::compile_and_validate("#,##0E0", false, true, true)
            .unwrap_err();
        assert!(err4.message.as_str().contains("Cannot have grouping separator in scientific notation"));
    }
}
