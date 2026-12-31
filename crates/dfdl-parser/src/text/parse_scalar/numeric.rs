//! `TextNumberEvalCtx` lexical parsing, rounding, and zero-rep helpers.

use super::*;

impl<'a> TextNumberEvalCtx<'a> {
    /// Returns the pre-normalized number string if computed, or trims outer whitespace from `val_str`.
    ///
    /// Used primarily when formatting range/signedness error messages so normalized
    /// pattern-decoded bodies (including resolved signs) are reported consistently.
    ///
    /// # Arguments
    ///
    /// * `val_str` - Trimmed input scalar string.
    ///
    /// # Returns
    ///
    /// Borrowed reference to `normalized_storage` when present, otherwise `val_str.trim()`.
    ///
    /// # Edge Cases
    ///
    /// * Only populated for standard base-10 unsigned integers and decimal/integer types;
    ///   other types receive `val_str.trim()`.
    pub(super) fn clean_num_str<'b>(&'b self, val_str: &'b str) -> &'b str {
        self.normalized_storage
            .as_deref()
            .unwrap_or_else(|| val_str.trim())
    }

    /// Returns the effective `dfdl:textStandardExponentRep` as an `Option<&str>`.
    ///
    /// Helper to avoid repeating `.as_deref()` across number-parsing helper invocations.
    ///
    /// # Returns
    ///
    /// `Some(exponent_rep)` if a static or dynamic exponent representation is configured,
    /// or `None` otherwise.
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textStandardExponentRep`)
    fn exp_rep_ref(&self) -> Option<&str> {
        self.exp_rep.as_deref()
    }

    /// Parses a signed integer value (`i64`) from `s` honoring base, check policy, and pattern.
    ///
    /// Dispatches between non-base-10 radix parsing (rejecting explicit signs), strict
    /// base-10 pattern validation, and lax base-10 normalization (including exponent
    /// expansion up to 20 digits and zero-valued fractional suffixes when permitted).
    ///
    /// # Arguments
    ///
    /// * `s` - Trimmed scalar text representing the integer.
    ///
    /// # Returns
    ///
    /// `Some(i64)` on valid parse within 64-bit signed bounds, or `None` on syntax/range failure.
    ///
    /// # Edge Cases
    ///
    /// * `i64::MIN` (`-9223372036854775808`) is handled via `parse_unsigned_as_i64` in lax mode.
    /// * Scientific notation (e.g., `"1E3"`) expands up to 20 digits before integer parsing.
    /// * Trailing all-zero fractional parts (e.g., `"42.00"`) succeed when `allow_zero_frac` is `true`
    ///   and the integer part is non-empty.
    /// * When `pattern_opt` is `Some`, failed normalization does not fall back to patternless parsing.
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textStandardBase`, `textNumberCheckPolicy`, `textNumberPattern`)
    fn parse_int(&self, s: &str) -> Option<i64> {
        // Non-base-10 integers in DFDL cannot carry '+' or '-' signs.
        // In Strict mode, outer whitespace is rejected by `from_str_radix`; in Lax mode,
        // leading/trailing whitespace is stripped first.
        if self.base != 10 {
            let clean = if self.check_policy == TextNumberCheckPolicy::Strict {
                s
            } else {
                s.trim()
            };
            // Reject explicit sign prefixes even though Rust's `from_str_radix` normally accepts them.
            if clean.starts_with('+') || clean.starts_with('-') {
                return None;
            }
            return i64::from_str_radix(clean, self.base).ok();
        }
        // Strict base-10 mode delegates directly to strict pattern/format validation
        // with no lax fallback. All separator, pad, trim, and exponent rules are checked.
        if self.check_policy == TextNumberCheckPolicy::Strict {
            return parse_strict_int_i64_with_compiled(
                s,
                &StrictIntParseOpts {
                    pattern: self.pattern_opt,
                    compiled_pattern: self.compiled_pat_opt,
                    decimal_sep: &self.dec_sep,
                    grouping_sep: &self.grp_sep,
                    pad_char: self.num_pad_char_str,
                    trim_kind: self.trim_kind,
                    exp_rep: self.exp_rep_ref(),
                    ignore_case: self.ignore_case,
                },
            );
        }
        // Lax base-10 mode: first attempt pattern-aware normalization (strips affixes,
        // grouping separators, padding, and normalizes exponent marker to `'E'`).
        // Pass `strict = false` because `Strict` returned above.
        if let Some((is_neg, mut norm_str)) = normalize_text_number_with_compiled(
            s,
            &NormalizeTextNumberOpts {
                pattern: self.pattern_opt,
                compiled_pattern: self.compiled_pat_opt,
                decimal_sep: &self.dec_sep,
                grouping_sep: &self.grp_sep,
                pad_char: self.num_pad_char_str,
                trim_kind: self.trim_kind,
                strict: false,
                exp_rep: self.exp_rep_ref(),
                ignore_case: self.ignore_case,
            },
        ) {
            // Expand scientific notation (capped at 20 digits, which bounds any valid `i64`
            // magnitude) before integer parsing.
            if norm_str.contains('E') {
                norm_str = crate::rounding::expand_exponent_checked(&norm_str, 20)?;
            }
            // Direct integral match without decimal point.
            if let Some(v) = parse_unsigned_as_i64(is_neg, &norm_str) {
                return Some(v);
            }
            // Accept zero-valued fractional digits (e.g., "42.00") if the pattern permits them.
            // Require a non-empty integer part so bare ".00" is not treated as an integer.
            if self.allow_zero_frac {
                if let Some((int_part, dec_part)) = norm_str.split_once('.') {
                    if !int_part.is_empty() && dec_part.chars().all(|c| c == '0') {
                        if let Some(v) = parse_unsigned_as_i64(is_neg, int_part) {
                            return Some(v);
                        }
                    }
                }
            }
        }
        // Only fall back to patternless lax decimal parsing when no pattern was specified;
        // if a pattern was given and normalization failed, the value must not bypass it.
        if self.pattern_opt.is_some() {
            None
        } else {
            parse_lax_decimal_int_i64_with_exp(
                s,
                &self.dec_sep,
                &self.grp_sep,
                self.exp_rep_ref(),
                self.ignore_case,
            )
        }
    }

    /// Parses an unsigned integer value (`u64`) from `s` honoring base, check policy, and pattern.
    ///
    /// Mirrors `parse_int` for unsigned 64-bit targets: rejects signed non-base-10 inputs,
    /// enforces strict pattern validation when `check_policy` is `Strict`, and in `Lax` mode
    /// permits negative zero (`-0` or `-0.0`) while rejecting strictly negative non-zero values.
    ///
    /// # Arguments
    ///
    /// * `s` - Trimmed scalar text representing the unsigned integer.
    ///
    /// # Returns
    ///
    /// `Some(u64)` on valid non-negative parse within 64-bit unsigned bounds, or `None` otherwise.
    ///
    /// # Edge Cases
    ///
    /// * Negative zero (`-0` or `-0.00` when `allow_zero_frac` is `true`) yields `Some(0)`.
    /// * Strictly negative values return `None` here so `parse_unsigned_int` can diagnose
    ///   signedness mismatches or fallback errors uniformly.
    /// * Non-base-10 values reject `+`/`-` prefixes regardless of `check_policy`.
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textStandardBase`, `textNumberCheckPolicy`, `textNumberPattern`)
    fn parse_uint(&self, s: &str) -> Option<u64> {
        // Non-base-10 unsigned integers reject explicit leading '+' or '-' signs.
        // Strict mode forbids outer whitespace; Lax mode trims it before `from_str_radix`.
        if self.base != 10 {
            let clean = if self.check_policy == TextNumberCheckPolicy::Strict {
                s
            } else {
                s.trim()
            };
            if clean.starts_with('+') || clean.starts_with('-') {
                return None;
            }
            return u64::from_str_radix(clean, self.base).ok();
        }
        // Strict base-10 mode delegates directly to strict unsigned pattern validation;
        // negative non-zero values and unmatched affixes are rejected without lax fallback.
        if self.check_policy == TextNumberCheckPolicy::Strict {
            return parse_strict_uint_u64_with_compiled(
                s,
                &StrictIntParseOpts {
                    pattern: self.pattern_opt,
                    compiled_pattern: self.compiled_pat_opt,
                    decimal_sep: &self.dec_sep,
                    grouping_sep: &self.grp_sep,
                    pad_char: self.num_pad_char_str,
                    trim_kind: self.trim_kind,
                    exp_rep: self.exp_rep_ref(),
                    ignore_case: self.ignore_case,
                },
            );
        }
        // Lax base-10 mode: normalize affixes/separators and expand scientific notation up to 20 digits.
        if let Some((is_neg, mut norm_str)) = normalize_text_number_with_compiled(
            s,
            &NormalizeTextNumberOpts {
                pattern: self.pattern_opt,
                compiled_pattern: self.compiled_pat_opt,
                decimal_sep: &self.dec_sep,
                grouping_sep: &self.grp_sep,
                pad_char: self.num_pad_char_str,
                trim_kind: self.trim_kind,
                strict: false,
                exp_rep: self.exp_rep_ref(),
                ignore_case: self.ignore_case,
            },
        ) {
            // Expand scientific notation up to 20 digits (`u64::MAX` is 20 decimal digits).
            if norm_str.contains('E') {
                norm_str = crate::rounding::expand_exponent_checked(&norm_str, 20)?;
            }
            // Reject negative values unless the parsed magnitude is zero (`-0` -> `0`).
            if let Ok(v) = norm_str.parse::<u64>() {
                if !is_neg || v == 0 {
                    return Some(v);
                }
            }
            // Accept zero-valued fractional digits (e.g., "10.00") if permitted by pattern.
            // Like the integral path, negative zero (`-0.00`) maps to `Some(0)`.
            if self.allow_zero_frac {
                if let Some((int_part, dec_part)) = norm_str.split_once('.') {
                    if !int_part.is_empty() && dec_part.chars().all(|c| c == '0') {
                        if let Ok(v) = int_part.parse::<u64>() {
                            if !is_neg || v == 0 {
                                return Some(v);
                            }
                        }
                    }
                }
            }
        }
        // Only fall back to patternless lax unsigned parsing when no pattern was specified;
        // when a pattern is present, failed normalization is authoritative.
        if self.pattern_opt.is_some() {
            None
        } else {
            parse_lax_decimal_uint_u64_with_exp(
                s,
                &self.dec_sep,
                &self.grp_sep,
                self.exp_rep_ref(),
                self.ignore_case,
            )
        }
    }

    /// Parses a floating-point value (`ParsedFloat`) from `s` honoring strict/lax policy and special reps.
    ///
    /// In `Strict` mode, delegates to `parse_strict_float_with_compiled`. In `Lax` mode:
    /// 1. Matches bare `NaN` (or `dfdl:textStandardNaNRep`) without pattern affixes or signs.
    /// 2. Matches `Infinity` / `INF` (or `dfdl:textStandardInfinityRep`), resolving pattern affixes
    ///    and negative subpattern signs when a `CompiledNumberPattern` is present.
    /// 3. Normalizes finite numbers via `normalize_text_number_with_compiled` and parses with
    ///    `parse_flexible_float_with_props`, flipping signs when a negative subpattern matched.
    /// 4. Falls back to `parse_flexible_float_with_props` directly only when no pattern is configured.
    ///
    /// # Arguments
    ///
    /// * `s` - Trimmed scalar text representing the floating-point value.
    ///
    /// # Returns
    ///
    /// `Some(ParsedFloat)` (`Finite`, `NaN`, `PosInf`, or `NegInf`) on success, or `None` on failure.
    ///
    /// # Edge Cases
    ///
    /// * `NaN` never accepts leading signs or pattern affixes; if normalization produces `NaN`, it is
    ///   intentionally ignored so patterned `NaN` cannot slip through.
    /// * When a compiled pattern's affix includes whitespace, `dir_untrimmed` is tested before
    ///   `clean_lax` so affix spaces are not prematurely stripped.
    /// * Pattern sign (`is_neg`) and normalized body sign (`n`) combine via XOR (`is_neg ^ n`).
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textStandardNaNRep`, `textStandardInfinityRep`, `textNumberPattern`)
    pub(super) fn parse_float(&self, s: &str) -> Option<ParsedFloat> {
        // Strict mode validates pattern affixes, grouping, pad characters, and special reps in one pass.
        // `StrictFloatOptions` bundles NaN/Inf/exponent reps, case folding, and trim settings.
        if self.check_policy == TextNumberCheckPolicy::Strict {
            return parse_strict_float_with_compiled(
                s,
                self.pattern_opt,
                self.compiled_pat_opt,
                &self.dec_sep,
                &self.grp_sep,
                StrictFloatOptions {
                    nan_rep: self.nan_rep,
                    inf_rep: self.inf_rep,
                    exp_rep: self.exp_rep_ref(),
                    ignore_case: self.ignore_case,
                    pad_char: self.num_pad_char_str,
                    trim_kind: self.trim_kind,
                },
            );
        }
        // Lax mode strips outer whitespace first, then directional numeric pad characters, then
        // any remaining outer whitespace uncovered by pad trimming before checking NaN/Inf.
        let clean_lax = {
            let mut c = s.trim();
            if self.trim_kind != TextTrimKind::None {
                if let Some(pad) = self.num_pad_char_str.filter(|p| !p.is_empty()) {
                    // Remove leading/trailing pad characters in the direction specified by `trim_kind`,
                    // then re-trim whitespace that may have been adjacent to the pad run.
                    c = crate::numbers::trim_pad_directional(c, pad, self.trim_kind);
                    c = c.trim();
                }
            }
            c
        };
        // Helper matching non-empty `textStandardNaNRep` (with optional case folding).
        // Empty `r` disables matching so empty fields cannot match an empty NaN rep.
        let eq_nan_rep = |candidate: &str, r: &str| {
            !r.is_empty()
                && (candidate == r
                    || (self.ignore_case
                        && dfdl_core::properties::entities::eq_ignore_case(candidate, r)))
        };
        // Check bare NaN representation first; NaN does not take signs or pattern affixes in DFDL.
        // When `textStandardNaNRep` is unset, default to `"NaN"`.
        let is_bare_nan = match self.nan_rep {
            Some(r) => eq_nan_rep(clean_lax, r),
            None => eq_nan_rep(clean_lax, "NaN"),
        };
        if is_bare_nan {
            return Some(ParsedFloat::NaN);
        }
        // When a pattern is compiled, try resolving positive/negative affixes around infinity
        // representations before falling back to finite numeric normalization.
        if let Some(c_pat) = self.compiled_pat_opt {
            let had_ws = crate::numbers::has_outer_whitespace(s);
            // Apply directional pad trimming without `.trim()` so whitespace-bearing affixes remain intact.
            let dir_untrimmed = if self.trim_kind != TextTrimKind::None {
                if let Some(pad) = self.num_pad_char_str.filter(|p| !p.is_empty()) {
                    crate::numbers::trim_pad_directional(s, pad, self.trim_kind)
                } else {
                    s
                }
            } else {
                s
            };
            // Preserve outer whitespace when an affix itself contains whitespace, rejecting inner signs
            // in the body so `clean_lax` can re-resolve if needed.
            // Pass `strict = false` because this branch exclusively handles `TextNumberCheckPolicy::Lax`.
            let m_opt = if had_ws && c_pat.any_affix_has_whitespace {
                resolve_pattern_affixes_and_sign_compiled(
                    dir_untrimmed,
                    c_pat,
                    had_ws,
                    self.trim_kind,
                    self.num_pad_char_str,
                    false,
                )
                // If an affix consumed whitespace but left a sign inside `body_str`, retry on `clean_lax`.
                .filter(|m| !m.body_str.trim().starts_with(['+', '-']))
                .or_else(|| {
                    resolve_pattern_affixes_and_sign_compiled(
                        clean_lax,
                        c_pat,
                        false,
                        self.trim_kind,
                        self.num_pad_char_str,
                        false,
                    )
                })
            } else {
                // No affix uses whitespace, so match affixes directly on the trimmed `clean_lax` slice.
                resolve_pattern_affixes_and_sign_compiled(
                    clean_lax,
                    c_pat,
                    false,
                    self.trim_kind,
                    self.num_pad_char_str,
                    false,
                )
            };
            // Match `Inf` inside the resolved affix body (`allow_nan=false`, `allow_inf=true`, `allow_bare_signs=false`).
            // If the negative subpattern matched (`m.is_neg`), flip `PosInf` to `NegInf`.
            if let Some(m) = m_opt {
                if let Some(special) = crate::numbers::match_special_inf_nan(
                    m.body_str.trim(),
                    self.nan_rep,
                    self.inf_rep,
                    self.ignore_case,
                    false,
                    true,
                    false,
                ) {
                    return Some(match special {
                        ParsedFloat::PosInf if m.is_neg => ParsedFloat::NegInf,
                        other => other,
                    });
                }
            }
        } else if let Some(special) = crate::numbers::match_special_inf_nan(
            clean_lax,
            self.nan_rep,
            self.inf_rep,
            self.ignore_case,
            false,
            true,
            true,
        ) {
            // Without a pattern, allow bare `+`/`-` signs directly on infinity tokens
            // (`allow_nan=false`, `allow_inf=true`, `allow_bare_signs=true`).
            return Some(special);
        }
        // Normalize finite float text (separators, affixes, exponent marker) before flexible parsing.
        // Passes `strict = false` because `Strict` returned at the top of `parse_float`.
        if let Some((is_neg, norm_str)) = normalize_text_number_with_compiled(
            s,
            &NormalizeTextNumberOpts {
                pattern: self.pattern_opt,
                compiled_pattern: self.compiled_pat_opt,
                decimal_sep: &self.dec_sep,
                grouping_sep: &self.grp_sep,
                pad_char: self.num_pad_char_str,
                trim_kind: self.trim_kind,
                strict: false,
                exp_rep: self.exp_rep_ref(),
                ignore_case: self.ignore_case,
            },
        ) {
            // `norm_str` already normalized `exp_rep` -> `'E'`; do not pass `exp_rep` again.
            // NaN never takes pattern affixes or signs (bare NaN checked above).
            // Decimal separator is `"."` and grouping separator is `""` after normalization.
            // `norm_str` already stripped sign and pattern affixes; reject residual leading signs
            // (e.g., `"+-1.5"` or `"--1.5"`) instead of letting `parse_flexible_float_with_props`
            // strip a second sign (`AUD-F17`).
            if norm_str.starts_with(['+', '-']) {
                return None;
            }
            if let Some(pf) = parse_flexible_float_with_props(
                &norm_str,
                ".",
                "",
                self.nan_rep,
                self.inf_rep,
                None,
                self.ignore_case,
            ) {
                if !matches!(pf, ParsedFloat::NaN) {
                    // Combine pattern sign `is_neg` with any sign parsed from `norm_str` via XOR
                    // (e.g., negative subpattern around `-1.5` cancels or combines consistently).
                    // Infinity polarity flips when the pattern itself matched a negative subpattern.
                    return Some(match pf {
                        ParsedFloat::Finite { is_neg: n, repr } => ParsedFloat::Finite {
                            is_neg: is_neg ^ n,
                            repr,
                        },
                        ParsedFloat::PosInf if is_neg => ParsedFloat::NegInf,
                        ParsedFloat::NegInf if is_neg => ParsedFloat::PosInf,
                        other => other,
                    });
                }
            }
        }
        // Only fall back to unpatterned flexible float parsing if no pattern was supplied;
        // patterned values that failed normalization must not bypass pattern affixes.
        if self.pattern_opt.is_none() {
            parse_flexible_float_with_props(
                s,
                &self.dec_sep,
                &self.grp_sep,
                self.nan_rep,
                self.inf_rep,
                self.exp_rep_ref(),
                self.ignore_case,
            )
        } else {
            None
        }
    }

    /// Produces a detailed out-of-range `DFDLError` when a non-base-10 integer exceeds 64-bit bounds.
    ///
    /// Attempts to decode `s` in `self.base` via `u128` first, then falls back to arbitrary-size
    /// `convert_big_radix_to_dec` so error messages report both the decimal value and raw digits.
    ///
    /// # Arguments
    ///
    /// * `s` - Input text that failed 64-bit radix parsing.
    /// * `type_name` - XSD type name (e.g., `"xs:int"`) included in the diagnostic message.
    ///
    /// # Returns
    ///
    /// `Some(DFDLError)` if `self.base != 10` and `s` consists solely of valid digits in `self.base`,
    /// or `None` for base-10 inputs, signed inputs, empty strings, or invalid radix characters.
    ///
    /// # Edge Cases
    ///
    /// * Preserves outer whitespace in `Strict` mode so padded/spaced radix inputs are reported as
    ///   syntax errors rather than overflow.
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textStandardBase`)
    fn parse_radix_u128_overflow(&self, s: &str, type_name: &str) -> Option<DFDLError> {
        // Base-10 overflow diagnostics are handled separately in `int_parse_err`.
        if self.base == 10 {
            return None;
        }
        let clean = if self.check_policy == TextNumberCheckPolicy::Strict {
            s
        } else {
            s.trim()
        };
        // Signed or empty inputs represent syntax errors rather than radix magnitude overflow.
        if clean.starts_with('+') || clean.starts_with('-') || clean.is_empty() {
            return None;
        }
        // Fast path: value fits in `u128` even though it overflowed `i64`/`u64`.
        if let Ok(dec_val) = u128::from_str_radix(clean, self.base) {
            return Some(DFDLError::parse(
                dfdl_core::ParseKind::ValueOutOfRange,
                &alloc::format!(
                    "Parse Error: Parsed value {} ({}) out of range for {}",
                    dec_val,
                    clean,
                    type_name
                ),
            ));
        }
        // Arbitrary-precision fallback when all characters are valid digits for `self.base`
        // (e.g. a 40-hex-digit integer exceeding `u128::MAX`).
        if clean.chars().all(|c| c.is_digit(self.base)) {
            if let Ok(dec_val) = convert_big_radix_to_dec(clean, self.base) {
                return Some(DFDLError::parse(
                    dfdl_core::ParseKind::ValueOutOfRange,
                    &alloc::format!(
                        "Parse Error: Parsed value {} ({}) out of range for {}",
                        dec_val,
                        clean,
                        type_name
                    ),
                ));
            }
        }
        None
    }

    /// Formats a range-overflow `DFDLError` tailored to base-10 vs non-base-10 representations.
    ///
    /// # Arguments
    ///
    /// * `val_display` - Decoded numeric value to display in non-base-10 error messages.
    /// * `raw` - Original scalar text shown to the user.
    /// * `type_name` - Target XSD type name (e.g., `"xs:short"`, `"xs:unsignedByte"`).
    ///
    /// # Returns
    ///
    /// A `DFDLError` of kind `DFDLErrorKind::Parse`.
    ///
    /// # Edge Cases
    ///
    /// * Non-base-10 diagnostics include both the decimal representation (`val_display`) and
    ///   trimmed raw radix text (`raw.trim()`) to match Daffodil-compatible diagnostic wording.
    pub(super) fn range_err(
        &self,
        val_display: &dyn core::fmt::Display,
        raw: &str,
        type_name: &str,
    ) -> DFDLError {
        if self.base != 10 {
            // Non-base-10 diagnostics show both the base-10 value and trimmed raw radix literal.
            DFDLError::parse(
                dfdl_core::ParseKind::ValueOutOfRange,
                &alloc::format!(
                    "Parse Error: Parsed value {} ({}) out of range for {}",
                    val_display,
                    raw.trim(),
                    type_name
                ),
            )
        } else {
            DFDLError::parse(
                dfdl_core::ParseKind::ValueOutOfRange,
                &alloc::format!("Parsed value {} out of range for {}", raw, type_name),
            )
        }
    }

    /// Constructs a diagnostic `DFDLError` when integer parsing returns `None`.
    ///
    /// Classifies the failure into radix overflow, `NaN`/`Infinity` out-of-range for integer
    /// types, base-10 64-bit integer overflow, empty input, invalid radix characters, or a
    /// generic syntax error.
    ///
    /// # Arguments
    ///
    /// * `raw` - Scalar text that failed to parse as an integer.
    /// * `type_name` - XSD type name (used to distinguish signed vs `"unsigned"` overflow checks).
    ///
    /// # Returns
    ///
    /// A `DFDLError` with kind `DFDLErrorKind::Parse` and a specific diagnostic message.
    fn int_parse_err(&self, raw: &str, type_name: &str) -> DFDLError {
        // First check if a valid non-base-10 digit string simply overflowed 64 bits so the error
        // reports the decoded decimal value alongside the raw radix digits.
        if let Some(err) = self.parse_radix_u128_overflow(raw, type_name) {
            return err;
        }
        let clean = raw.trim();
        if self.base == 10 {
            // Report explicit `NaN` or `Infinity` representations as out-of-range for integer types
            // rather than generic syntax failures.
            if let Some(nan_s) = self.nan_rep {
                // Non-empty `textStandardNaNRep` matches exact string or ASCII case-insensitively.
                if !nan_s.is_empty()
                    && (clean == nan_s || (self.ignore_case && clean.eq_ignore_ascii_case(nan_s)))
                {
                    return DFDLError::parse(
                        dfdl_core::ParseKind::ValueOutOfRange,
                        &alloc::format!(
                            "Parse Error: NaN ('{}') is Out of range for {}",
                            clean,
                            type_name
                        ),
                    );
                }
            }
            if let Some(inf_s) = self.inf_rep {
                if !inf_s.is_empty() {
                    // Strip optional leading `+` or `-` before comparing against `textStandardInfinityRep`.
                    let stripped_inf = clean
                        .strip_prefix('-')
                        .or_else(|| clean.strip_prefix('+'))
                        .unwrap_or(clean);
                    if stripped_inf == inf_s
                        || (self.ignore_case && stripped_inf.eq_ignore_ascii_case(inf_s))
                    {
                        return DFDLError::parse(
                            dfdl_core::ParseKind::ValueOutOfRange,
                            &alloc::format!(
                                "Parse Error: Infinity ('{}') is Out of range for {}",
                                clean,
                                type_name
                            ),
                        );
                    }
                }
            }
            // Detect well-formed decimal integers that exceed `i64` or `u64` capacity.
            let digits = clean
                .strip_prefix('+')
                .or_else(|| clean.strip_prefix('-'))
                .unwrap_or(clean);
            if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
                // Unsigned types reject any `-` prefix as well as magnitudes exceeding `u64::MAX`.
                let is_overflow = if type_name.contains("unsigned") {
                    clean.starts_with('-') || digits.parse::<u64>().is_err()
                } else {
                    clean.parse::<i64>().is_err()
                };
                if is_overflow {
                    return DFDLError::parse(
                        dfdl_core::ParseKind::ValueOutOfRange,
                        &alloc::format!(
                            "Parse Error: Parsed value {} is Out of Range for {}",
                            clean,
                            type_name
                        ),
                    );
                }
            }
        }
        // Fall back to empty-string, invalid-radix, or general syntax parse diagnostics:
        // 1. Empty string after trimming.
        // 2. Non-base-10 string containing characters outside the configured radix.
        // 3. General base-10 syntax/pattern mismatch.
        if clean.is_empty() {
            DFDLError::parse(
                dfdl_core::ParseKind::PatternMismatch,
                &alloc::format!(
                    "Parse Error: Unable to parse {} from text: (empty string)",
                    type_name
                ),
            )
        } else if self.base != 10 {
            DFDLError::parse(dfdl_core::ParseKind::PatternMismatch,
                &alloc::format!(
                    "Parse Error: Unable to parse {} from text: '{}' in base-{} (invalid characters)",
                    type_name, clean, self.base
                ),
            )
        } else {
            DFDLError::parse(
                dfdl_core::ParseKind::ConversionFailed,
                &alloc::format!(
                    "Parse Error: Unable to parse {} from text: {}",
                    type_name,
                    clean
                ),
            )
        }
    }

    /// Attempts to match `dfdl:textStandardZeroRep` and synthesize a zero `DfdlValue`.
    ///
    /// Applies only to standard base-10 numbers (never zoned or non-base-10). Checks both
    /// the pad-trimmed candidate (collapsing all-`'0'` zero-padded text to `"0"`) and the
    /// untrimmed `self.raw_val_str` against the whitespace-separated DFDL string literal list
    /// in `textStandardZeroRep`.
    ///
    /// # Arguments
    ///
    /// * `val_str` - Scalar text after outer `trim_scalar_text`.
    /// * `simple_type` - Numeric `DfdlSimpleType` determining the zero `DfdlValue` variant.
    ///
    /// # Returns
    ///
    /// `Some(zero_value)` matching `simple_type` if `textStandardZeroRep` matches, or `None`.
    ///
    /// # Edge Cases
    ///
    /// * An empty or whitespace-only `textStandardZeroRep` defines no zero representation and
    ///   immediately yields `None`.
    /// * If `'0'` pad trimming reduced a non-empty all-`'0'` field to `""`, `zero_candidate` is
    ///   restored to `"0"` so `textStandardZeroRep="0"` still matches.
    /// * Decimal/integer types produce `DfdlValue::Decimal("0")`.
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textStandardZeroRep`)
    pub(super) fn try_match_zero_rep(
        &self,
        val_str: &str,
        simple_type: DfdlSimpleType,
    ) -> Option<DfdlValue> {
        let tf = self.text_fmt?;
        // `textStandardZeroRep` only applies to standard base-10 representations
        // (zoned numbers and non-base-10 radices do not consult it).
        if self.base != 10 || tf.text_number_rep == TextNumberRep::Zoned {
            return None;
        }
        let zero_reps = tf.text_standard_zero_rep.as_deref()?;
        // Strip numeric pad characters according to `trim_kind` before matching zero reps,
        // because `val_str` may still carry `textNumberPadCharacter` if generic trimming used `textPadChar`.
        // `Both` and `PadChar` both trim leading and trailing occurrences of `num_pad_char_str`.
        let zero_candidate_raw = match self.trim_kind {
            TextTrimKind::Head => val_str
                .trim_start_matches(|c: char| self.num_pad_char_str.is_some_and(|p| p.contains(c))),
            TextTrimKind::Tail => val_str
                .trim_end_matches(|c: char| self.num_pad_char_str.is_some_and(|p| p.contains(c))),
            TextTrimKind::Both | TextTrimKind::PadChar => {
                val_str.trim_matches(|c: char| self.num_pad_char_str.is_some_and(|p| p.contains(c)))
            }
            TextTrimKind::None => val_str,
        };
        // Preserve `"0"` if numeric `'0'` padding trimmed every character from an all-zero value.
        let zero_candidate = if zero_candidate_raw.is_empty()
            && !val_str.is_empty()
            && self.num_pad_char_str.is_some_and(|p| p.contains('0'))
            && val_str.bytes().all(|b| b == b'0')
        {
            "0"
        } else {
            zero_candidate_raw
        };

        // An empty zero-rep list defines no zero representation (DFDL §13.6).
        // Reuse pre-parsed token sequences from `StaticTextFormatExtras` when available (`P4`),
        // falling back to runtime list splitting only for dynamic/uncompiled values.
        let is_zero = if let Some(compiled) = tf
            .static_extras
            .as_deref()
            .and_then(|e| e.compiled_zero_reps.as_deref())
        {
            compiled.iter().any(|toks| {
                crate::delimiters::match_delim_tokens_against_str(
                    toks,
                    zero_candidate,
                    self.ignore_case,
                ) || crate::delimiters::match_delim_tokens_against_str(
                    toks,
                    self.raw_val_str,
                    self.ignore_case,
                )
            })
        } else {
            !zero_reps.trim().is_empty()
                && (crate::delimiters::match_dfdl_string_literal_list(
                    zero_reps,
                    zero_candidate,
                    self.ignore_case,
                ) || crate::delimiters::match_dfdl_string_literal_list(
                    zero_reps,
                    self.raw_val_str,
                    self.ignore_case,
                ))
        };
        if !is_zero {
            return None;
        }
        // Construct the typed zero `DfdlValue` corresponding to `simple_type`.
        // Integer and float variants emit numeric zeros; canonical decimal/integer types emit `"0"`.
        // Non-numeric simple types return `None` because `textStandardZeroRep` does not apply.
        match simple_type {
            DfdlSimpleType::Int => Some(DfdlValue::Int(0)),
            DfdlSimpleType::Long => Some(DfdlValue::Long(0)),
            DfdlSimpleType::Short => Some(DfdlValue::Short(0)),
            DfdlSimpleType::Byte => Some(DfdlValue::Byte(0)),
            DfdlSimpleType::UnsignedInt => Some(DfdlValue::UnsignedInt(0)),
            DfdlSimpleType::UnsignedLong => Some(DfdlValue::UnsignedLong(0)),
            DfdlSimpleType::UnsignedShort => Some(DfdlValue::UnsignedShort(0)),
            DfdlSimpleType::UnsignedByte => Some(DfdlValue::UnsignedByte(0)),
            DfdlSimpleType::Float => Some(DfdlValue::Float(0.0)),
            DfdlSimpleType::Double => Some(DfdlValue::Double(0.0)),
            DfdlSimpleType::Decimal
            | DfdlSimpleType::Integer
            | DfdlSimpleType::NonNegativeInteger => {
                Some(DfdlValue::Decimal(alloc::string::ToString::to_string("0")))
            }
            _ => None,
        }
    }

    /// Parses and range-checks a signed fixed-width integer (`xs:long`, `xs:int`, `xs:short`, `xs:byte`).
    ///
    /// # Arguments
    ///
    /// * `simple_type` - Target signed integer `DfdlSimpleType` (`Long`, `Int`, `Short`, or `Byte`).
    /// * `val_str` - Trimmed scalar text to parse.
    ///
    /// # Returns
    ///
    /// Typed `DfdlValue` (`Long`, `Int`, `Short`, or `Byte`) on success.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` via `int_parse_err` on syntax/64-bit failure or
    /// `range_err` when the parsed `i64` overflows the narrower target width.
    ///
    /// # Normative References
    ///
    /// * [XML Schema 1.0 Part 2 §3.3.16-3.3.19](https://www.w3.org/TR/xmlschema-2/) (`xs:long`, `xs:int`, `xs:short`, `xs:byte` value bounds)
    pub(super) fn parse_signed_int(
        &self,
        simple_type: DfdlSimpleType,
        val_str: &str,
    ) -> DFDLResult<DfdlValue> {
        let type_name = simple_type.xsd_name();
        // Parse into `i64` first using base, check-policy, and pattern rules.
        let v = self
            .parse_int(val_str)
            .ok_or_else(|| self.int_parse_err(val_str, type_name))?;
        // Narrow the 64-bit signed integer into the exact target XSD subtype width:
        // `Long` fits directly, `Int`/`Short`/`Byte` check 32/16/8-bit signed bounds via `try_from`.
        // Note: fallback arm `_` handles `DfdlSimpleType::Byte`.
        match simple_type {
            DfdlSimpleType::Long => Ok(DfdlValue::Long(v)),
            DfdlSimpleType::Int => i32::try_from(v)
                .map(DfdlValue::Int)
                .map_err(|_| self.range_err(&v, val_str, type_name)),
            DfdlSimpleType::Short => i16::try_from(v)
                .map(DfdlValue::Short)
                .map_err(|_| self.range_err(&v, val_str, type_name)),
            _ => i8::try_from(v)
                .map(DfdlValue::Byte)
                .map_err(|_| self.range_err(&v, val_str, type_name)),
        }
    }

    /// Parses and range-checks an unsigned fixed-width integer (`xs:unsignedLong`..`xs:unsignedByte`).
    ///
    /// Explicitly detects negative numeric bodies (from either `normalized_storage` or base-10
    /// `val_str`) unless the value is `-0` so signedness mismatches produce the expected DFDL
    /// signedness diagnostic before falling through to generic parse errors.
    ///
    /// # Arguments
    ///
    /// * `simple_type` - Target unsigned integer `DfdlSimpleType`.
    /// * `val_str` - Trimmed scalar text to parse.
    ///
    /// # Returns
    ///
    /// Typed unsigned `DfdlValue` (`UnsignedLong`, `UnsignedInt`, `UnsignedShort`, or `UnsignedByte`).
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` on negative non-zero values, syntax errors, or integer
    /// narrowing overflow.
    ///
    /// # Normative References
    ///
    /// * [XML Schema 1.0 Part 2 §3.3.21-3.3.24](https://www.w3.org/TR/xmlschema-2/) (`xs:unsignedLong`..`xs:unsignedByte` value bounds)
    pub(super) fn parse_unsigned_int(
        &self,
        simple_type: DfdlSimpleType,
        val_str: &str,
    ) -> DFDLResult<DfdlValue> {
        let type_name = simple_type.xsd_name();
        // Recognizes numeric bodies (optionally with decimal point / exponent) after a leading `-`
        // so pattern-derived negative values (e.g. `(42)`) are detected in `normalized_storage`.
        // Splits off any `'E'`/`'e'` exponent suffix before inspecting mantissa characters.
        let is_numeric_neg_body = |b: &str| {
            let core = b.split(['E', 'e']).next().unwrap_or(b);
            !core.is_empty()
                && core.bytes().any(|c| c.is_ascii_digit())
                && core.bytes().all(|c| c.is_ascii_digit() || c == b'.')
        };
        // Distinguish negative non-zero numbers from syntax errors for clearer signedness diagnostics:
        // - Check `normalized_storage` for a negative sign synthesized by pattern affixes.
        // - Check raw base-10 `-digits` directly.
        // - Exclude `-0` / `-0.0` (where `parse_uint` returns `Some(0)`) because negative zero is valid `0`.
        let has_neg_num = (self
            .normalized_storage
            .as_deref()
            .and_then(|s| s.strip_prefix('-'))
            .is_some_and(is_numeric_neg_body)
            || (self.base == 10
                && val_str
                    .trim()
                    .strip_prefix('-')
                    .is_some_and(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()))))
            && !(self.base == 10 && self.parse_uint(val_str) == Some(0));
        if has_neg_num {
            // Prefer the normalized negative representation if it begins with `-`; otherwise raw trimmed input.
            let clean = self.clean_num_str(val_str);
            let disp = if clean.starts_with('-') {
                clean
            } else {
                val_str.trim()
            };
            return Err(DFDLError::parse(dfdl_core::ParseKind::ValueOutOfRange,
                &alloc::format!(
                    "Parse Error: Parsed value {} out of range for {}: must match in signedness (xs:unsignedLong or xs:long or a subtype of those)",
                    disp, type_name
                ),
            ));
        }
        let v = self
            .parse_uint(val_str)
            .ok_or_else(|| self.int_parse_err(val_str, type_name))?;
        // Narrow `u64` into `u8`, `u16`, `u32`, or keep as `u64` for `UnsignedLong`
        // (`UnsignedLong` already fits within `u64` returned by `parse_uint`).
        let fits = match simple_type {
            DfdlSimpleType::UnsignedByte => u8::try_from(v).ok().map(DfdlValue::UnsignedByte),
            DfdlSimpleType::UnsignedShort => u16::try_from(v).ok().map(DfdlValue::UnsignedShort),
            DfdlSimpleType::UnsignedInt => u32::try_from(v).ok().map(DfdlValue::UnsignedInt),
            _ => Some(DfdlValue::UnsignedLong(v)),
        };
        // Format range errors differently for non-base-10 (includes decimal + radix) vs base-10
        // (includes the XSD unsigned hierarchy message expected by Daffodil tests).
        fits.ok_or_else(|| {
            if self.base != 10 {
                self.range_err(&v, val_str, type_name)
            } else {
                DFDLError::parse(dfdl_core::ParseKind::ValueOutOfRange,
                    &alloc::format!(
                        "Parsed value {} out of range for {} (xs:unsignedLong or xs:long or a subtype of those)",
                        val_str.trim(),
                        type_name
                    ),
                )
            }
        })
    }

    /// Parses arbitrary-precision `xs:decimal`, `xs:integer`, and `xs:nonNegativeInteger` values.
    ///
    /// Supports both base-10 (with pattern normalization, up to 10,000-digit exponent expansion,
    /// strict/lax zero-fraction checks, and canonical leading-zero stripping) and non-base-10
    /// integers (converted via `u128` or `convert_big_radix_to_dec` for `xs:integer` subtypes).
    ///
    /// # Arguments
    ///
    /// * `simple_type` - `Decimal`, `Integer`, or `NonNegativeInteger`.
    /// * `val_str` - Trimmed scalar text to parse.
    ///
    /// # Returns
    ///
    /// `Ok(DfdlValue::Decimal(canonical_string))` representing the normalized decimal or integer.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` on invalid syntax, out-of-range exponents (over 10,000 digits),
    /// disallowed fractional digits on integer types, or negative non-zero `xs:nonNegativeInteger`.
    ///
    /// # Edge Cases
    ///
    /// * `Strict` policy and `trim_kind == None` preserve outer whitespace in `raw` so pattern
    ///   whitespace validation is not bypassed.
    /// * `xs:positiveInteger`, `xs:nonPositiveInteger`, and `xs:negativeInteger` are diagnosed
    ///   with their exact XSD names by inspecting `self.term.facets()`.
    /// * Virtual decimal point (`V`) and scaling (`P`) patterns (`has_vp`) bypass literal-dot
    ///   pattern checks on integer types.
    /// * Negative zero (`-0`, `-0.0`) normalizes to `"0"` for all types including `xs:nonNegativeInteger`.
    ///
    /// # Normative References
    ///
    /// * [XML Schema 1.0 Part 2 §3.2.3](https://www.w3.org/TR/xmlschema-2/) (`xs:decimal` and `xs:integer` canonical lexical space)
    /// * [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Numeric patterns and `textStandardBase`)
    pub(super) fn parse_decimal_or_integer(
        &self,
        simple_type: DfdlSimpleType,
        val_str: &str,
    ) -> DFDLResult<DfdlValue> {
        // Preserve raw whitespace when strict or when base-10 trimming is `None` so unstripped
        // whitespace is validated by `normalize_text_number_with_compiled` against the pattern.
        let raw = if self.check_policy == TextNumberCheckPolicy::Strict
            || (self.base == 10 && self.trim_kind == TextTrimKind::None)
        {
            val_str
        } else {
            val_str.trim()
        };
        // Infer the most specific XSD integer subtype label from facets for accurate error messages
        // (`positiveInteger`, `nonPositiveInteger`, `negativeInteger` all compile as `Integer` + facets).
        let dec_type_label = match simple_type {
            DfdlSimpleType::NonNegativeInteger => "xs:nonNegativeInteger",
            DfdlSimpleType::Integer => {
                let facets = self.term.facets();
                if self.term.is_positive_integer() {
                    "xs:positiveInteger"
                } else if facets.is_some_and(|f| f.max_inclusive.as_deref() == Some("0")) {
                    "xs:nonPositiveInteger"
                } else if facets.is_some_and(|f| f.max_exclusive.as_deref() == Some("0")) {
                    "xs:negativeInteger"
                } else {
                    "xs:integer"
                }
            }
            _ => "xs:decimal",
        };
        let _ = self.schema;
        // Track whether the compiled pattern uses virtual decimal point (`V`) or scaling (`P`),
        // which shifts digits logically without a literal decimal separator in the input.
        let has_vp = self.compiled_pat_opt.is_some_and(|c| c.has_vp);
        let mut had_dot_before_exp = false;
        let (norm, is_neg) = if self.base == 10 {
            let is_strict = self.check_policy == TextNumberCheckPolicy::Strict;
            // Normalize base-10 input according to separators, grouping, padding, pattern, and exponent.
            if let Some((neg, mut norm_str)) = normalize_text_number_with_compiled(
                raw,
                &NormalizeTextNumberOpts {
                    pattern: self.pattern_opt,
                    compiled_pattern: self.compiled_pat_opt,
                    decimal_sep: &self.dec_sep,
                    grouping_sep: &self.grp_sep,
                    pad_char: self.num_pad_char_str,
                    trim_kind: self.trim_kind,
                    strict: is_strict,
                    exp_rep: self.exp_rep_ref(),
                    ignore_case: self.ignore_case,
                },
            ) {
                // Record whether the mantissa originally contained a decimal point before expansion,
                // because positive exponent scaling (e.g. `1.0E1` -> `10`) can remove the `.`.
                had_dot_before_exp = norm_str
                    .split('E')
                    .next()
                    .unwrap_or(&norm_str)
                    .contains('.');
                if norm_str.contains('E') {
                    // Expand scientific notation up to 10,000 digits to materialize canonical decimal text;
                    // reject extreme exponents to prevent unbounded allocation.
                    norm_str = crate::rounding::expand_exponent_checked(&norm_str, 10_000)
                        .ok_or_else(|| {
                            DFDLError::parse(
                                dfdl_core::ParseKind::ValueOutOfRange,
                                &alloc::format!(
                                    "Parse Error: {}: Unable to parse '{}' (exponent out of range)",
                                    dec_type_label,
                                    raw
                                ),
                            )
                        })?;
                }
                (norm_str, neg)
            } else {
                // Differentiate empty-string failures from non-empty malformed inputs
                // so DFDL diagnostics distinguish missing content from bad syntax.
                let msg = if raw.is_empty() {
                    alloc::format!(
                        "Parse Error: Unable to parse {} from text: '' (empty string)",
                        dec_type_label
                    )
                } else {
                    alloc::format!("Parse Error: {}: Unable to parse '{}'", dec_type_label, raw)
                };
                return Err(DFDLError::parse(
                    dfdl_core::ParseKind::ConversionFailed,
                    &msg,
                ));
            }
        } else {
            // Non-base-10 paths preserve `raw` for sign stripping and radix conversion below.
            let is_neg = raw.starts_with('-');
            (alloc::string::ToString::to_string(raw), is_neg)
        };

        // Strip any remaining leading sign on non-base-10 inputs before radix conversion;
        // base-10 normalization already returned `is_neg` and stripped signs.
        let stripped = if self.base == 10 {
            norm.as_str()
        } else {
            norm.strip_prefix('+')
                .or_else(|| norm.strip_prefix('-'))
                .unwrap_or(&norm)
        };
        // Guard against bare signs (`"+"` or `"-"`) or empty normalized strings;
        // reuse the same empty-vs-malformed error distinction.
        if stripped.is_empty() {
            let msg = if raw.is_empty() {
                alloc::format!(
                    "Parse Error: Unable to parse {} from text: '' (empty string)",
                    dec_type_label
                )
            } else {
                alloc::format!("Parse Error: {}: Unable to parse '{}'", dec_type_label, raw)
            };
            return Err(DFDLError::parse(
                dfdl_core::ParseKind::ConversionFailed,
                &msg,
            ));
        }

        // Convert arbitrary-length non-base-10 integer digits into a base-10 decimal string
        // (using `u128` fast path and falling back to big-integer conversion for wider inputs).
        if self.base != 10 {
            let dec_str = if let Ok(v) = u128::from_str_radix(stripped, self.base) {
                alloc::format!("{}", v)
            } else {
                convert_big_radix_to_dec(stripped, self.base)?
            };
            return Ok(DfdlValue::Decimal(if is_neg {
                alloc::format!("-{}", dec_str)
            } else {
                dec_str
            }));
        }

        // Validate that the normalized base-10 string has at most one `.` and at least one
        // ASCII digit in either the integer or fractional component (rejecting bare `"."`).
        let mut parts = stripped.split('.');
        let int_part = parts.next().unwrap_or("");
        let frac_part = parts.next();
        let has_more_dots = parts.next().is_some();
        // All four conjuncts must hold: single dot, ASCII digits in int/frac, and at least one digit overall.
        let valid_digits = !has_more_dots
            && (int_part.is_empty() || int_part.chars().all(|c| c.is_ascii_digit()))
            && frac_part.is_none_or(|f| f.chars().all(|c| c.is_ascii_digit()))
            && (!int_part.is_empty() || frac_part.is_some_and(|f| !f.is_empty()));
        if !valid_digits {
            return Err(DFDLError::parse(
                dfdl_core::ParseKind::ConversionFailed,
                &alloc::format!(
                    "Parse Error: Unable to parse value '{}' for {} (xs:decimal or xs:integer)",
                    raw,
                    dec_type_label
                ),
            ));
        }

        // Integer types: an all-zero fraction (e.g. "5.000") is the same integer when allowed by pattern.
        // Note: `DfdlSimpleType::Int..Byte` and `Unsigned*` are routed to `parse_signed_int` /
        // `parse_unsigned_int` instead of `parse_decimal_or_integer`.
        let is_int_type = matches!(
            simple_type,
            DfdlSimpleType::Integer | DfdlSimpleType::NonNegativeInteger
        );
        let zero_fraction = frac_part.is_none_or(|f| f.chars().all(|c| c == '0'));
        // Inspect fractional/dot presence using `had_dot_before_exp`, `frac_part`, or `norm.contains('.')`
        // so inputs like `1.0E2` or `5.` are still checked against integer pattern rules.
        if is_int_type && (had_dot_before_exp || frac_part.is_some() || norm.contains('.')) {
            // Non-zero fractional digits or missing integer part (e.g. `.0`) are never valid integers.
            if int_part.is_empty() || !zero_fraction {
                return Err(DFDLError::parse(
                    dfdl_core::ParseKind::PatternMismatch,
                    &alloc::format!(
                        "Parse Error: {}: Unable to parse '{}' (xs:integer)",
                        dec_type_label,
                        raw
                    ),
                ));
            }
            // Virtual decimal point (`V`/`P`) patterns produce implied fractions without strict literal dot checks.
            if self.base == 10 && !has_vp {
                if self.check_policy == TextNumberCheckPolicy::Strict {
                    // Under strict policy, a decimal point in input requires a decimal point in the pattern,
                    // and a trailing dot (`5.`) is only valid if the pattern itself ends with `.`.
                    let pat_has_dot = self
                        .compiled_pat_opt
                        .is_some_and(dfdl_sir::semantic::CompiledNumberPattern::has_decimal);
                    let pat_ends_dot = self
                        .compiled_pat_opt
                        .is_some_and(dfdl_sir::semantic::CompiledNumberPattern::ends_with_dot);
                    if !pat_has_dot || (frac_part == Some("") && !pat_ends_dot) {
                        return Err(DFDLError::parse(dfdl_core::ParseKind::PatternMismatch,
                            &alloc::format!(
                                "Parse Error: {}: Unable to parse '{}' under strict pattern (xs:integer)",
                                dec_type_label, raw
                            ),
                        ));
                    }
                } else if frac_part.is_some() && !self.allow_zero_frac {
                    // Under lax policy, reject fractional text when the compiled pattern explicitly disallows it.
                    return Err(DFDLError::parse(dfdl_core::ParseKind::PatternMismatch,
                        &alloc::format!(
                            "Parse Error: {}: Unable to parse '{}' without fractional pattern (xs:integer)",
                            dec_type_label, raw
                        ),
                    ));
                }
            }
        }
        // Canonicalize integer leading zeros (`0007` -> `7`, `000` -> `0`) and strip empty fractions.
        // Note: fractional trailing zeros are preserved on `xs:decimal` as formatted by `canon`.
        let canon_int = {
            let t = int_part.trim_start_matches('0');
            if t.is_empty() {
                "0"
            } else {
                t
            }
        };
        // Integer types drop any `.000` suffix; decimal types keep non-empty fractional digits.
        let canon = if is_int_type {
            alloc::string::ToString::to_string(canon_int)
        } else if let Some(f) = frac_part.filter(|f| !f.is_empty()) {
            alloc::format!("{}.{}", canon_int, f)
        } else {
            alloc::string::ToString::to_string(canon_int)
        };
        // Check zero value so `-0` and `-0.0` normalize to `"0"` even for `xs:nonNegativeInteger`.
        // For decimal types, all fractional digits must also be `'0'` for the total value to be zero.
        let norm_is_zero = canon_int == "0"
            && (is_int_type || frac_part.is_none_or(|f| f.bytes().all(|b| b == b'0')));
        // Reject negative non-zero values for `xs:nonNegativeInteger`; collapse `-0` to `"0"`.
        if simple_type == DfdlSimpleType::NonNegativeInteger && is_neg {
            if norm_is_zero {
                return Ok(DfdlValue::Decimal(alloc::string::ToString::to_string("0")));
            }
            return Err(DFDLError::parse(
                dfdl_core::ParseKind::ValueOutOfRange,
                &alloc::format!("Parse Error: nonNegativeInteger: Out of Range '{}'", raw),
            ));
        }

        // Apply `-` prefix only when the canonical value is non-zero (`-0.00` stays unsigned);
        // non-negative zero values keep `canon` directly (e.g. `"0"` or `"0.00"`).
        let final_dec = if norm_is_zero {
            canon
        } else if is_neg {
            alloc::format!("-{}", canon)
        } else {
            canon
        };
        Ok(DfdlValue::Decimal(final_dec))
    }
}
