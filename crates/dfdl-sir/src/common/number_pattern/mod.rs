//! Pre-compiled IR for ICU `textNumberPattern` (DFDL §13.6.1–§13.6.2).
//!
//! Parsing, validation, and diagnostics live in `dfdl_kernel::shared::numbers::pattern_compile`
//! so `dfdl-sir` stays free of `pest`/`pest_derive`.

extern crate alloc;

use alloc::string::String;

/// Position of `*<pad_char>` padding within an ICU `DecimalFormat` subpattern.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatternPadPos {
    /// `*<pad_char>` precedes the prefix.
    BeforePrefix,
    /// `*<pad_char>` follows the prefix and precedes the numeric body.
    AfterPrefix,
    /// `*<pad_char>` follows the numeric body and precedes the suffix.
    BeforeSuffix,
    /// `*<pad_char>` follows the suffix.
    AfterSuffix,
}

/// Pre-compiled prefix or suffix affix of a `textNumberPattern` subpattern.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledAffix {
    /// Raw affix slice from the pattern (excluding any adjacent `*<pad_char>` specifier).
    pub raw: String,
    /// Unquoted literal text (`'...'` unwrapped, doubled `''` collapsed to `'`).
    pub clean: String,
    /// Unquoted text with every unquoted `+` replaced by `-`.
    pub clean_negate_plus: String,
    /// Unquoted text with every unquoted `+` removed.
    pub clean_strip_plus: String,
    /// Whether the affix contains at least one unquoted `+` sign indicator.
    pub has_unquoted_plus: bool,
    /// Whether the unquoted `clean` text contains any Unicode whitespace character.
    pub has_whitespace: bool,
    /// True when the affix is optional under `textNumberCheckPolicy="lax"` (ignoring `+`).
    pub lax_optional_no_plus: bool,
    /// True when the affix is optional under `textNumberCheckPolicy="lax"` (allowing unquoted `+`).
    pub lax_optional_allow_plus: bool,
    /// Whether the affix contains an unquoted disallowed special character (`E`, `.`, or `,`).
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
    /// Raw subpattern string slice verbatim from the source pattern.
    pub raw: String,
    /// Leading affix preceding the digit/scaling body.
    pub prefix: CompiledAffix,
    /// Trailing affix following the digit/scaling body.
    pub suffix: CompiledAffix,
    /// Digit/scaling body slice (excluding affixes and `*<pad_char>`).
    pub body: String,
    /// Display target width of `body` in Unicode scalar values, excluding `V` and `P`.
    pub body_target_len: usize,
    /// Optional `*<pad_char>` character and its placement relative to `prefix` and `suffix`.
    pub pad: Option<(char, PatternPadPos)>,
}

/// Structural classification of the positive `textNumberPattern` numeric body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumberBodyKind {
    /// Standard decimal or scientific pattern (`#`, `0-9`, `,`, `.`, `E`).
    Standard {
        /// True if the mantissa contains an unquoted decimal point `.`.
        has_decimal: bool,
        /// True if the mantissa ends with a trailing `.` and has no fraction digits.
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
    /// Virtual decimal point (`V`) pattern.
    VirtualDecimal {
        /// Number of mandatory digit slots (`0-9`) following `V`.
        v_scale: usize,
    },
    /// Implied decimal scaling (`P`) pattern.
    ScalingP {
        /// Count of leading `P` characters before digits.
        p_left: usize,
        /// Count of trailing `P` characters after digits.
        p_right: usize,
        /// Number of digit slots (`0-9` and `#`) adjacent to `P`.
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

/// Pre-compiled representation of a `textNumberPattern` for `textNumberRep="zoned"` (DFDL §13.6.2).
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
    /// Pre-computed rounding increment string derived from pattern digits `1-9`, if any.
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
}

/// Pre-compiled representation of an ICU `textNumberPattern` stored in IR `TextNumberExtras`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompiledNumberPattern {
    /// Original `textNumberPattern` string verbatim from the DFDL schema.
    pub raw: String,
    /// Positive subpattern.
    pub positive: CompiledNumberSubpattern,
    /// Optional non-empty negative subpattern following `;`.
    pub negative: Option<CompiledNumberSubpattern>,
    /// Integer grouping sizes `(primary, secondary)` when `,` appears in the integer body.
    pub grouping_sizes: Option<(usize, usize)>,
    /// Power-of-10 scaling implied by unquoted `%` (`2`) or `‰` (`3`), or `0` if absent.
    pub scale_pow10: i32,
    /// Structural kind of the positive subpattern body.
    pub body_kind: NumberBodyKind,
    /// True if any affix in either the positive or negative subpattern contains whitespace.
    pub any_affix_has_whitespace: bool,
    /// True if either subpattern defines a `*<pad_char>` specifier or contains affix whitespace.
    pub any_subpat_allows_ws: bool,
    /// True if an all-zero fractional part is permitted when parsing integer types.
    pub allows_zero_fraction: bool,
    /// True if the positive subpattern body uses unquoted `V` or `P`.
    pub has_vp: bool,
    /// True if the positive subpattern body contains an unquoted `E` exponent marker.
    pub has_exp: bool,
    /// True if the exponent pattern specifies an explicit `+` sign (`E+0`).
    pub exp_requires_plus: bool,
    /// Pre-compiled zoned metadata if the pattern also conforms to `zoned_pattern` (DFDL §13.6.2).
    pub zoned: Option<CompiledZonedPattern>,
}

impl CompiledNumberPattern {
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
