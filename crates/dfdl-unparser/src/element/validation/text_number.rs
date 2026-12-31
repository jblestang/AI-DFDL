//! Text-number rounding and pattern precision validation for unparsing.

use super::*;

/// Validates `dfdl:textNumberRoundingMode="roundUnnecessary"` using lowered SIR `TextFormatPlan` fields.
///
/// Extracts text-number formatting and rounding properties from `term.text_format(schema)` and
/// delegates to `validate_text_number_rounding_core`. Elements without an attached
/// `TextFormatPlan` (for example, binary-only or non-numeric terms) pass unconditionally.
///
/// # Arguments
///
/// - `schema`: Compiled semantic schema containing shared `TextFormatPlan` definitions.
/// - `term`: Semantic term currently being unparsed.
/// - `val`: Scalar infoset value about to be formatted into text.
///
/// # Returns
///
/// `Ok(())` when `roundUnnecessary` is satisfied or inactive; `Err(DFDLError)` with
/// `DFDLErrorKind::Unparse` if formatting `val` under the active pattern or rounding increment
/// would require rounding non-zero digits.
///
/// # Errors
///
/// Returns `Err(DFDLError)` with `DFDLErrorKind::Unparse` if `rounding_explicit` is `true`,
/// `rounding_mode` is `RoundUnnecessary`, and formatting `val` would require rounding against
/// either `text_number_rounding_increment` or `text_number_pattern` (or implicit `"+0"` for
/// `Zoned` numbers).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textNumberRounding`, `textNumberRoundingMode`, `textNumberRoundingIncrement`)
pub(crate) fn validate_text_number_rounding_sir(
    schema: &SemanticSchema,
    term: &SemanticTerm,
    val: &DfdlValue,
) -> DFDLResult<()> {
    // Binary or non-text terms carry no `TextFormatPlan`, so text rounding cannot apply.
    let Some(tf) = term.text_format(schema) else {
        return Ok(());
    };
    // Forward all lowered rounding and pattern fields into the shared core validator.
    validate_text_number_rounding_core(
        val,
        &TextNumberRoundingSpec {
            rounding_explicit: tf.text_number_rounding_explicit,
            rounding_mode: tf.text_number_rounding_mode,
            text_standard_base: tf.text_standard_base,
            text_number_rep: tf.text_number_rep,
            pat_opt: tf.text_number_pattern.as_deref(),
            compiled_pat_opt: tf.compiled_number_pattern.as_deref(),
            rounding_increment_opt: tf.text_number_rounding_increment.as_deref(),
        },
    )
}

/// Test-only wrapper for `validate_text_number_rounding_core` reading from `ResolvedProperties`.
///
/// Keeps unit tests decoupled from full SIR lowering while exercising the exact same
/// `roundUnnecessary` validation logic used during production unparsing.
///
/// # Arguments
///
/// - `val`: Scalar infoset value to validate.
/// - `props`: Resolved schema property bag for the element under test.
///
/// # Returns
///
/// `Ok(())` if rounding is unnecessary or not in `roundUnnecessary` mode; otherwise
/// `Err(DFDLError)` with `DFDLErrorKind::Unparse`.
///
/// # Errors
///
/// Propagates `DFDLErrorKind::Unparse` from `validate_text_number_rounding_core` when `val`
/// cannot be formatted without rounding under `roundUnnecessary`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
#[cfg(test)]
#[doc(hidden)]
pub fn validate_text_number_rounding(
    val: &DfdlValue,
    props: &ResolvedProperties,
) -> DFDLResult<()> {
    // Extract rounding and pattern settings from `ResolvedProperties` and validate.
    validate_text_number_rounding_core(
        val,
        &TextNumberRoundingSpec {
            rounding_explicit: props.text_number_rounding_explicit(),
            rounding_mode: props.text_number_rounding_mode(),
            text_standard_base: props.text_standard_base,
            text_number_rep: props.text_number_rep,
            pat_opt: props.text_number_pattern(),
            compiled_pat_opt: props.compiled_number_pattern(),
            rounding_increment_opt: props.text_number_rounding_increment(),
        },
    )
}

/// Validates that unparsing `val` requires no rounding when `roundUnnecessary` is active.
///
/// Performs two independent checks whenever `rounding_explicit` is `true`, `rounding_mode` is
/// `TextNumberRoundingMode::RoundUnnecessary`, and either `text_standard_base == 10` or
/// `text_number_rep == TextNumberRep::Zoned`:
///
/// 1. **Explicit increment check**: if `rounding_increment_opt` is set, scales/regroups the
///    value according to scientific (`E` without `@`) or percentage/per-mille (`scale_pow10`)
///    pattern rules, rounds using `RoundHalfEven` to `inc`, and rejects if the rounded digit
///    sequence differs from the original.
/// 2. **Pattern precision check**: verifies that the active `textNumberPattern` (supporting `@`
///    significant digits, `V` virtual decimal point, leading/trailing `P` scaling, `E`
///    scientific mantissa slots, or standard `.` fractional digits) retains every non-zero
///    digit of `val`. For `Zoned` numbers without an explicit pattern, any fractional digit
///    triggers an error against the implicit `"+0"` pattern.
///
/// # Arguments
///
/// - `val`: Infoset value to check (`Decimal`, integer variants, and finite `Float`/`Double`;
///   non-numeric and non-finite `NaN`/`INF` values pass immediately).
/// - `rounding_explicit`: `true` when `dfdl:textNumberRounding="explicit"`.
/// - `rounding_mode`: Active `dfdl:textNumberRoundingMode`.
/// - `text_standard_base`: Numeric radix (`2`, `8`, `10`, `16`) from `dfdl:textStandardBase`.
/// - `text_number_rep`: `Standard` vs. `Zoned` from `dfdl:textNumberRep`.
/// - `pat_opt`: Raw `dfdl:textNumberPattern` string, if configured.
/// - `compiled_pat_opt`: Pre-compiled pattern IR, if available.
/// - `rounding_increment_opt`: Raw `dfdl:textNumberRoundingIncrement` string, if configured.
///
/// # Returns
///
/// `Ok(())` if the value can be represented exactly without rounding, or `Err(DFDLError)` with
/// `DFDLErrorKind::Unparse` if rounding would alter any non-zero digit.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Unparse` in any of three situations:
/// - `rounding_increment_opt` is set and `round_to_increment` produces a digit sequence distinct
///   from the normalized mantissa/decimal of `val`.
/// - No pattern is provided on a `TextNumberRep::Zoned` element and `val` has non-zero
///   fractional digits (violating the implicit `"+0"` zoned pattern).
/// - The active pattern (`@`, `V`, `P`, `E`, or `.`) provides fewer significant or fractional
///   digit slots than `val` requires.
///
/// # Edge Cases
///
/// - Non-numeric variants (`String`, `Boolean`, `HexBinary`, calendar types) and non-finite
///   floats (`NaN`, `INF`, `-INF`) return `Ok(())` immediately.
/// - Patterns with `%` or `‰` shift the decimal point right by 2 or 3 places (`scale_pow10`)
///   before evaluating both increment multiples and fractional precision.
/// - Scientific patterns without `@` group mantissa digits via `raw_exp.rem_euclid(max_int)`
///   when `max_int > min_int` (engineering notation, e.g., `###E0`).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`textNumberPattern` ICU syntax, `V`, `P`, `@`, `%`, `‰`)
#[doc(hidden)]
pub fn validate_text_number_rounding_core(
    val: &DfdlValue,
    spec: &TextNumberRoundingSpec<'_>,
) -> DFDLResult<()> {
    let TextNumberRoundingSpec {
        rounding_explicit,
        rounding_mode,
        text_standard_base,
        text_number_rep,
        pat_opt,
        compiled_pat_opt,
        rounding_increment_opt,
    } = *spec;
    // DFDL §13.6.3 / T2-P1-4: textNumberRoundingMode applies only when textNumberRounding="explicit".
    // Also skip non-base-10 standard text numbers (which format integers in radix 2/8/16 without
    // ICU decimal rounding), while still checking zoned numbers regardless of `textStandardBase`
    // because zoned decimals always encode base-10 zoned digits.
    if !rounding_explicit
        || rounding_mode != TextNumberRoundingMode::RoundUnnecessary
        || (text_standard_base != 10 && text_number_rep != TextNumberRep::Zoned)
    {
        return Ok(());
    }
    // Convert finite numeric infoset variants into their canonical ASCII decimal/scientific string.
    // Non-numeric types and non-finite floats (NaN, INF, -INF) have no decimal digits to round.
    let val_str = match val {
        // `Decimal` already carries its exact arbitrary-precision lexical decimal string.
        DfdlValue::Decimal(s) => s.clone(),
        // Finite IEEE floats/doubles format into canonical decimal or scientific notation.
        DfdlValue::Float(f) if f.is_finite() => alloc::format!("{}", f),
        DfdlValue::Double(d) if d.is_finite() => alloc::format!("{}", d),
        // Signed and unsigned fixed-width integers format directly as base-10 digit strings.
        DfdlValue::Int(v) => alloc::format!("{}", v),
        DfdlValue::Long(v) => alloc::format!("{}", v),
        DfdlValue::Short(v) => alloc::format!("{}", v),
        DfdlValue::Byte(v) => alloc::format!("{}", v),
        DfdlValue::UnsignedInt(v) => alloc::format!("{}", v),
        DfdlValue::UnsignedLong(v) => alloc::format!("{}", v),
        DfdlValue::UnsignedShort(v) => alloc::format!("{}", v),
        DfdlValue::UnsignedByte(v) => alloc::format!("{}", v),
        // Non-numeric variants (`String`, `Boolean`, `HexBinary`, calendar) and `NaN`/`INF` skip rounding.
        _ => return Ok(()),
    };
    // Expand scientific notation (e.g. "1.25E-3" -> "0.00125", including Rust's `e` formatting
    // for very large/small `f32`/`f64`) so digit positions align directly with decimal-point
    // pattern slots, and split sign from unsigned magnitude.
    let expanded = dfdl_kernel::shared::rounding::expand_exponent(&val_str);
    // Preserve sign flag for directed rounding checks inside `round_to_increment`.
    let is_neg = expanded.trim().starts_with('-');
    // Strip at most one leading `'+'` or `'-'` after trimming surrounding whitespace.
    let raw_unsigned = expanded
        .trim()
        .strip_prefix('-')
        .or_else(|| expanded.trim().strip_prefix('+'))
        .unwrap_or(expanded.trim());

    // Resolve pre-compiled pattern metadata (falling back to lenient parsing of `pat_opt`).
    // Apply `%` (+2) or `‰` (+3) affix scaling by shifting the decimal point right before
    // counting integer/fractional precision.
    let compiled_pat_cow =
        dfdl_kernel::shared::numbers::resolve_compiled_pattern(pat_opt, compiled_pat_opt);
    let compiled_pat_opt = compiled_pat_cow.as_deref();
    // Pattern affixes `%` (`scale_pow10 == 2`) and `‰` (`scale_pow10 == 3`) multiply the logical
    // value by 100 or 1000 during unparse before pattern slot fitting.
    let scale_pow10 = compiled_pat_opt.map_or(0, |c| c.scale_pow10);
    // Shift decimal digits right by `scale_pow10` when `%`/`‰` scaling applies; otherwise borrow-clone.
    let scaled_unsigned = if scale_pow10 > 0 {
        dfdl_kernel::shared::numbers::scale_decimal_str_pow10(raw_unsigned, scale_pow10)
    } else {
        alloc::string::String::from(raw_unsigned)
    };
    // Split at the decimal point and trim trailing fractional zeros because trailing zeros
    // never require rounding regardless of pattern precision.
    let (int_part, frac_part) = scaled_unsigned
        .split_once('.')
        .unwrap_or((&scaled_unsigned, ""));
    // Canonicalize fractional tail by removing insignificant trailing `'0'` digits.
    let trimmed_frac = frac_part.trim_end_matches('0');

    // Positive sub-pattern body dictates `@`, `V`, `P`, `E`, or fixed `.` digit slots.
    let body_opt = compiled_pat_opt.map(|c| c.positive.body.as_str());
    // Step 1: When `textNumberRoundingIncrement` is configured, test whether rounding to `inc`
    // alters the value's normalized integer or fractional digits.
    if let Some(inc) = rounding_increment_opt {
        // Choose the mantissa `(int, frac)` pair to compare against `inc`:
        // - Scientific pattern (with `E` and without `@` significant-digit mode): normalize the
        //   mantissa according to the pattern's integer digit grouping (`min_int..=max_int`).
        // - Scaled pattern (`%` / `‰`): use the already-scaled `(int_part, frac_part)`.
        // - Otherwise: compare against the unscaled decimal `(orig_i, orig_f)`.
        let (check_i, check_f) = if let Some(e_idx) =
            // Only apply mantissa grouping when `E` is present and `@` significant-digit mode is absent.
            body_opt
                .filter(|b| !b.contains('@'))
                .and_then(|b| b.find('E'))
        {
            // Extract mantissa sub-pattern before 'E' and count `0` (required) vs `#` (optional) slots.
            let sci_body = body_opt.unwrap_or("");
            let mant_pat = sci_body.get(..e_idx).unwrap_or("");
            // Separate mantissa integer placeholders from fractional placeholders around `'.'`.
            let (mi_pat, mf_pat) = mant_pat.split_once('.').unwrap_or((mant_pat, ""));
            // Minimum integer digits required by `'0'`-style digit placeholders in the mantissa.
            let int_digits_min = mi_pat.chars().filter(char::is_ascii_digit).count();
            // Maximum integer digits allowed by `'0'` or `'#'` placeholders (controls engineering grouping).
            let raw_max_int = mi_pat
                .chars()
                .filter(|c| c.is_ascii_digit() || *c == '#')
                .count();
            // Minimum and maximum fractional mantissa slots after `'.'`.
            let min_frac = mf_pat.chars().filter(char::is_ascii_digit).count();
            let max_frac = mf_pat
                .chars()
                .filter(|c| c.is_ascii_digit() || *c == '#')
                .count();
            // Patterns like `.###E0` allow 0 integer digits when fractional slots are present.
            let allow_zero_int_sci =
                int_digits_min == 0 && raw_max_int == 0 && (min_frac > 0 || max_frac > 0);
            // Standard scientific notation defaults to at least 1 integer digit unless `.###E0` applies.
            let min_int = if allow_zero_int_sci {
                0
            } else {
                int_digits_min.max(1)
            };
            // Clamp `max_int` to at least `min_int` so `max_int > min_int` uniquely identifies engineering mode.
            let max_int = if allow_zero_int_sci {
                0
            } else {
                raw_max_int.max(min_int)
            };
            // Exact zero keeps a trivial `"0"` mantissa; non-zero values shift significant digits
            // so the exponent obeys ICU engineering grouping (`exp % max_int == 0` when
            // `max_int > min_int`, e.g., `1200` under `###E0` yields mantissa `1.2` -> `1200`
            // scaled to `1.2E3` vs. `0.12` -> `120E-3` depending on `max_int`).
            if int_part.bytes().all(|b| b == b'0') && frac_part.bytes().all(|b| b == b'0') {
                (
                    alloc::string::String::from("0"),
                    alloc::string::String::new(),
                )
            } else {
                // Concatenate integer and fractional digits to locate the first non-zero significant digit.
                let all_digs = alloc::format!("{}{}", int_part, frac_part);
                let lead = all_digs.bytes().take_while(|b| *b == b'0').count();
                // Slice starting at the most significant non-zero digit.
                let sig = all_digs.get(lead..).unwrap_or("");
                // Base-10 exponent of the first non-zero digit relative to the decimal point.
                let raw_exp = (int_part.len() as i64)
                    .saturating_sub(lead as i64)
                    .saturating_sub(1);
                // Select how many leading significant digits appear before the decimal point:
                // - 0 for `.###E0` patterns
                // - `1 + (raw_exp mod max_int)` for engineering patterns (`###E0`)
                // - fixed `min_int` for standard scientific patterns (`0.00E0`).
                let num_int_digits = if allow_zero_int_sci {
                    0
                } else if max_int > min_int {
                    let rem = raw_exp.rem_euclid(max_int as i64);
                    (1i64.saturating_add(rem)) as usize
                } else {
                    min_int
                };
                // Build mantissa integer part, right-padding with `'0'` if `sig` is shorter than `num_int_digits`.
                let mut m_int: alloc::string::String = sig.chars().take(num_int_digits).collect();
                // Pad trailing zeros when significant digits run out before `num_int_digits`.
                while m_int.len() < num_int_digits {
                    m_int.push('0');
                }
                // Ensure a leading `'0'` when `num_int_digits == 0` (`.###E0`) for `round_to_increment`.
                if m_int.is_empty() {
                    m_int.push('0');
                }
                // Remaining significant digits form the mantissa fractional part.
                let m_frac: alloc::string::String = sig.chars().skip(num_int_digits).collect();
                // Return grouped scientific mantissa `(m_int, m_frac)` for increment rounding.
                (m_int, m_frac)
            }
        } else if scale_pow10 > 0 {
            // Percentage/per-mille non-scientific patterns compare the affix-scaled decimal against `inc`.
            (
                alloc::string::String::from(int_part),
                alloc::string::String::from(frac_part),
            )
        } else {
            // Unscaled non-scientific patterns compare the raw unsigned decimal directly against `inc`.
            let (orig_i, orig_f) = raw_unsigned.split_once('.').unwrap_or((raw_unsigned, ""));
            (
                alloc::string::String::from(orig_i),
                alloc::string::String::from(orig_f),
            )
        };
        // Round to `inc` using an arbitrary exact-preserving mode (`RoundHalfEven`) and compare
        // canonicalized integer/fractional parts: any mismatch proves `val` is not an exact
        // multiple of `inc`, so rounding would be required.
        let check_tf = check_f.trim_end_matches('0');
        if let Some((ri, rf)) = dfdl_kernel::shared::rounding::round_to_increment(
            // Integer digits of the normalized value or mantissa.
            &check_i,
            // Un-trimmed fractional digits of the normalized value or mantissa.
            &check_f,
            // Explicit increment string (e.g. `"0.05"` or `"1E-2"`).
            inc,
            // Any mode preserves exact multiples of `inc`; `RoundHalfEven` is canonical.
            dfdl_sir::types::TextNumberRoundingMode::RoundHalfEven,
            // Original sign flag for directed-mode consistency.
            is_neg,
        ) {
            // Strip leading integer zeros and trailing fractional zeros so `"00.50"` matches `"0.5"`.
            // If `round_to_increment` returns `None` (e.g. zero or non-numeric increment), no
            // increment rounding is performed and the check passes.
            let ri_norm = ri.trim_start_matches('0');
            let orig_i_norm = check_i.trim_start_matches('0');
            let rf_norm = rf.trim_end_matches('0');
            // Reject when increment rounding changed either the integer or fractional digits.
            if ri_norm != orig_i_norm || rf_norm != check_tf {
                // Report both the original value and the explicit increment in the Unparse Error.
                return Err(DFDLError::unparse(dfdl_core::UnparseKind::NumberPatternMismatch,
                    &alloc::format!(
                        "Unparse Error: rounding is required for value '{}' with increment '{}' but textNumberRoundingMode is 'roundUnnecessary'",
                        val_str, inc
                    ),
                ));
            }
        }
    }

    // Step 2: Check whether the pattern itself truncates/rounds non-zero digits.
    // Without a pattern, standard text numbers pass; zoned numbers default to pattern `"+0"`,
    // which permits zero fractional digits.
    let (pat, body) = match (pat_opt, body_opt) {
        // Both raw pattern string (for error diagnostics) and compiled positive body are present.
        (Some(pat), Some(body)) => (pat, body),
        // No compiled pattern available: only `Zoned` enforces its implicit integer-only `"+0"` pattern.
        _ => {
            // Implicit zoned default pattern `"+0"` cannot represent any non-zero fractional digit.
            if text_number_rep == TextNumberRep::Zoned && !trimmed_frac.is_empty() {
                let msg = alloc::format!(
                    "Unparse Error: rounding is required for value '{}' with zoned pattern '+0' but textNumberRoundingMode is 'roundUnnecessary'",
                    val_str
                );
                return Err(DFDLError::unparse(
                    dfdl_core::UnparseKind::InvalidZonedData,
                    &msg,
                ));
            }
            // Standard text numbers without a pattern impose no digit truncation.
            return Ok(());
        }
    };
    // Dispatch on the positive sub-pattern kind: `@` counts the inclusive span from first to last
    // non-zero digit, whereas `V`, `P`, `E`, and `.` patterns bound fractional or scaled slots.
    let requires_rounding = if body.contains('@') {
        // `@` significant-digits pattern: span from first to last non-zero digit must fit in
        // the total count of `@` and `#` placeholders before any `E`.
        let mant_pat = body.split('E').next().unwrap_or(body);
        // Require at least 1 significant digit slot even for degenerate patterns.
        let max_sig = mant_pat
            .chars()
            .filter(|&c| c == '@' || c == '#')
            .count()
            .max(1);
        // Concatenate integer and non-zero-trimmed fractional digits to measure significant span.
        let all_digs = alloc::format!("{}{}", int_part, trimmed_frac);
        match (
            all_digs.bytes().position(|b| b != b'0'),
            all_digs.bytes().rposition(|b| b != b'0'),
        ) {
            // Significant span `(e - s + 1)` exceeding `max_sig` drops trailing non-zero digits.
            (Some(s), Some(e)) => e.saturating_sub(s).saturating_add(1) > max_sig,
            // Zero value (`all_digs` has no non-zero byte) never requires rounding.
            _ => false,
        }
    } else if let Some(v_idx) = body.find('V') {
        // `V` virtual decimal point pattern (DFDL §13.6.1): digits after `V` define the fixed
        // fractional scale (for example, `00V00` gives `v_scale = 2`); more non-zero fractional
        // digits than `v_scale` cannot be encoded without rounding.
        let after_v = body.get(v_idx.saturating_add(1)..).unwrap_or("");
        // Count contiguous digit/`#` placeholders immediately following `'V'`.
        let v_scale = after_v
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '#')
            .count();
        // Exceeding `v_scale` significant fractional digits would lose precision.
        trimmed_frac.len() > v_scale
    } else if body.starts_with('P') || body.ends_with('P') {
        // `P` scaling pattern (DFDL §13.6.1):
        // - Leading `P` (e.g. `PP00`, `p_left = 2`, `digit_slots = 2`) shifts the virtual decimal
        //   point left of the stored digits, requiring precision up to `p_left + digit_slots`
        //   fractional places.
        // - Trailing `P` (e.g. `00PP`, `p_right = 2`) multiplies by 10^p_right, so any fractional
        //   digits or non-zero digits in the last `p_right` integer positions are lost.
        let p_left = body.chars().take_while(|c| *c == 'P').count();
        let p_right = body.chars().rev().take_while(|c| *c == 'P').count();
        // Count total representable digit slots (`0`..`9` or `#`) in the pattern body.
        let digit_slots = body
            .chars()
            .filter(|c| c.is_ascii_digit() || *c == '#')
            .count();
        if p_left > 0 {
            // Total encoded fractional scale is `p_left` implicit zeros + `digit_slots` stored digits.
            trimmed_frac.len() > p_left.saturating_add(digit_slots)
        } else {
            // Right-`P` pattern truncates fractional digits and the lowest `p_right` integer digits.
            let tail_start = int_part.len().saturating_sub(p_right);
            // Precision is lost if any fractional digit or any truncated trailing integer digit is non-zero.
            !trimmed_frac.is_empty()
                || int_part
                    .get(tail_start..)
                    .unwrap_or(int_part)
                    .bytes()
                    .any(|b| b != b'0')
        }
    } else if let Some(e_idx) = body.find('E') {
        // Scientific notation pattern (`E` without `@`): compute how many mantissa digits
        // (`int_slots + max_frac`) are retained for the value's normalized exponent, and check
        // whether the significant-digit span exceeds `kept`.
        let mant_pat = body.get(..e_idx).unwrap_or("");
        let (mi, mf) = mant_pat.split_once('.').unwrap_or((mant_pat, ""));
        // Count integer and fractional placeholder slots in the mantissa pattern.
        let int_digits_min = mi.chars().filter(char::is_ascii_digit).count();
        let raw_max_int = mi
            .chars()
            .filter(|c| c.is_ascii_digit() || *c == '#')
            .count();
        let min_frac = mf.chars().filter(char::is_ascii_digit).count();
        let max_frac = mf
            .chars()
            .filter(|c| c.is_ascii_digit() || *c == '#')
            .count();
        // `.###E0` allows 0 integer digits; otherwise at least 1 integer digit is emitted.
        let allow_zero_int_sci =
            int_digits_min == 0 && raw_max_int == 0 && (min_frac > 0 || max_frac > 0);
        // Normalize integer digit bounds for scientific vs. engineering mantissa grouping.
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
        // Find the inclusive span `[first_nz..=last_nz]` of significant non-zero digits.
        let all_digs = alloc::format!("{}{}", int_part, trimmed_frac);
        let first_nz = all_digs.bytes().position(|b| b != b'0');
        let last_nz = all_digs.bytes().rposition(|b| b != b'0');
        match (first_nz, last_nz) {
            (Some(s), Some(e)) => {
                // Compute normalized base-10 exponent and resulting integer digit count in mantissa.
                let raw_exp = (int_part.len() as i64)
                    .saturating_sub(s as i64)
                    .saturating_sub(1);
                // Match engineering grouping (`1 + (raw_exp mod max_int)`) or fixed `min_int`.
                let int_slots = if allow_zero_int_sci {
                    0
                } else if max_int > min_int {
                    1usize.saturating_add(raw_exp.rem_euclid(max_int as i64) as usize)
                } else {
                    min_int
                };
                // Total significant digits representable without rounding = integer slots + max fractional slots.
                let kept = int_slots.saturating_add(max_frac);
                e.saturating_sub(s).saturating_add(1) > kept
            }
            // Zero magnitude never loses precision under scientific notation.
            _ => false,
        }
    } else {
        // Standard fixed/floating decimal pattern: count digit/`#` slots after `.` (0 if integer
        // pattern) and fail if `trimmed_frac` has more significant fractional digits.
        let max_frac_digits = if let Some(dot_pos) = body.find('.') {
            let start = dot_pos.saturating_add(1);
            // Only contiguous `#` and digit placeholders immediately after `.` count as
            // fractional slots; trailing literal characters or affixes terminate the count.
            body.get(start..)
                .unwrap_or("")
                .chars()
                .take_while(|c| *c == '#' || c.is_ascii_digit())
                .count()
        } else {
            // Integer-only patterns (no `'.'`) allow zero non-zero fractional digits.
            0
        };
        // Reject when non-zero fractional precision exceeds available fractional slots.
        trimmed_frac.len() > max_frac_digits
    };

    // Emit Unparse Error naming both the input value and pattern when precision would be lost.
    if requires_rounding {
        let msg = alloc::format!(
            "Unparse Error: rounding is required for value '{}' with pattern '{}' but textNumberRoundingMode is 'roundUnnecessary'",
            val_str, pat
        );
        return Err(DFDLError::unparse(
            dfdl_core::UnparseKind::NumberPatternMismatch,
            &msg,
        ));
    }
    Ok(())
}

