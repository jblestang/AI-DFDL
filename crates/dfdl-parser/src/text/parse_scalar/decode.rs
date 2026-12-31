//! Text calendar and numeric scalar decoding methods on [`ParserEngine`].

use super::*;

impl<'a> ParserEngine<'a> {
    /// Decodes a text `xs:dateTime`, `xs:date`, or `xs:time` value using the term's calendar plan.
    ///
    /// Evaluates dynamic `calendarLanguage`, `calendarPattern`, and `calendarTimeZone`
    /// expressions, validates BCP-47/DFDL language syntax, enforces that explicit pattern mode
    /// provides a non-empty `calendarPattern`, and invokes `parse_calendar_from_text_with_compiled_opts`.
    ///
    /// # Arguments
    ///
    /// * `simple_type` - Calendar `DfdlSimpleType` (`DateTime`, `Date`, or `Time`).
    /// * `term` - Semantic term owning the `CalendarPlan` and text format properties.
    /// * `val_str` - Trimmed scalar text representing the calendar value.
    /// * `trim_kind` - Effective `dfdl:textTrimKind` passed to the calendar parser.
    /// * `builder` - Infoset builder context for evaluating dynamic calendar expressions.
    /// * `elem_name` - Optional element name for expression context.
    ///
    /// # Returns
    ///
    /// `DfdlValue::DateTime`, `DfdlValue::Date`, or `DfdlValue::Time` matching `simple_type`.
    ///
    /// # Errors
    ///
    /// * `DFDLErrorKind::SchemaDefinition` when `calendarPatternKind="explicit"` lacks a pattern
    ///   or `calendarLanguage` has invalid syntax.
    /// * `DFDLErrorKind::Parse` when `val_str` does not match the calendar pattern or check policy.
    ///
    /// # Edge Cases
    ///
    /// * Pad character defaults in order: `textCalendarPadCharacter` -> `textPadChar` -> `" "`.
    /// * `days_in_first_week` defaults to `1`, `century_start` to `53`, and `observe_dst` to `true`
    ///   when no `CalendarPlan` is attached to `term`.
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Properties for calendar types with text representation)
    pub(super) fn decode_text_calendar(
        &mut self,
        target: &TextScalarDecodeTarget<'_>,
        val_str: &str,
        builder: &dyn ParseInfosetSink,
    ) -> DFDLResult<DfdlValue> {
        let TextScalarDecodeTarget {
            simple_type,
            term,
            trim_kind,
            elem_name,
        } = *target;
        // Look up optional `CalendarPlan` compiled onto `term`.
        let cal = term.calendar_plan(self.core.schema);
        // Evaluate and syntax-check `dfdl:calendarLanguage` (supports runtime DFDL expressions).
        // Invalid BCP-47/DFDL language tags fail early with `SchemaDefinition` or `Parse`.
        let eval_lang = self.eval_sir_string_prop_opt(
            term,
            dfdl_sir::semantic::DynamicPropertyKey::CalendarLanguage,
            cal.and_then(|c| c.language.as_deref()),
            builder,
            elem_name,
        )?;
        if let Some(ref lang) = eval_lang {
            let prevalidated = cal.is_some_and(|c| {
                c.static_locale_tz_validated && c.language.as_deref() == Some(lang)
            });
            if !prevalidated {
                crate::calendar::validate_calendar_language_syntax(lang)?;
            }
        }
        // Resolve calendar pad character, falling back to generic `textPadChar` or space (`" "`).
        let cal_pad_str = cal
            .and_then(|c| c.text_calendar_pad_character.as_deref())
            .or_else(|| {
                term.text_format(self.core.schema)
                    .map(|tf| tf.text_pad_char.as_str())
            })
            .unwrap_or(" ");
        // Read static `dfdl:calendarPattern` directly (literal-only per GFD.240 §13.11);
        // explicit pattern kind requires a non-empty pattern.
        let eval_cal_pat = cal.and_then(|c| c.pattern_raw.as_deref());
        // Enforce DFDL §13.11 rule: `calendarPatternKind="explicit"` without a non-empty pattern is an SDE.
        let pat_kind_explicit = cal.is_some_and(|c| c.pattern_kind_explicit);
        if pat_kind_explicit && eval_cal_pat.is_none_or(str::is_empty) {
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidCalendarConfig,
                "Schema Definition Error: dfdl:calendarPattern must be specified when calendarPatternKind is 'explicit'",
            ));
        }
        // Evaluate `dfdl:calendarTimeZone` dynamically when configured as an expression.
        let eval_cal_tz = self.eval_sir_string_prop_opt(
            term,
            dfdl_sir::semantic::DynamicPropertyKey::CalendarTimeZone,
            cal.and_then(|c| c.time_zone_raw.as_deref()),
            builder,
            elem_name,
        )?;
        // Assemble calendar parser options with DFDL defaults (`daysInFirstWeek=1`, `centuryStart=53`, `observeDst=true`).
        // Prefer dynamically evaluated timezone (`eval_cal_tz`) over static `cal.time_zone`.
        let opts = CalendarParseOpts {
            default_tz: eval_cal_tz
                .as_deref()
                .or_else(|| cal.and_then(|c| c.time_zone.as_deref())),
            days_in_first_week: cal.map_or(1, |c| c.days_in_first_week),
            century_start: cal.map_or(53, |c| c.century_start),
            reference_year: self.options.reference_year,
            calendar_language: eval_lang.as_deref(),
            calendar_observe_dst: cal.is_none_or(|c| c.observe_dst),
            trim_kind,
            truncate_to_millis: self.options.truncate_datetime_to_millis,
        };
        // Invoke calendar parser with pre-compiled pattern (if static), check policy, and runtime options.
        let parsed = parse_calendar_from_text_with_compiled_opts(
            val_str,
            CalendarPatternRef {
                pattern_opt: eval_cal_pat,
                compiled_pattern_opt: cal.and_then(|c| c.compiled_pattern.as_ref()),
                pattern_error_opt: cal.and_then(|c| c.pattern_error.as_deref()),
            },
            Some(cal_pad_str),
            simple_type,
            cal.map_or_else(Default::default, |c| c.check_policy),
            cal.map_or_else(Default::default, |c| c.first_day_of_week),
            opts,
        )?;
        // Convert the intermediate parsed calendar into the requested `DfdlValue` variant
        // (`_ =>` handles `DfdlSimpleType::Time`).
        match simple_type {
            DfdlSimpleType::DateTime => {
                // Apply opt-in millisecond truncation when `truncate_datetime_to_millis` is enabled.
                let dt_str = if self.options.truncate_datetime_to_millis {
                    dfdl_core::infoset::iso_calendar::try_truncate_iso_datetime_to_millis(&parsed)?
                } else {
                    parsed
                };
                Ok(DfdlValue::DateTime(
                    dfdl_core::infoset::CalendarDateTime::from(dt_str),
                ))
            }
            DfdlSimpleType::Date => Ok(DfdlValue::Date(dfdl_core::infoset::CalendarDate::from(
                parsed,
            ))),
            _ => Ok(DfdlValue::Time(dfdl_core::infoset::CalendarTime::from(
                parsed,
            ))),
        }
    }

    /// Decodes a standard or non-base-10 text numeric scalar into its typed `DfdlValue`.
    ///
    /// Performs schema-level base checks, evaluates dynamic `textStandardDecimalSeparator`,
    /// `textStandardGroupingSeparator`, and `textStandardExponentRep` expressions, validates
    /// separator distinctness at runtime, runs a zero-allocation ASCII integer fast path when
    /// no pattern or zero-rep applies, constructs `TextNumberEvalCtx`, rejects leading signs in
    /// non-base-10 inputs, checks `textStandardZeroRep`, and dispatches to the target parser.
    ///
    /// # Arguments
    ///
    /// * `simple_type` - Numeric `DfdlSimpleType` (`Int`..`Byte`, `Unsigned*`, `Float`, `Double`,
    ///   `Decimal`, `Integer`, `NonNegativeInteger`).
    /// * `term` - Semantic term owning the numeric text format properties and expressions.
    /// * `raw_pair` - `(val_str, raw_val_str)` tuple: trimmed and untrimmed scalar text.
    /// * `trim_kind` - Effective `dfdl:textTrimKind` for this term.
    /// * `builder` - Infoset builder context for evaluating dynamic separator/exponent expressions.
    /// * `elem_name` - Optional element name for expression context.
    ///
    /// # Returns
    ///
    /// `Ok(DfdlValue)` representing the parsed integer, float, double, or canonical decimal.
    ///
    /// # Errors
    ///
    /// * `DFDLErrorKind::SchemaDefinition` if `base != 10` for `Float`/`Double`/`Decimal`, or if
    ///   runtime separators/exponent conflict.
    /// * `DFDLErrorKind::Parse` on invalid syntax, non-base-10 signs, or numeric range overflow.
    /// * `DFDLErrorKind::InternalInvariant` if called with a non-numeric `DfdlSimpleType`.
    ///
    /// # Edge Cases
    ///
    /// * Empty `textStandardGroupingSeparator` in static configuration defaults to `","` so
    ///   unconfigured grouping still matches DFDL defaults.
    /// * The ASCII integer fast path intentionally skips inputs with leading `'+'`, overflow,
    ///   arbitrary-precision integer types (`Integer`/`NonNegativeInteger`), or active
    ///   `textStandardZeroRep` / `textNumberPattern`.
    /// * Non-base-10 inputs are checked for leading `'+'`/`'-'` via `clean_num_str`
    ///   before dispatching to `TextNumberEvalCtx`.
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Standard and non-base-10 text number properties)
    pub(super) fn decode_text_numeric(
        &mut self,
        target: &TextScalarDecodeTarget<'_>,
        raw_pair: (&str, &str),
        builder: &dyn ParseInfosetSink,
    ) -> DFDLResult<DfdlValue> {
        let TextScalarDecodeTarget {
            simple_type,
            term,
            trim_kind,
            elem_name,
        } = *target;
        let (val_str, raw_val_str) = raw_pair;
        let tf = term.text_format(self.core.schema);
        // Default numeric radix is base 10 when no `TextFormatPlan` is attached.
        let base = tf.map_or(10, |t| t.text_standard_base);
        // DFDL restricts non-base-10 (`textStandardBase` != 10) to integer types only;
        // floating-point and arbitrary-precision decimal types cannot use radix 2/8/16.
        if base != 10
            && matches!(
                simple_type,
                DfdlSimpleType::Float | DfdlSimpleType::Double | DfdlSimpleType::Decimal
            )
        {
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::IncompatiblePropertyForType,
                &alloc::format!(
                    "Schema Definition Error: dfdl:textStandardBase=\"{}\" is not allowed for {}",
                    base,
                    simple_type.xsd_name()
                ),
            ));
        }
        // Extract check policy, optional pattern string, and pre-compiled pattern metadata.
        let check_policy = tf.map_or_else(Default::default, |t| t.text_number_check_policy);
        let pattern_opt = tf.and_then(|t| t.text_number_pattern.as_deref());
        // Reuse pre-compiled number pattern metadata from the schema; reject invalid raw patterns (`SF-14`).
        let compiled_pat_cow = dfdl_kernel::shared::numbers::try_resolve_compiled_pattern(
            pattern_opt,
            tf.and_then(|t| t.compiled_number_pattern.as_deref()),
        )?;
        let compiled_pat_opt = compiled_pat_cow.as_deref();
        let text_num_rep = tf.map_or_else(Default::default, |t| t.text_number_rep);
        // Standard base-10 properties (`decimalSeparator`, `groupingSeparator`, `exponentRep`)
        // are evaluated only for `TextNumberRep::Standard` in base 10.
        let uses_standard_base10_number = text_num_rep == TextNumberRep::Standard && base == 10;

        // Resolve `textStandardDecimalSeparator` (evaluating dynamic DFDL expression when present;
        // `require_single_char = true` enforces single-character/DFDL-entity rules).
        use dfdl_sir::semantic::DynamicPropertyKey;
        let dec_sep_static = tf.map_or(".", |t| t.text_standard_decimal_separator.as_str());
        let dec_sep: Cow<'_, str> = if uses_standard_base10_number {
            if let Some(s) = self.eval_dynamic_prop_str(
                term,
                DynamicPropertyKey::TextStandardDecimalSeparator,
                builder,
                elem_name,
            )? {
                Cow::Owned(
                    dfdl_core::properties::entities::decode_and_validate_runtime_number_prop(
                        "textStandardDecimalSeparator",
                        &s,
                        true,
                    )?,
                )
            } else {
                Cow::Borrowed(dec_sep_static)
            }
        } else {
            Cow::Borrowed(dec_sep_static)
        };

        // Resolve `textStandardGroupingSeparator`, defaulting empty static values to `","`.
        let grp_sep_static = tf.map_or("", |t| t.text_standard_grouping_separator.as_str());
        let mut eval_grp_sep_used = false;
        let grp_sep: Cow<'_, str> = if uses_standard_base10_number {
            if let Some(s) = self.eval_dynamic_prop_str(
                term,
                DynamicPropertyKey::TextStandardGroupingSeparator,
                builder,
                elem_name,
            )? {
                eval_grp_sep_used = true;
                Cow::Owned(
                    dfdl_core::properties::entities::decode_and_validate_runtime_number_prop(
                        "textStandardGroupingSeparator",
                        &s,
                        true,
                    )?,
                )
            } else if grp_sep_static.is_empty() {
                Cow::Borrowed(",")
            } else {
                Cow::Borrowed(grp_sep_static)
            }
        } else if grp_sep_static.is_empty() {
            Cow::Borrowed(",")
        } else {
            Cow::Borrowed(grp_sep_static)
        };

        // Resolve `textStandardExponentRep` dynamically unless already overridden by a caller scope.
        let eval_exp_rep = if uses_standard_base10_number
            && self.dynamic_overrides.text_standard_exponent_rep.is_none()
        {
            match self.eval_dynamic_prop_str(
                term,
                DynamicPropertyKey::TextStandardExponentRep,
                builder,
                elem_name,
            )? {
                Some(s) => Some(
                    dfdl_core::properties::entities::decode_and_validate_runtime_number_prop(
                        "textStandardExponentRep",
                        &s,
                        false,
                    )?,
                ),
                None => None,
            }
        } else {
            None
        };
        // Prefer dynamically evaluated exponent rep; fall back to SIR effective property.
        let exp_rep: Option<Cow<'_, str>> = eval_exp_rep
            .map(Cow::Owned)
            .or_else(|| self.eff_exponent_rep_sir(term).map(Cow::Borrowed));

        let ignore_case = term.framing.ignore_case;
        // Ensure runtime decimal/grouping separators and exponent markers remain mutually distinct
        // (DFDL §13.6 forbids ambiguous overlap between explicitly specified separators).
        // `eval_grp_sep_used` ensures a dynamically evaluated grouping separator is checked even
        // when the static `textStandardGroupingSeparator` was empty.
        if uses_standard_base10_number {
            let static_extras = tf.and_then(|t| t.static_extras.as_deref());
            let no_dyn_num_sep = !self.core.fused_telemetry.force_general_exec
                && !term
                    .framing
                    .dynamic_props
                    .contains(dfdl_sir::semantic::DynamicPropertyKey::TextStandardDecimalSeparator)
                && !term.framing.dynamic_props.contains(
                    dfdl_sir::semantic::DynamicPropertyKey::TextStandardGroupingSeparator,
                )
                && !term
                    .framing
                    .dynamic_props
                    .contains(dfdl_sir::semantic::DynamicPropertyKey::TextStandardExponentRep);
            if no_dyn_num_sep {
                if let Some(err) = static_extras.and_then(|e| e.static_number_sep_error.as_ref()) {
                    return Err(err.to_dfdl_error());
                }
            }
            if !(no_dyn_num_sep && static_extras.is_some_and(|e| e.static_number_sep_validated)) {
                let dec_sep_explicit =
                    tf.is_some_and(|t| t.text_standard_decimal_separator_explicit);
                let grp_sep_explicit =
                    tf.is_some_and(|t| t.text_standard_grouping_separator_explicit);
                dfdl_sir::semantic::validate_runtime_text_standard_distinctness_for_term(
                    self.core.schema,
                    term,
                    (!dec_sep.is_empty()).then_some((&dec_sep, dec_sep_explicit)),
                    (!grp_sep_static.is_empty() || eval_grp_sep_used)
                        .then_some((&grp_sep, grp_sep_explicit)),
                    exp_rep.as_deref(),
                )?;
            }

            // Fast path for plain ASCII integer literals when neither pattern nor `textStandardZeroRep` applies.
            // Note: leading `+` falls through to the general path so strict/lax `+` sign rules apply cleanly,
            // and overflow falls through to `TextNumberEvalCtx` so DFDL-formatted range errors are produced.
            if pattern_opt.is_none()
                && !val_str.is_empty()
                && tf
                    .and_then(|t| t.text_standard_zero_rep.as_deref())
                    .is_none_or(str::is_empty)
            {
                let val_bytes = val_str.as_bytes();
                // Unsigned fast path requires purely ASCII digits; signed fast path also permits leading `-`.
                let is_ascii_uint = val_bytes.iter().all(u8::is_ascii_digit);
                let is_ascii_sint = is_ascii_uint
                    || val_bytes.strip_prefix(b"-").is_some_and(|rest| {
                        !rest.is_empty() && rest.iter().all(u8::is_ascii_digit)
                    });
                if is_ascii_sint {
                    // Dispatch fixed-width signed and unsigned integer types directly via std `parse`.
                    // Note: arbitrary-precision `Integer` / `NonNegativeInteger` intentionally skip this
                    // fast path so leading zeros are canonicalized (e.g. `"007"` -> `"7"`).
                    // If `val_str.parse::<T>()` fails (for example due to integer overflow), execution
                    // falls through to `TextNumberEvalCtx` so consistent range diagnostics are emitted.
                    match simple_type {
                        // Signed 32/64/16/8-bit fast paths (accept optional leading `-` via `is_ascii_sint`).
                        DfdlSimpleType::Int => {
                            if let Ok(v) = val_str.parse::<i32>() {
                                return Ok(DfdlValue::Int(v));
                            }
                        }
                        DfdlSimpleType::Long => {
                            if let Ok(v) = val_str.parse::<i64>() {
                                return Ok(DfdlValue::Long(v));
                            }
                        }
                        DfdlSimpleType::Short => {
                            if let Ok(v) = val_str.parse::<i16>() {
                                return Ok(DfdlValue::Short(v));
                            }
                        }
                        DfdlSimpleType::Byte => {
                            if let Ok(v) = val_str.parse::<i8>() {
                                return Ok(DfdlValue::Byte(v));
                            }
                        }
                        // Unsigned 32/64/16/8-bit fast paths require `is_ascii_uint` (no leading `-`).
                        DfdlSimpleType::UnsignedInt if is_ascii_uint => {
                            if let Ok(v) = val_str.parse::<u32>() {
                                return Ok(DfdlValue::UnsignedInt(v));
                            }
                        }
                        DfdlSimpleType::UnsignedLong if is_ascii_uint => {
                            if let Ok(v) = val_str.parse::<u64>() {
                                return Ok(DfdlValue::UnsignedLong(v));
                            }
                        }
                        DfdlSimpleType::UnsignedShort if is_ascii_uint => {
                            if let Ok(v) = val_str.parse::<u16>() {
                                return Ok(DfdlValue::UnsignedShort(v));
                            }
                        }
                        DfdlSimpleType::UnsignedByte if is_ascii_uint => {
                            if let Ok(v) = val_str.parse::<u8>() {
                                return Ok(DfdlValue::UnsignedByte(v));
                            }
                        }
                        // Decimal, float, double, and arbitrary-precision integers fall through below.
                        _ => {}
                    }
                }
            }
        }

        // Resolve numeric pad character only when trimming or PadChar padding is configured.
        // Prefer `textNumberPadCharacter` over the generic `textPadChar`.
        let num_pad_char_str = if trim_kind != TextTrimKind::None
            || term.framing.text_pad_kind == TextPadKind::PadChar
        {
            tf.and_then(|t| t.text_number_pad_character.as_deref())
                .or_else(|| tf.map(|t| t.text_pad_char.as_str()))
        } else {
            None
        };
        // Pre-normalize unsigned and arbitrary-precision decimal/integer types so signedness
        // and range diagnostics can report canonical negative forms (e.g. from pattern `(123)`).
        // Signed fixed-width integers and floats skip this extra normalization pass.
        let needs_normalized_storage = uses_standard_base10_number
            && !matches!(
                simple_type,
                DfdlSimpleType::Int
                    | DfdlSimpleType::Long
                    | DfdlSimpleType::Short
                    | DfdlSimpleType::Byte
                    | DfdlSimpleType::Float
                    | DfdlSimpleType::Double
            );
        let normalized_storage = if needs_normalized_storage {
            // Normalize once here using the resolved strictness, separators, pad char, and exponent rep.
            normalize_text_number_with_compiled(
                val_str,
                &NormalizeTextNumberOpts {
                    pattern: pattern_opt,
                    compiled_pattern: compiled_pat_opt,
                    decimal_sep: &dec_sep,
                    grouping_sep: &grp_sep,
                    pad_char: num_pad_char_str,
                    trim_kind,
                    strict: check_policy == TextNumberCheckPolicy::Strict,
                    exp_rep: exp_rep.as_deref(),
                    ignore_case,
                },
            )
            // Prepend `'-'` when `normalize_text_number_with_compiled` reports `is_neg` via pattern affixes.
            .map(|(is_neg, body)| {
                if is_neg && !body.starts_with('-') {
                    alloc::format!("-{}", body)
                } else {
                    body
                }
            })
        } else {
            None
        };

        // Construct the shared evaluation context for zero-rep matching and type parsing.
        // - `nan_rep` / `inf_rep`: static special-float tokens from `TextFormatPlan`.
        // - `allow_zero_frac`: defaults to `true` when no pattern is compiled; otherwise
        //   mirrors `CompiledNumberPattern::allows_zero_fraction`.
        // - `normalized_storage`: populated for unsigned/decimal types to preserve
        //   pattern-derived negative signs in error diagnostics.
        // - `raw_val_str`: pre-trim text preserved for `textStandardZeroRep` matching.
        let ctx = TextNumberEvalCtx {
            schema: self.core.schema,
            term,
            text_fmt: tf,
            check_policy,
            trim_kind,
            pattern_opt,
            compiled_pat_opt,
            base,
            dec_sep,
            grp_sep,
            exp_rep,
            nan_rep: tf.and_then(|t| t.text_standard_nan_rep.as_deref()),
            inf_rep: tf.and_then(|t| t.text_standard_infinity_rep.as_deref()),
            ignore_case,
            num_pad_char_str,
            allow_zero_frac: compiled_pat_opt.is_none_or(|c| c.allows_zero_fraction),
            normalized_storage,
            raw_val_str,
        };

        // Enforce DFDL rule forbidding leading '+' or '-' signs in non-base-10 representations.
        // Uses `clean_num_str` so trimmed outer whitespace does not mask a leading sign in lax mode.
        let clean_num_str = ctx.clean_num_str(val_str);
        if base != 10 && (clean_num_str.starts_with('+') || clean_num_str.starts_with('-')) {
            return Err(DFDLError::parse(
                dfdl_core::ParseKind::ConversionFailed,
                &alloc::format!(
                    "Parse Error: Non-base 10 representation cannot contain leading sign: '{}'",
                    clean_num_str
                ),
            ));
        }

        // Check `dfdl:textStandardZeroRep` before general numeric parsing so custom zero tokens
        // (such as `"-"` or `"NIL"`) map directly to typed zero.
        if let Some(zero_val) = ctx.try_match_zero_rep(val_str, simple_type) {
            return Ok(zero_val);
        }

        // Dispatch to the numeric parser corresponding to `simple_type`.
        match simple_type {
            // Fixed-width signed integers (`i32`, `i64`, `i16`, `i8`).
            DfdlSimpleType::Int
            | DfdlSimpleType::Long
            | DfdlSimpleType::Short
            | DfdlSimpleType::Byte => ctx.parse_signed_int(simple_type, val_str),
            // Fixed-width unsigned integers (`u32`, `u64`, `u16`, `u8`).
            DfdlSimpleType::UnsignedInt
            | DfdlSimpleType::UnsignedLong
            | DfdlSimpleType::UnsignedShort
            | DfdlSimpleType::UnsignedByte => ctx.parse_unsigned_int(simple_type, val_str),
            // Single-precision IEEE 754 float; `into_f32` converts finite/Inf/NaN or returns `None` on overflow.
            // Note: `parse_float` returns `None` for syntax/pattern mismatches, while `into_f32`
            // handles finite magnitude conversion into `f32`.
            DfdlSimpleType::Float => ctx
                .parse_float(val_str)
                .and_then(ParsedFloat::into_f32)
                .map(DfdlValue::Float)
                .ok_or_else(|| {
                    DFDLError::parse(
                        dfdl_core::ParseKind::PatternMismatch,
                        &alloc::format!(
                            "Parse Error: Unable to parse xs:float from text: '{}'",
                            val_str
                        ),
                    )
                }),
            // Double-precision IEEE 754 float; `into_f64` converts `ParsedFloat` to `f64` or fails on out-of-range.
            DfdlSimpleType::Double => ctx
                .parse_float(val_str)
                .and_then(ParsedFloat::into_f64)
                .map(DfdlValue::Double)
                .ok_or_else(|| {
                    DFDLError::parse(
                        dfdl_core::ParseKind::ValueOutOfRange,
                        &alloc::format!(
                            "Parse Error: Unable to parse xs:double from text: '{}'",
                            val_str
                        ),
                    )
                }),
            // Arbitrary-precision decimal and integer types stored in canonical lexical form.
            DfdlSimpleType::Decimal
            | DfdlSimpleType::Integer
            | DfdlSimpleType::NonNegativeInteger => {
                ctx.parse_decimal_or_integer(simple_type, val_str)
            }
            // Defensive guard: non-numeric simple types must be routed to string/boolean/calendar arms.
            _ => Err(DFDLError::internal_invariant_static(
                "Unexpected non-numeric simple type in text numeric decoder",
            )),
        }
    }
}
