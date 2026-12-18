//! Direction-agnostic text number separator and formatting helpers (DFDL §13.6-13.7).
//!
//! # Architecture Role
//!
//! This module sits in `kernel::shared::numbers` and provides pure, schema-direction-agnostic
//! primitives shared by both parsing (separator lookup, exact zero detection) and unparsing
//! (ICU/LDML pattern-driven and pattern-less text number formatting).
//!
//! It delegates pattern resolution to `resolve_compiled_pattern`, grouping separator insertion
//! to `format_grouped_integer`, decimal-string power-of-10 scaling to `scale_decimal_str_pow10`,
//! and decimal-string rounding/exponent expansion to `crate::kernel::shared::rounding`.
//!
//! # Key Invariants
//!
//! - **Separator disambiguation**: `effective_decimal_sep` suppresses `"."` when
//!   `grouping_sep == "."` so a dot grouping separator is never misread or emitted as a
//!   decimal point.
//! - **Multi-alternative decimal separators**: `dfdl:textStandardDecimalSeparator` may contain
//!   whitespace-separated alternatives with DFDL character entities (e.g. `%SP;`). Parsing
//!   matches the earliest alternative (`find_decimal_sep_in`), while unparsing emits the first
//!   decoded alternative (`first_decimal_sep`).
//! - **String-space arithmetic**: Formatting operates on decimal digit strings rather than
//!   binary `f64` values so arbitrary-precision `xs:decimal` values, exact rounding increments,
//!   and `V`/`P` virtual-decimal or power-of-10 patterns never suffer IEEE-754 representation drift.
//! - **Negative zero handling**: IEEE-754 `Float`/`Double` negative zero (`-0.0`) preserves its
//!   leading minus sign, whereas non-zero values that round to zero drop the minus sign unless
//!   the original value was already an IEEE-754 negative zero.
//! - **Subpattern precedence**: The positive subpattern always governs the numeric body,
//!   grouping, scaling, and pad character; an explicit negative subpattern supplies only its
//!   prefix, suffix, and optional pad position.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (DFDL character entities)
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text number properties)
//! - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`dfdl:textNumberPattern`)
//! - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167) (Text number rounding)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Numbers with text representation)
//! - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (Text number unparsing)
//! - [Unicode LDML Numbers](https://unicode.org/reports/tr35/tr35-numbers.html) (ICU DecimalFormat semantics)

extern crate alloc;
use alloc::string::String;

use super::pattern::scale_decimal_str_pow10;
use super::{format_grouped_integer, resolve_compiled_pattern, PatternPadPos};
/// Resolves the effective decimal separator given the configured `decimal_sep` and `grouping_sep`.
///
/// When `decimal_sep` is empty or equals `"."` while `grouping_sep` is also `"."`,
/// the decimal separator is suppressed (`""`) to prevent European-style dot grouping
/// (e.g. `1.000`) from being confused with a fractional decimal point.
///
/// # Arguments
///
/// * `decimal_sep` - Raw `dfdl:textStandardDecimalSeparator` property value (single token or space-separated list).
/// * `grouping_sep` - Raw `dfdl:textStandardGroupingSeparator` property value.
///
/// # Returns
///
/// `""` when the decimal separator is omitted or collides with `grouping_sep == "."`;
/// otherwise returns `decimal_sep` unchanged.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
#[inline]
pub(crate) fn effective_decimal_sep<'a>(decimal_sep: &'a str, grouping_sep: &str) -> &'a str {
    // Suppress the default "." decimal separator when "." is already claimed as the grouping separator.
    if decimal_sep.is_empty() || (decimal_sep == "." && grouping_sep == ".") {
        ""
    } else {
        decimal_sep
    }
}

/// Returns the first decimal separator alternative for text number unparsing.
///
/// In DFDL, `dfdl:textStandardDecimalSeparator` may specify a whitespace-separated list of
/// candidate separators for parsing (each potentially containing DFDL character entities such
/// as `%SP;`). When unparsing, only the first alternative is emitted, with entities decoded.
///
/// # Arguments
///
/// * `decimal_sep` - Effective `dfdl:textStandardDecimalSeparator` string.
///
/// # Returns
///
/// A `Cow<'_, str>` borrowing `decimal_sep` directly when it is empty, a single character,
/// or contains no whitespace; otherwise an owned `String` containing the entity-decoded first token.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
pub(crate) fn first_decimal_sep(decimal_sep: &str) -> alloc::borrow::Cow<'_, str> {
    // Fast path: empty, single-char, or whitespace-free strings have only one literal alternative.
    if decimal_sep.is_empty()
        || decimal_sep.chars().count() == 1
        || !decimal_sep.contains(char::is_whitespace)
    {
        alloc::borrow::Cow::Borrowed(decimal_sep)
    } else {
        // Multi-alternative list: take the first whitespace-delimited token and expand DFDL entities.
        let first = decimal_sep.split_whitespace().next().unwrap_or("");
        alloc::borrow::Cow::Owned(crate::expr::properties::decode_dfdl_character_entities(first))
    }
}

/// Finds the earliest matching decimal separator alternative `(byte_idx, byte_len)` in `haystack`.
///
/// Evaluates either the single literal `decimal_sep` or every whitespace-delimited,
/// DFDL-entity-decoded token in `decimal_sep`, returning the match with the smallest
/// starting byte offset in `haystack`.
///
/// # Arguments
///
/// * `haystack` - Candidate numeric text slice to search.
/// * `decimal_sep` - Configured `dfdl:textStandardDecimalSeparator` (empty, single token, or space-separated list).
///
/// # Returns
///
/// `Some((byte_idx, byte_len))` for the leftmost occurring separator alternative in `haystack`,
/// or `None` if `decimal_sep` is empty or no non-empty alternative occurs.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
pub(crate) fn find_decimal_sep_in(haystack: &str, decimal_sep: &str) -> Option<(usize, usize)> {
    // An empty decimal separator cannot match any position in the haystack.
    if decimal_sep.is_empty() {
        return None;
    }
    // Single-token fast path: search directly without splitting or entity decoding.
    if decimal_sep.chars().count() == 1 || !decimal_sep.contains(char::is_whitespace) {
        return haystack.find(decimal_sep).map(|idx| (idx, decimal_sep.len()));
    }
    // Multi-token path: decode each whitespace-separated alternative and keep the leftmost match.
    let mut best: Option<(usize, usize)> = None;
    for tok in decimal_sep.split_whitespace() {
        let dec = crate::expr::properties::decode_dfdl_character_entities(tok);
        // Skip tokens that decode to empty (e.g. `%ES;`) so they do not spuriously match at offset 0.
        if !dec.is_empty() {
            if let Some(idx) = haystack.find(dec.as_str()) {
                if best.is_none_or(|(b_idx, _)| idx < b_idx) {
                    best = Some((idx, dec.len()));
                }
            }
        }
    }
    best
}

/// Checks whether `decimal_sep` (a single token or whitespace-separated alternative list) includes `needle`.
///
/// Used during text number parsing and pattern validation to test whether a parsed or
/// pattern-derived separator token is an accepted decimal separator.
///
/// # Arguments
///
/// * `decimal_sep` - Configured `dfdl:textStandardDecimalSeparator` string.
/// * `needle` - Decoded separator string to test for membership.
///
/// # Returns
///
/// `true` if `decimal_sep` is non-empty and at least one decoded alternative equals `needle`;
/// `false` otherwise.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
pub(crate) fn decimal_sep_contains(decimal_sep: &str, needle: &str) -> bool {
    // Empty configuration accepts no separator tokens.
    if decimal_sep.is_empty() {
        return false;
    }
    // Single-token fast path compares directly without whitespace splitting.
    if decimal_sep.chars().count() == 1 || !decimal_sep.contains(char::is_whitespace) {
        return decimal_sep == needle;
    }
    // Multi-token list: decode DFDL character entities on each alternative before comparing.
    decimal_sep
        .split_whitespace()
        .any(|tok| crate::expr::properties::decode_dfdl_character_entities(tok) == needle)
}



/// Returns `true` if a numeric `DfdlValue` represents exact zero without `f64` underflow.
///
/// Crucially, `DfdlValue::Decimal` and `DfdlValue::String` values are inspected lexically
/// rather than parsed into `f64`, because extremely small non-zero decimals (e.g. `"1E-400"`)
/// would underflow to `0.0` in IEEE-754 double precision and be misclassified as zero.
///
/// # Arguments
///
/// * `val` - Reference to the `DfdlValue` to inspect.
///
/// # Returns
///
/// `true` for numeric zero (`0`, `-0.0`, `"0.00E+5"`, etc.); `false` for non-zero numbers,
/// `NaN`/`Infinity`, empty/malformed strings, and non-numeric `DfdlValue` variants.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
pub(crate) fn is_numeric_zero(val: &crate::infoset::DfdlValue) -> bool {
    use crate::infoset::DfdlValue;
    match val {
        // IEEE-754 equality treats both +0.0 and -0.0 as zero and NaN/Inf as non-zero.
        DfdlValue::Float(f) => *f == 0.0,
        DfdlValue::Double(d) => *d == 0.0,
        DfdlValue::Decimal(s) | DfdlValue::String(s) => {
            // Strip surrounding whitespace and an optional leading sign before checking the mantissa.
            let trimmed = s.trim();
            let unsigned = trimmed
                .strip_prefix('-')
                .or_else(|| trimmed.strip_prefix('+'))
                .unwrap_or(trimmed);
            // Only the mantissa determines whether the value is zero; any exponent still scales 0 to 0.
            let mantissa = unsigned.split(['E', 'e']).next().unwrap_or("");
            let mut saw_digit = false;
            let mut saw_dot = false;
            // Verify the mantissa consists strictly of `'0'` digits and at most one `'.'`.
            for b in mantissa.bytes() {
                if b == b'0' {
                    saw_digit = true;
                } else if b == b'.' && !saw_dot {
                    saw_dot = true;
                } else {
                    return false;
                }
            }
            // Reject bare `"."` or `""` which contain no `'0'` digit.
            saw_digit
        }
        // Exact integer comparisons across signed and unsigned infoset primitives.
        DfdlValue::Byte(b) => *b == 0,
        DfdlValue::Short(s) => *s == 0,
        DfdlValue::Int(i) => *i == 0,
        DfdlValue::Long(l) => *l == 0,
        DfdlValue::UnsignedByte(b) => *b == 0,
        DfdlValue::UnsignedShort(s) => *s == 0,
        DfdlValue::UnsignedInt(i) => *i == 0,
        DfdlValue::UnsignedLong(l) => *l == 0,
        // Non-numeric variants (Boolean, DateTime, HexBinary, etc.) are never numeric zero.
        _ => false,
    }
}

/// Formats a numeric `DfdlValue` according to DFDL §13.7 text number formatting rules.
///
/// Convenience entry point around `format_text_number_with_compiled` when no pre-compiled
/// `CompiledNumberPattern` is available, falling back to lenient on-demand parsing of `pattern`.
///
/// # Arguments
///
/// * `val` - Infoset numeric value to format.
/// * `pattern` - Optional raw `dfdl:textNumberPattern` string (`None` or `Some("")` uses pattern-less formatting).
/// * `decimal_sep` - Raw `dfdl:textStandardDecimalSeparator` property string.
/// * `grouping_sep` - Raw `dfdl:textStandardGroupingSeparator` property string.
/// * `exponent_rep` - Optional `dfdl:textStandardExponentRep` override (defaults to `"E"`).
/// * `rounding` - Explicit or pattern-derived rounding mode and optional increment.
///
/// # Returns
///
/// Formatted text representation ready for encoding into the output data stream.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
pub(crate) fn format_text_number(
    val: &crate::infoset::DfdlValue,
    pattern: Option<&str>,
    decimal_sep: &str,
    grouping_sep: &str,
    exponent_rep: Option<&str>,
    rounding: crate::kernel::shared::rounding::NumberRounding<'_>,
) -> String {
    format_text_number_with_compiled(
        val,
        pattern,
        None,
        decimal_sep,
        grouping_sep,
        exponent_rep,
        rounding,
    )
}

/// Formats a numeric `DfdlValue` using an optional pre-compiled `CompiledNumberPattern`.
///
/// Implements DFDL §13.7 / ICU DecimalFormat text number formatting across six structural modes:
///
/// 1. **Pattern-less fallback** (`compiled_pattern == None` and `pattern` absent/empty): formats
///    via `Display`, applies optional explicit `rounding.increment`, substitutes `decimal_sep`,
///    and rewrites the exponent marker using `exponent_rep`.
/// 2. **Significant-digit (`@`) patterns**: formats to `min_sig..=max_sig` significant digits,
///    either in scientific notation (when `E` is present) or decimal/grouped notation.
/// 3. **Scientific / engineering (`E`) patterns**: aligns the mantissa and exponent to fixed
///    (`min_int == max_int`) or stepped (`max_int > min_int`, e.g. engineering multiples of 3)
///    integer digit counts, or zero-integer mantissas (`.0#E0`), normalizing carries and zero exponents.
/// 4. **Virtual decimal (`V`) patterns**: rounds to `v_scale` fractional digits and concatenates
///    grouped integer digits and fractional digits without emitting a decimal separator.
/// 5. **Power-of-10 scaled (`P`) patterns**: shifts the decimal point left (`P...0`) or right
///    (`0...P`) before rounding and zero-padding without emitting a decimal separator.
/// 6. **Standard decimal/grouped patterns**: applies increment/fraction rounding, fractional
///    zero-trimming/padding, minimum integer zero-padding, grouping separators, and `decimal_sep`.
///
/// Finally, `apply_pattern_affixes_and_pad_compiled` attaches sign/affixes and `*<pad_char>` padding.
///
/// # Arguments
///
/// * `val` - Infoset numeric value to format.
/// * `pattern` - Optional raw `dfdl:textNumberPattern` string (ignored when `compiled_pattern` is `Some`).
/// * `compiled_pattern` - Optional pre-compiled `CompiledNumberPattern` from the schema IR.
/// * `decimal_sep` - Raw `dfdl:textStandardDecimalSeparator` property string.
/// * `grouping_sep` - Raw `dfdl:textStandardGroupingSeparator` property string.
/// * `exponent_rep` - Optional `dfdl:textStandardExponentRep` string (defaults to `"E"`).
/// * `rounding` - Rounding configuration (`NumberRounding::explicit`, `mode`, `increment`).
///
/// # Returns
///
/// Formatted text number string with decimal/grouping separators, exponent marker, affixes, and padding.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
/// - [Unicode LDML Numbers](https://unicode.org/reports/tr35/tr35-numbers.html)
pub(crate) fn format_text_number_with_compiled(
    val: &crate::infoset::DfdlValue,
    pattern: Option<&str>,
    compiled_pattern: Option<&crate::schema::semantic::CompiledNumberPattern>,
    decimal_sep: &str,
    grouping_sep: &str,
    exponent_rep: Option<&str>,
    rounding: crate::kernel::shared::rounding::NumberRounding<'_>,
) -> String {
    use crate::kernel::shared::rounding::{expand_exponent, pattern_increment, round_fraction, round_to_increment};
    use alloc::string::ToString;
    // Resolve effective unparse decimal separator (suppress "." if grouping_sep is ".", pick first alternative).
    let eff_dec_sep_owned = first_decimal_sep(effective_decimal_sep(decimal_sep, grouping_sep));
    let decimal_sep = eff_dec_sep_owned.as_ref();
    // Prefer pre-compiled pattern IR; treat empty pattern strings as absent.
    let compiled_cow = resolve_compiled_pattern(pattern.filter(|p| !p.is_empty()), compiled_pattern);
    let Some(c_pat) = compiled_cow.as_deref() else {
            // Pattern-less formatting path: rely on Display output, optional explicit rounding, and separator rewriting.
            let raw_fmt = alloc::format!("{}", val);
            let mut raw_owned: Option<String> = None;
            if rounding.explicit {
                if let Some(inc) = rounding.increment {
                    // Expand scientific notation into plain decimal digits before applying increment rounding.
                    let expanded = expand_exponent(raw_fmt.trim());
                    let exp_trim = expanded.trim();
                    let (is_neg, unsigned_raw) = if let Some(r) = exp_trim.strip_prefix('-') {
                        (true, r)
                    } else if let Some(r) = exp_trim.strip_prefix('+') {
                        (false, r)
                    } else {
                        (false, exp_trim)
                    };
                    let (raw_i, raw_f) = unsigned_raw.split_once('.').unwrap_or((unsigned_raw, ""));
                    // Guard against non-finite or non-numeric strings (e.g. NaN, INF, or huge unexpanded exponents).
                    if !raw_i.is_empty()
                        && raw_i.bytes().all(|b| b.is_ascii_digit())
                        && raw_f.bytes().all(|b| b.is_ascii_digit())
                    {
                        if let Some((ri, rf)) =
                            round_to_increment(raw_i, raw_f, inc, rounding.mode, is_neg)
                        {
                            // Strip insignificant trailing fractional zeros produced by the increment scale.
                            let rf_trim = rf.trim_end_matches('0');
                            let rounded_is_zero = ri == "0" && rf_trim.is_empty();
                            let orig_is_zero = raw_i.bytes().all(|b| b == b'0')
                                && raw_f.bytes().all(|b| b == b'0');
                            let is_ieee = matches!(
                                val,
                                crate::infoset::DfdlValue::Float(_)
                                    | crate::infoset::DfdlValue::Double(_)
                            );
                            // Preserve `-0` only when the original IEEE-754 float/double was already negative zero.
                            let keep_neg =
                                is_neg && (!rounded_is_zero || (is_ieee && orig_is_zero));
                            let sign = if keep_neg { "-" } else { "" };
                            let formatted = if rf_trim.is_empty() {
                                alloc::format!("{}{}", sign, ri)
                            } else {
                                alloc::format!("{}{}.{}", sign, ri, rf_trim)
                            };
                            raw_owned = Some(formatted);
                        }
                    }
                }
            }
            let raw = raw_owned.as_deref().unwrap_or(raw_fmt.as_str()).trim();
            // Strip any redundant leading `+` and split mantissa from optional exponent.
            let unsigned = raw.strip_prefix('+').unwrap_or(raw);
            let (mant, exp_opt) = if let Some((m, e)) = unsigned.split_once(['E', 'e']) {
                (m, Some(e))
            } else {
                (unsigned, None)
            };
            // Replace the canonical '.' decimal point with the effective DFDL decimal separator.
            let mant_sep = if !decimal_sep.is_empty() && decimal_sep != "." && mant.contains('.') {
                mant.replace('.', decimal_sep)
            } else {
                String::from(mant)
            };
            if let Some(exp_tail) = exp_opt {
                let rep = exponent_rep.unwrap_or("E");
                // When exponent_rep is empty (""), insert an explicit '+' before unsigned exponents so mantissa and exponent remain unambiguous.
                if rep.is_empty() && !exp_tail.starts_with(['+', '-']) {
                    return alloc::format!("{}+{}", mant_sep, exp_tail);
                }
                return alloc::format!("{}{}{}", mant_sep, rep, exp_tail);
            }
            return mant_sep;
    };

    // Expand any E-notation from Display into plain digits so all pattern branches work on canonical decimal strings.
    let raw_val_str = expand_exponent(&alloc::format!("{}", val));
    let raw_trimmed = raw_val_str.trim();
    let (is_negative, unsigned_str) = if let Some(stripped) = raw_trimmed.strip_prefix('-') {
        (true, stripped)
    } else if let Some(stripped) = raw_trimmed.strip_prefix('+') {
        (false, stripped)
    } else {
        (false, raw_trimmed)
    };

    // Record whether the unrounded input magnitude was exact zero (needed for IEEE-754 `-0.0` sign preservation).
    let (orig_int_part, orig_frac_part) = match unsigned_str.split_once('.') {
        Some((i, f)) => (i, f),
        None => (unsigned_str, ""),
    };
    let orig_is_zero =
        orig_int_part.bytes().all(|b| b == b'0') && orig_frac_part.bytes().all(|b| b == b'0');

    // Subpattern selection per DFDL §13.7.1 / ICU DecimalFormat:
    // Positive subpattern supplies the numeric body; negative subpattern (when non-empty)
    // supplies only its prefix, suffix, and optional pad position.
    let body = c_pat.positive.body.as_str();
    // Apply `%` (10^2) or `‰` (10^3) scaling before splitting integer and fractional digits.
    let scale_pow10 = c_pat.scale_pow10;
    let scaled_unsigned_owned = if scale_pow10 > 0 {
        Some(scale_decimal_str_pow10(unsigned_str, scale_pow10))
    } else {
        None
    };
    let effective_unsigned = scaled_unsigned_owned.as_deref().unwrap_or(unsigned_str);
    let (raw_int_part, raw_frac_part) = match effective_unsigned.split_once('.') {
        Some((i, f)) => (i, f),
        None => (effective_unsigned, ""),
    };
    // Normalize integer leading zeros to a single "0" when empty.
    let trimmed_int = raw_int_part.trim_start_matches('0');
    let mut int_part = if trimmed_int.is_empty() {
        String::from("0")
    } else {
        trimmed_int.to_string()
    };
    let mut frac_part = raw_frac_part.to_string();

    // Dispatch to the pattern body mode indicated by the positive subpattern.
    let formatted_body = if body.contains('@') {
        // Branch 1: Significant-digit pattern (`@` / `#`, optionally followed by `E` exponent).
        let (mant_pat, exp_pat_opt) = body.split_once('E').unwrap_or((body, ""));
        // `@` sets the minimum required significant digits (at least 1); `@` + `#` sets the maximum.
        let min_sig = mant_pat.chars().filter(|&c| c == '@').count().max(1);
        let max_sig = mant_pat
            .chars()
            .filter(|&c| c == '@' || c == '#')
            .count()
            .max(min_sig);
        // Apply explicit rounding increment before counting significant digits if configured.
        if rounding.explicit {
            if let Some(inc) = rounding.increment {
                if let Some((i, f)) =
                    round_to_increment(&int_part, &frac_part, inc, rounding.mode, is_negative)
                {
                    int_part = i;
                    frac_part = f;
                }
            }
        }
        // Concatenate integer and fractional digits to locate the first non-zero significant digit.
        let all_digits = alloc::format!("{}{}", int_part, frac_part);
        let first_nz = all_digits.bytes().position(|b| b != b'0');
        match first_nz {
            None => {
                // Zero value: emit `0` followed by `min_sig - 1` fractional zeros and optional `E+0` tail.
                let mut zero_body = String::from("0");
                if min_sig > 1 {
                    zero_body.push_str(decimal_sep);
                    for _ in 0..min_sig.saturating_sub(1) {
                        zero_body.push('0');
                    }
                }
                if !exp_pat_opt.is_empty() || body.contains('E') {
                    let exp_rep_str = exponent_rep.unwrap_or("E");
                    // Empty exponent_rep requires an explicit '+' sign to separate mantissa from exponent.
                    let show_plus = exp_pat_opt.starts_with('+') || exp_rep_str.is_empty();
                    let min_exp_digits = exp_pat_opt.chars().filter(|c| *c == '0').count().max(1);
                    zero_body.push_str(exp_rep_str);
                    if show_plus {
                        zero_body.push('+');
                    }
                    for _ in 0..min_exp_digits {
                        zero_body.push('0');
                    }
                }
                zero_body
            }
            Some(lead) => {
                // Compute scientific exponent relative to the decimal point after `int_part`.
                let mut raw_exp = (int_part.len() as i64)
                    .saturating_sub(lead as i64)
                    .saturating_sub(1);
                let sig = all_digits.get(lead..).unwrap_or("");
                // Take up to `max_sig` significant digits (right-padding with '0' if shorter) and round against the remainder.
                let mut sig_head: String = sig.chars().take(max_sig).collect();
                while sig_head.len() < max_sig {
                    sig_head.push('0');
                }
                let mut sig_tail: String = sig.chars().skip(max_sig).collect();
                round_fraction(&mut sig_head, &mut sig_tail, 0, rounding.mode, is_negative);
                // If rounding 999... carried an extra leading '1', drop the trailing '0' and increment the exponent.
                if sig_head.len() > max_sig {
                    sig_head.pop();
                    raw_exp = raw_exp.saturating_add(1);
                }
                // Trim optional trailing zeros down to `min_sig`, or pad up to `min_sig`.
                while sig_head.len() > min_sig && sig_head.ends_with('0') {
                    sig_head.pop();
                }
                while sig_head.len() < min_sig {
                    sig_head.push('0');
                }
                if body.contains('E') {
                    // Scientific significant-digit output: `d.dddE±exp` (first digit before decimal point).
                    let exp_rep_str = exponent_rep.unwrap_or("E");
                    let show_plus = exp_pat_opt.starts_with('+') || exp_rep_str.is_empty();
                    let min_exp_digits = exp_pat_opt.chars().filter(|c| *c == '0').count().max(1);
                    let mut out = String::from(sig_head.get(..1).unwrap_or("0"));
                    let rest = sig_head.get(1..).unwrap_or("");
                    if !rest.is_empty() {
                        out.push_str(decimal_sep);
                        out.push_str(rest);
                    }
                    let exp_sign = if raw_exp < 0 {
                        "-"
                    } else if show_plus {
                        "+"
                    } else {
                        ""
                    };
                    alloc::format!(
                        "{}{}{}{:0>width$}",
                        out,
                        exp_rep_str,
                        exp_sign,
                        raw_exp.abs(),
                        width = min_exp_digits
                    )
                } else if raw_exp < 0 {
                    // Non-scientific significant-digit output with magnitude < 1: `0.<zeros><sig_head>`.
                    let zeros = raw_exp.abs().saturating_sub(1) as usize;
                    let mut out = String::from("0");
                    out.push_str(decimal_sep);
                    for _ in 0..zeros {
                        out.push('0');
                    }
                    out.push_str(&sig_head);
                    out
                } else {
                    // Non-scientific significant-digit output with magnitude >= 1: place decimal point at `raw_exp + 1`.
                    let int_count = (raw_exp as usize).saturating_add(1);
                    if int_count >= sig_head.len() {
                        // All significant digits lie in the integer part; right-pad remaining integer positions with '0'.
                        let mut full_int = sig_head;
                        for _ in 0..int_count.saturating_sub(full_int.len()) {
                            full_int.push('0');
                        }
                        format_grouped_integer(full_int, body, grouping_sep)
                    } else {
                        // Split significant digits into grouped integer prefix and fractional suffix.
                        let (hi, lo) = sig_head.split_at(int_count);
                        let grouped = format_grouped_integer(hi.to_string(), body, grouping_sep);
                        alloc::format!("{}{}{}", grouped, decimal_sep, lo)
                    }
                }
            }
        }
    } else if let Some(e_idx) = body.find('E') {
        // Branch 2: Explicit mantissa/exponent scientific or engineering pattern (`...E...`).
        let mantissa_pat = body.get(..e_idx).unwrap_or("");
        let exp_pat = body.get(e_idx.saturating_add(1)..).unwrap_or("");
        let exp_rep_str = exponent_rep.unwrap_or("E");
        let show_plus = exp_pat.starts_with('+') || exp_rep_str.is_empty();
        let min_exp_digits = exp_pat.chars().filter(|c| *c == '0').count().max(1);

        // Extract integer and fractional digit counts from the mantissa subpattern.
        let (mantissa_int_pat, mantissa_frac_pat) = match mantissa_pat.split_once('.') {
            Some((i, f)) => (i, Some(f)),
            None => (mantissa_pat, None),
        };
        let int_digits_min = mantissa_int_pat.chars().filter(char::is_ascii_digit).count();
        let raw_max_int = mantissa_int_pat
            .chars()
            .filter(|c| c.is_ascii_digit() || *c == '#')
            .count();
        let min_frac = mantissa_frac_pat
            .map(|f| f.chars().filter(char::is_ascii_digit).count())
            .unwrap_or(0);
        let max_frac = mantissa_frac_pat
            .map(|f| f.chars().filter(|c| c.is_ascii_digit() || *c == '#').count())
            .unwrap_or(0);
        // Patterns like `.0#E0` have no integer digit slots and keep 0 integer digits in the mantissa.
        let allow_zero_int_sci =
            int_digits_min == 0 && raw_max_int == 0 && (min_frac > 0 || max_frac > 0);
        let min_int = if allow_zero_int_sci {
            0
        } else {
            int_digits_min.max(1)
        };
        let max_int = if allow_zero_int_sci {
            0
        } else {
            raw_max_int.max(min_int)
        };

        // Zero-mantissa integer width: omit leading '0' only when `.0...E0` has mandatory fractional digits.
        let zero_int_digits = if allow_zero_int_sci {
            if min_frac > 0 { 0 } else { 1 }
        } else {
            min_int
        };

        // Fast path when the scaled input value is exact zero.
        if int_part.chars().all(|c| c == '0') && frac_part.chars().all(|c| c == '0') {
            let frac_str = if min_frac > 0 {
                let mut f = String::with_capacity(min_frac.saturating_add(decimal_sep.len()));
                f.push_str(decimal_sep);
                for _ in 0..min_frac {
                    f.push('0');
                }
                f
            } else if mantissa_frac_pat == Some("") {
                // Trailing dot in pattern (e.g. `0.E0`) forces emitting the decimal separator even with no frac digits.
                String::from(decimal_sep)
            } else {
                String::new()
            };
            let plus_str = if show_plus { "+" } else { "" };
            let mut exp_str = String::with_capacity(min_exp_digits.saturating_add(exp_rep_str.len()).saturating_add(1));
            exp_str.push_str(exp_rep_str);
            exp_str.push_str(plus_str);
            for _ in 0..min_exp_digits {
                exp_str.push('0');
            }
            alloc::format!("{}{}{}", "0".repeat(zero_int_digits), frac_str, exp_str)
        } else {
            // Locate the first non-zero digit across `int_part` and `frac_part`.
            let all_digits = alloc::format!("{}{}", int_part, frac_part);
            let lead = all_digits.bytes().take_while(|b| *b == b'0').count();
            let sig = all_digits.get(lead..).unwrap_or("");

            // Decimal exponent of the first significant digit (negative for values < 1).
            let raw_exp = (int_part.len() as i64).saturating_sub(lead as i64).saturating_sub(1);
            // Determine mantissa integer digit count and corresponding exponent per ICU/DFDL rules:
            // - zero-int (`.0#E0`): 0 integer digits, exponent = raw_exp + 1
            // - engineering (`max_int > min_int`, e.g. `##0.0E0`): exponent is multiple of `max_int`
            // - fixed integer width: `min_int` digits before decimal point
            let (mut effective_exp, num_int_digits) = if allow_zero_int_sci {
                (raw_exp.saturating_add(1), 0)
            } else if max_int > min_int {
                let step = max_int as i64;
                let rem = raw_exp.rem_euclid(step);
                (raw_exp.saturating_sub(rem), (1i64.saturating_add(rem)) as usize)
            } else {
                (raw_exp.saturating_sub((min_int as i64).saturating_sub(1)), min_int)
            };

            // Partition significant digits into mantissa integer (`m_int`) and fraction (`m_frac`).
            let mut m_int: String = sig.chars().take(num_int_digits).collect();
            while m_int.len() < num_int_digits {
                m_int.push('0');
            }
            let mut m_frac: String = sig.chars().skip(num_int_digits).collect();

            // Resolve rounding increment (explicit property overrides pattern-implied increment).
            let increment = if rounding.explicit {
                rounding.increment.map(String::from)
            } else {
                pattern_increment(mantissa_int_pat, mantissa_frac_pat.unwrap_or(""))
            };
            let applied_inc = if let Some((i, f)) = increment
                .as_deref()
                .and_then(|inc| round_to_increment(&m_int, &m_frac, inc, rounding.mode, is_negative))
            {
                m_int = i;
                m_frac = f;
                // round_to_increment normalizes an empty integer part to "0"; when max_int == 0
                // (e.g. ".05E0"), clear "0" so only a genuine carry (e.g. "1") enters the shift loop.
                if allow_zero_int_sci && m_int == "0" {
                    m_int.clear();
                }
                true
            } else {
                false
            };
            // Always enforce `max_frac` precision if no increment ran or if increment left excess digits.
            if !applied_inc || m_frac.len() > max_frac {
                round_fraction(&mut m_int, &mut m_frac, max_frac, rounding.mode, is_negative);
            }
            // Rounding carried past max_int digits: shift excess digits back into mantissa fraction.
            while m_int.len() > max_int {
                let shift = if max_int == 0 {
                    m_int.len()
                } else if max_int > min_int {
                    max_int
                } else {
                    m_int.len().saturating_sub(max_int)
                };
                effective_exp = effective_exp.saturating_add(shift as i64);
                let split_at = m_int.len().saturating_sub(shift);
                let mut new_frac = String::from(m_int.get(split_at..).unwrap_or(""));
                new_frac.push_str(&m_frac);
                m_int = String::from(m_int.get(..split_at).unwrap_or(""));
                m_frac = new_frac;
                round_fraction(&mut m_int, &mut m_frac, max_frac, rounding.mode, is_negative);
            }
            // Pad fixed-width integer mantissa with leading zeros if rounding/splitting shrank it.
            if max_int == min_int {
                while m_int.len() < min_int {
                    m_int.insert(0, '0');
                }
            }

            // Trim trailing fractional zeros down to `min_frac`, or pad up to `min_frac`.
            let mut rounded_frac = m_frac;
            while rounded_frac.len() > min_frac && rounded_frac.ends_with('0') {
                rounded_frac.pop();
            }
            while rounded_frac.len() < min_frac {
                rounded_frac.push('0');
            }

            // P0-9: If mantissa rounding in scientific notation yields all zeros, reset exponent to 0.
            if m_int.chars().all(|c| c == '0') && rounded_frac.chars().all(|c| c == '0') {
                effective_exp = 0;
                m_int = "0".repeat(zero_int_digits);
            }

            // Format fractional segment (including trailing decimal separator when pattern ends with `.`).
            let final_frac_str = if !rounded_frac.is_empty() {
                alloc::format!("{}{}", decimal_sep, rounded_frac)
            } else if mantissa_frac_pat == Some("") {
                String::from(decimal_sep)
            } else {
                String::new()
            };

            let exp_sign = if effective_exp < 0 {
                "-"
            } else if show_plus {
                "+"
            } else {
                ""
            };
            let exp_val_abs = effective_exp.abs();
            let exp_str = alloc::format!("{}{}{:0>width$}", exp_rep_str, exp_sign, exp_val_abs, width = min_exp_digits);

            alloc::format!("{}{}{}", m_int, final_frac_str, exp_str)
        }
    } else if let Some(v_idx) = body.find('V') {
        // Branch 3: Virtual decimal point pattern (`V` implies the decimal position without emitting a separator).
        let before_v = body.get(..v_idx).unwrap_or("");
        let after_v = body.get(v_idx.saturating_add(1)..).unwrap_or("");
        // Count the implied fractional digit slots immediately following `V`.
        let v_scale = after_v
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '#')
            .count();
        let min_int_v = before_v.chars().filter(char::is_ascii_digit).count();

        // Apply rounding increment first, then round/pad fractional digits to exact `v_scale` width.
        let v_inc = if rounding.explicit {
            rounding.increment.map(String::from)
        } else {
            pattern_increment(before_v, after_v)
        };
        if let Some(inc) = v_inc.as_deref() {
            if let Some((i, f)) =
                round_to_increment(&int_part, &frac_part, inc, rounding.mode, is_negative)
            {
                int_part = i;
                frac_part = f;
            }
        }
        round_fraction(&mut int_part, &mut frac_part, v_scale, rounding.mode, is_negative);
        while frac_part.len() < v_scale {
            frac_part.push('0');
        }
        let frac_out = frac_part.get(..v_scale).unwrap_or(&frac_part);
        while int_part.len() < min_int_v {
            int_part.insert(0, '0');
        }
        // Omit leading integer "0" when `before_v` requires zero integer digits (e.g. `V00`).
        let int_out = if min_int_v == 0 && int_part == "0" {
            String::new()
        } else {
            format_grouped_integer(int_part, before_v, grouping_sep)
        };
        // Never emit an empty string if both `int_out` and `frac_out` collapsed to empty.
        let combined = alloc::format!("{}{}", int_out, frac_out);
        if combined.is_empty() {
            String::from("0")
        } else {
            combined
        }
    } else if body.starts_with('P') || body.ends_with('P') {
        // Branch 4: Power-of-10 scaling pattern (`P...0` multiplies by 10^k; `0...P` divides by 10^k).
        let p_left = body.chars().take_while(|c| *c == 'P').count();
        let p_right = body.chars().rev().take_while(|c| *c == 'P').count();
        // Translate pattern-implied increment across the `P` zero placeholders when rounding is pattern-based.
        let p_inc = if rounding.explicit {
            rounding.increment.map(String::from)
        } else if p_left > 0 {
            let zeros = "0".repeat(p_left);
            let after_p = body.get(p_left..).unwrap_or("");
            pattern_increment("", &alloc::format!("{}{}", zeros, after_p))
        } else {
            let zeros = "0".repeat(p_right);
            let before_p = body.get(..body.len().saturating_sub(p_right)).unwrap_or("");
            pattern_increment(&alloc::format!("{}{}", before_p, zeros), "")
        };
        if let Some(inc) = p_inc.as_deref() {
            if let Some((i, f)) =
                round_to_increment(&int_part, &frac_part, inc, rounding.mode, is_negative)
            {
                int_part = i;
                frac_part = f;
            }
        }
        let min_digits = body.chars().filter(char::is_ascii_digit).count().max(1);
        let digit_slots = body
            .chars()
            .filter(|c| c.is_ascii_digit() || *c == '#')
            .count();
        if p_left > 0 {
            // Leading `P`: shift decimal point right by `p_left` places, then round to `digit_slots` fractional digits.
            let scaled = scale_decimal_str_pow10(
                &alloc::format!("{}.{}", int_part, frac_part),
                p_left as i32,
            );
            let (mut s_int, mut s_frac) = match scaled.split_once('.') {
                Some((i, f)) => (i.to_string(), f.to_string()),
                None => (scaled, String::new()),
            };
            round_fraction(&mut s_int, &mut s_frac, digit_slots, rounding.mode, is_negative);
            while s_frac.len() > min_digits && s_frac.ends_with('0') {
                s_frac.pop();
            }
            while s_frac.len() < min_digits {
                s_frac.push('0');
            }
            // If rounding carried into `s_int` (non-zero integer overflow above P positions), prepend `s_int`.
            if s_int != "0" {
                alloc::format!("{}{}", s_int, s_frac)
            } else {
                s_frac
            }
        } else {
            // Trailing `P`: shift `p_right` least-significant integer digits into the discarded fraction and round to integer.
            let (mut p_int, mut p_frac) = if int_part.len() >= p_right {
                let keep = int_part.len().saturating_sub(p_right);
                let mut pf = String::from(int_part.get(keep..).unwrap_or(""));
                pf.push_str(&frac_part);
                (String::from(int_part.get(..keep).unwrap_or("")), pf)
            } else {
                let mut pf = "0".repeat(p_right.saturating_sub(int_part.len()));
                pf.push_str(&int_part);
                pf.push_str(&frac_part);
                (String::from("0"), pf)
            };
            round_fraction(&mut p_int, &mut p_frac, 0, rounding.mode, is_negative);
            let trimmed_lead = p_int.trim_start_matches('0').to_string();
            let mut digits = if trimmed_lead.is_empty() {
                String::from("0")
            } else {
                trimmed_lead
            };
            // Left-pad with zeros to satisfy `min_digits` (e.g. `00PP`).
            while digits.len() < min_digits {
                digits.insert(0, '0');
            }
            digits
        }
    } else {
        // Branch 5: Standard fixed/grouped decimal pattern (`0`, `#`, `,`, `.`).
        let (int_pat, frac_pat) = match body.split_once('.') {
            Some((i, f)) => (i, Some(f)),
            None => (body, None),
        };
        let int_digits_min = int_pat.chars().filter(char::is_ascii_digit).count();
        let min_frac = frac_pat
            .map(|f| f.chars().filter(char::is_ascii_digit).count())
            .unwrap_or(0);
        // Only suppress the leading integer '0' when pattern has zero required integer digits and >= 1 required frac digit (e.g. `.00`).
        let min_int = if int_digits_min == 0 && min_frac > 0 {
            0
        } else {
            int_digits_min.max(1)
        };
        let max_frac = frac_pat
            .map(|f| f.chars().filter(|c| *c == '#' || c.is_ascii_digit()).count())
            .unwrap_or(0);

        // Apply increment rounding (explicit or pattern-derived) before clamping to `max_frac`.
        let increment = if rounding.explicit {
            rounding.increment.map(String::from)
        } else {
            pattern_increment(int_pat, frac_pat.unwrap_or(""))
        };
        let applied_inc = if let Some((i, f)) = increment
            .as_deref()
            .and_then(|inc| round_to_increment(&int_part, &frac_part, inc, rounding.mode, is_negative))
        {
            int_part = i;
            frac_part = f;
            true
        } else {
            false
        };
        if !applied_inc || frac_part.len() > max_frac {
            round_fraction(&mut int_part, &mut frac_part, max_frac, rounding.mode, is_negative);
        }
        // Adjust fractional digit count to `[min_frac, max_frac]`, or clear when no fraction slots exist.
        if max_frac > 0 {
            while frac_part.len() > min_frac && frac_part.ends_with('0') {
                frac_part.pop();
            }
            while frac_part.len() < min_frac {
                frac_part.push('0');
            }
        } else {
            frac_part.clear();
        }

        // Left-pad integer digits to `min_int`, suppressing "0" when `min_int == 0`.
        while int_part.len() < min_int {
            int_part.insert(0, '0');
        }
        let int_out = if min_int == 0 && int_part == "0" {
            String::new()
        } else {
            int_part
        };

        // Insert grouping separators across the integer part when `,` is present in `int_pat`.
        let grouped_int = if int_out.is_empty() {
            String::new()
        } else {
            format_grouped_integer(int_out, int_pat, grouping_sep)
        };

        // Combine grouped integer and fractional parts with `decimal_sep` (preserving trailing dot patterns like `0.`).
        if !frac_part.is_empty() {
            alloc::format!("{}{}{}", grouped_int, decimal_sep, frac_part)
        } else if frac_pat == Some("") {
            alloc::format!("{}{}", grouped_int, decimal_sep)
        } else {
            grouped_int
        }
    };

    // Inspect only the mantissa (ignoring any `E0` exponent) to determine if the formatted magnitude is zero.
    let mant_body = if body.contains('E') {
        let exp_rep_str = exponent_rep.unwrap_or("E");
        if !exp_rep_str.is_empty() {
            formatted_body
                .rsplit_once(exp_rep_str)
                .map_or(formatted_body.as_str(), |(m, _)| m)
        } else {
            formatted_body
                .rsplit_once(['+', '-'])
                .map_or(formatted_body.as_str(), |(m, _)| m)
        }
    } else {
        formatted_body.as_str()
    };
    let body_is_zero = mant_body.bytes().any(|b| b == b'0')
        && mant_body
            .bytes()
            .all(|b| !b.is_ascii_digit() || b == b'0');
    let is_ieee_float = matches!(
        val,
        crate::infoset::DfdlValue::Float(_) | crate::infoset::DfdlValue::Double(_)
    );
    // Keep the negative sign/subpattern only if the formatted magnitude is non-zero or the input was IEEE-754 `-0.0`.
    let eff_negative = is_negative && (!body_is_zero || (is_ieee_float && orig_is_zero));
    apply_pattern_affixes_and_pad_compiled(&formatted_body, eff_negative, c_pat)
}

/// Applies positive/negative subpattern affixes, `+` sign substitution, and `*<pad_char>` padding
/// to an already formatted numeric or special (`Infinity`/`NaN`) body string using pre-compiled pattern IR.
///
/// Subpattern resolution follows DFDL §13.6.1 and ICU DecimalFormat rules:
/// - Positive values use `c_pat.positive` affixes and pad configuration.
/// - Negative values with an explicit negative subpattern (`c_pat.negative == Some(...)`) use the
///   negative subpattern's prefix, suffix, and pad position, while still taking the pad character
///   from `c_pat.positive`.
/// - Negative values without a negative subpattern replace any unquoted `+` in the positive affixes
///   with `-` (`clean_negate_plus`); if no `+` exists, a leading `-` is prepended before the prefix.
/// - Padding expands the formatted string up to `positive.body_target_len` plus positive affix
///   character lengths, inserting `pad_ch` at the active `PatternPadPos`.
///
/// # Arguments
///
/// * `formatted_body` - Formatted numeric mantissa/exponent string (or special token such as `"Infinity"`).
/// * `eff_negative` - Effective sign flag after rounding and IEEE-754 `-0.0` preservation.
/// * `c_pat` - Pre-compiled `CompiledNumberPattern` providing positive/negative affixes and padding metadata.
///
/// # Returns
///
/// Complete text number string with sign, affixes, and optional padding applied.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
/// - [Unicode LDML Numbers](https://unicode.org/reports/tr35/tr35-numbers.html)
pub(crate) fn apply_pattern_affixes_and_pad_compiled(
    formatted_body: &str,
    eff_negative: bool,
    c_pat: &crate::schema::semantic::CompiledNumberPattern,
) -> String {
    let pos = &c_pat.positive;
    // Select `(prefix, suffix, pad_info, is_explicit_neg)` based on effective sign and subpattern presence.
    let (prefix, suffix, pad_info, is_explicit_neg) = if eff_negative {
        if let Some(neg) = c_pat.negative.as_ref() {
            // DFDL §13.6: Negative subpattern supplies pad position only; pad character comes from positive subpattern.
            let eff_pad = pos.pad.map(|(ch, p)| (ch, neg.pad.map_or(p, |(_, np)| np)));
            (neg.prefix.clean.as_str(), neg.suffix.clean.as_str(), eff_pad, true)
        } else {
            // Without an explicit negative subpattern, replace unquoted '+' in affixes with '-'; otherwise prepend '-'.
            let has_plus = pos.prefix.has_unquoted_plus || pos.suffix.has_unquoted_plus;
            if has_plus {
                (
                    pos.prefix.clean_negate_plus.as_str(),
                    pos.suffix.clean_negate_plus.as_str(),
                    pos.pad,
                    true,
                )
            } else {
                (pos.prefix.clean.as_str(), pos.suffix.clean.as_str(), pos.pad, false)
            }
        }
    } else {
        (pos.prefix.clean.as_str(), pos.suffix.clean.as_str(), pos.pad, false)
    };
    // Emit a leading "-" only when negative and not already represented by an affix or negated '+'.
    let neg_sign = if eff_negative && !is_explicit_neg { "-" } else { "" };
    if let Some((pad_ch, pad_pos)) = pad_info {
        // Compute target width from the positive subpattern (in Unicode scalar values) and compare to current width.
        let target_width = pos
            .prefix
            .clean
            .chars()
            .count()
            .saturating_add(pos.body_target_len)
            .saturating_add(pos.suffix.clean.chars().count());
        let cur_width = neg_sign
            .chars()
            .count()
            .saturating_add(prefix.chars().count())
            .saturating_add(formatted_body.chars().count())
            .saturating_add(suffix.chars().count());
        if cur_width < target_width {
            let pad_count = target_width.saturating_sub(cur_width);
            let mut pad_str = String::with_capacity(pad_count.saturating_mul(pad_ch.len_utf8()));
            for _ in 0..pad_count {
                pad_str.push(pad_ch);
            }
            // Place padding at the exact slot specified by `*<pad_char>` in the active subpattern.
            return match pad_pos {
                PatternPadPos::BeforePrefix => {
                    alloc::format!("{}{}{}{}{}", pad_str, neg_sign, prefix, formatted_body, suffix)
                }
                PatternPadPos::AfterPrefix => {
                    alloc::format!("{}{}{}{}{}", neg_sign, prefix, pad_str, formatted_body, suffix)
                }
                PatternPadPos::BeforeSuffix => {
                    alloc::format!("{}{}{}{}{}", neg_sign, prefix, formatted_body, pad_str, suffix)
                }
                PatternPadPos::AfterSuffix => {
                    alloc::format!("{}{}{}{}{}", neg_sign, prefix, formatted_body, suffix, pad_str)
                }
            };
        }
    }
    alloc::format!("{}{}{}{}", neg_sign, prefix, formatted_body, suffix)
}

