//! Pest-based parser, validator, and diagnostics for ICU `textNumberPattern` (DFDL §13.6.1–§13.6.2).

extern crate alloc;

use alloc::string::String;

use pest::Parser;

pub use dfdl_sir::common::{
    pattern_increment, CompiledAffix, CompiledNumberPattern, CompiledNumberSubpattern,
    CompiledZonedPattern, NumberBodyKind, PatternPadPos,
};
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};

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
mod pest_grammar {
    #![allow(missing_docs)]
    use pest_derive::Parser;

    /// Pest parser generated from `number_pattern.pest`.
    #[derive(Parser)]
    #[grammar = "shared/numbers/pattern_compile/number_pattern.pest"]
    pub(super) struct NumberPatternPestParser;
}

use pest_grammar::{NumberPatternPestParser, Rule};

/// Parses and compiles a zoned pattern using `Rule::zoned_pattern`.
#[must_use]
pub fn compile_zoned_pattern_optional(pat: &str) -> Option<CompiledZonedPattern> {
    const MAX_PEST_INPUT_BYTES: usize = 65_536;
    if pat.len() > MAX_PEST_INPUT_BYTES {
        return None;
    }
    dfdl_core::util::init_pest_call_limit();
    let mut pairs = NumberPatternPestParser::parse(Rule::zoned_pattern, pat).ok()?;
    let root = pairs.next()?;
    Some(zoned_from_pest_pair(root))
}

/// Builds a `CompiledZonedPattern` from a validated `Rule::zoned_pattern` Pest AST node.
fn zoned_from_pest_pair(root: pest::iterators::Pair<'_, Rule>) -> CompiledZonedPattern {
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
                            digit_slots = p_hashes_len
                                .saturating_add(p_digits_str.len())
                                .max(req_digits);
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

    CompiledZonedPattern {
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

/// Assembles a `CompiledNumberPattern` from compiled subpatterns and body metrics.
fn from_subpatterns(
    pat: &str,
    positive: CompiledNumberSubpattern,
    negative: Option<CompiledNumberSubpattern>,
    scale_pow10: i32,
    metrics: BodyMetrics,
) -> CompiledNumberPattern {
    let pos_ws = positive.prefix.has_whitespace || positive.suffix.has_whitespace;
    let neg_ws = negative
        .as_ref()
        .is_some_and(|n| n.prefix.has_whitespace || n.suffix.has_whitespace);
    let any_affix_has_whitespace = pos_ws || neg_ws;
    let any_subpat_allows_ws = positive.pad.is_some()
        || pos_ws
        || negative.as_ref().is_some_and(|n| n.pad.is_some() || neg_ws);

    CompiledNumberPattern {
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
        zoned: compile_zoned_pattern_optional(pat),
    }
}

/// Parses, validates, and compiles a `textNumberPattern` at schema compile time (DFDL §13.6.1 / §13.6.2).
pub fn compile_and_validate_number_pattern(
    pat: &str,
    is_zoned: bool,
    decimal_sep_explicit: bool,
    grouping_sep_explicit: bool,
) -> DFDLResult<CompiledNumberPattern> {
    compile_inner(
        pat,
        is_zoned,
        decimal_sep_explicit,
        grouping_sep_explicit,
        true,
    )
}

/// Parses a `textNumberPattern` leniently without rejecting non-strict unit test inputs.
#[must_use]
pub fn parse_number_pattern_lenient(pat: &str) -> CompiledNumberPattern {
    compile_inner(pat, false, true, true, false).unwrap_or_else(|_| compile_fallback(pat))
}

/// Best-effort fallback compiler used only by `parse_number_pattern_lenient`.
fn compile_fallback(pat: &str) -> CompiledNumberPattern {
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
            v_scale: after_v
                .chars()
                .take_while(|c| matches!(c, '0'..='9' | '#'))
                .count(),
        }
    } else if pos_sub.body.contains('P') {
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
        let exp = pos_sub.body.split_once('E').map(|(_, e)| e);
        NumberBodyKind::SignificantDigits {
            has_exp: exp.is_some(),
            exp_requires_plus: exp.is_some_and(|e| e.starts_with('+')),
        }
    } else {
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
    from_subpatterns(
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

/// Core compilation and validation routine for ICU `textNumberPattern`.
fn compile_inner(
    pat: &str,
    is_zoned: bool,
    decimal_sep_explicit: bool,
    grouping_sep_explicit: bool,
    validate: bool,
) -> DFDLResult<CompiledNumberPattern> {
    const MAX_PEST_INPUT_BYTES: usize = 65_536;
    if pat.len() > MAX_PEST_INPUT_BYTES {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit: dfdl:textNumberPattern exceeds 65536 bytes",
        ));
    }
    dfdl_core::util::init_pest_call_limit();
    let Ok(mut pairs) = NumberPatternPestParser::parse(Rule::strict_pattern, pat) else {
        return if validate {
            Err(diagnose_invalid_pattern(pat, is_zoned))
        } else {
            Ok(compile_fallback(pat))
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
    let any_grouping =
        pos_info.has_grouping || neg_info_opt.as_ref().is_some_and(|n| n.has_grouping);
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
            )
            .with_sde_kind(dfdl_core::SdeKind::MissingRequiredProperty));
        }
        if is_zoned && NumberPatternPestParser::parse(Rule::zoned_pattern, pat).is_err() {
            let has_decimal = matches!(
                pos_info.kind,
                NumberBodyKind::Standard {
                    has_decimal: true,
                    ..
                }
            );
            let has_unquoted_e = tokenize_diag(pat).iter().any(|(_, toks)| {
                toks.iter()
                    .any(|t| matches!(t, DiagToken::Unquoted { ch: 'e', .. }))
            });
            let both_plus = positive.prefix.has_unquoted_plus && positive.suffix.has_unquoted_plus;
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
                )
                .with_sde_kind(dfdl_core::SdeKind::InvalidZonedProperty));
            }
        }
        if any_grouping && !grouping_sep_explicit {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Property textStandardGroupingSeparator is not defined",
            )
            .with_sde_kind(dfdl_core::SdeKind::MissingRequiredProperty));
        }
    }

    Ok(from_subpatterns(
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
