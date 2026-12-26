//! Implicit ISO-8601 and text-calendar parsing dispatch (including `24:00:00` rollover).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use super::pattern_scan::parse_calendar_with_compiled_opts;
use super::timezone::{
    normalize_calendar_tz_for_date, normalize_calendar_tz_for_date_at_hms,
    normalize_timezone_suffix,
};
use super::{
    days_in_month, days_to_ymd, format_iso_year, ymd_to_days, CalendarParseOpts, DfdlSimpleType,
};
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_sir::semantic::CompiledCalendarPattern;

/// Parses a DFDL text calendar string into a canonical XML Schema lexical value using default options.
///
/// Test-only convenience wrapper forwarding to `parse_calendar_from_text_with_opts` with
/// `CalendarParseOpts::default()`.
///
/// # Arguments
/// * `s` - Raw input text (prior to pad trimming).
/// * `pattern_opt` - Optional explicit ICU/LDML calendar pattern (`None` selects implicit ISO mode).
/// * `pad_char` - Optional pad character string used with `trim_kind`.
/// * `trim_kind` - DFDL trimming direction (`None`, `Head`, `Tail`, or `Both`).
/// * `simple_type` - Target calendar simple type (`Date`, `Time`, or `DateTime`).
/// * `check_policy` - Validation policy (`Strict` or `Lax`).
/// * `first_day_of_week` - Schema-configured first day of week for pattern week fields.
///
/// # Returns
/// `Ok(canonical_iso)` on success, or `Err(DFDLError)` (`Parse` or `SchemaDefinition`) on failure.
///
/// # Errors
/// * `DFDLErrorKind::SchemaDefinition` - Invalid `pattern_opt`.
/// * `DFDLErrorKind::Parse` - Empty post-trim text, pattern mismatch, or out-of-range value.
///
/// # Examples
/// ```text
/// // Equivalent to calling `parse_calendar_from_text_with_opts` with `CalendarParseOpts::default()`:
/// parse_calendar_from_text("2024-02-29", None, None, TextTrimKind::None, Date, Strict, Sunday)
/// // -> Ok("2024-02-29")
/// ```
///
/// # Normative References
/// * [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// * [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176)
// Production paths call `parse_calendar_from_text_with_opts` or `_with_compiled_opts` directly so schema options are preserved.
#[cfg(test)]
pub(crate) fn parse_calendar_from_text(
    s: &str,
    pattern_opt: Option<&str>,
    pad_char: Option<&str>,
    trim_kind: dfdl_sir::types::TextTrimKind,
    simple_type: DfdlSimpleType,
    check_policy: dfdl_sir::types::CalendarCheckPolicy,
    first_day_of_week: dfdl_sir::types::CalendarFirstDayOfWeek,
) -> DFDLResult<String> {
    parse_calendar_from_text_with_opts(
        s,
        pattern_opt,
        pad_char,
        simple_type,
        check_policy,
        first_day_of_week,
        CalendarParseOpts {
            trim_kind,
            ..CalendarParseOpts::default()
        },
    )
}

/// Borrowed pattern text paired with an optional pre-compiled [`CompiledCalendarPattern`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct CalendarPatternRef<'a> {
    /// Optional raw `dfdl:calendarPattern` string (`None` or `Some("")` selects implicit ISO mode).
    pub(crate) pattern_opt: Option<&'a str>,
    /// Optional pre-compiled pattern reused when `compiled.raw == pattern_opt`.
    pub(crate) compiled_pattern_opt: Option<&'a CompiledCalendarPattern>,
}

/// Parses a DFDL text calendar string into a canonical XML Schema string with explicit options.
///
/// Compiles `pattern_opt` on demand (when `Some` and non-empty) and delegates to
/// `parse_calendar_from_text_with_compiled_opts`.
///
/// # Arguments
/// * `s` - Raw input text.
/// * `pattern_opt` - Optional explicit calendar pattern; `None` or `Some("")` uses implicit ISO-8601 mode.
/// * `pad_char` - Optional pad character(s) trimmed according to `trim_kind`.
/// * `trim_kind` - DFDL text trimming mode.
/// * `simple_type` - Target `DfdlSimpleType` (`Date`, `Time`, or `DateTime`).
/// * `check_policy` - `Strict` vs `Lax` validation policy.
/// * `first_day_of_week` - First day of week for ICU `w`/`W`/`e`/`c` fields.
/// * `opts` - Calendar options (`default_tz`, `days_in_first_week`, `century_start`, language, DST).
///
/// # Examples
/// ```text
/// // Dynamic pattern compiled on demand when no cached `CompiledCalendarPattern` is available:
/// parse_calendar_from_text_with_opts("03/15/2024", Some("MM/dd/yyyy"), ..., Date, Strict, Sunday, opts)
/// // -> Ok("2024-03-15")
/// ```
///
/// # Returns
/// `Ok(canonical_iso)` on success, or `Err(DFDLError)` (`Parse` or `SchemaDefinition`) on error.
///
/// # Errors
/// * `DFDLErrorKind::SchemaDefinition` - Invalid `pattern_opt` or invalid `opts.default_tz`.
/// * `DFDLErrorKind::Parse` - Empty input, pattern mismatch, invalid civil date/time, DST gap
///   under `Strict`, or `TunableLimitExceeded` for years `> 9999`.
///
/// # Normative References
/// * [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// * [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176)
pub(crate) fn parse_calendar_from_text_with_opts(
    s: &str,
    pattern_opt: Option<&str>,
    pad_char: Option<&str>,
    simple_type: DfdlSimpleType,
    check_policy: dfdl_sir::types::CalendarCheckPolicy,
    first_day_of_week: dfdl_sir::types::CalendarFirstDayOfWeek,
    opts: CalendarParseOpts<'_>,
) -> DFDLResult<String> {
    parse_calendar_from_text_with_compiled_opts(
        s,
        CalendarPatternRef {
            pattern_opt,
            compiled_pattern_opt: None,
        },
        pad_char,
        simple_type,
        check_policy,
        first_day_of_week,
        opts,
    )
}

/// Top-level DFDL text calendar parser supporting both pre-compiled explicit patterns and implicit ISO-8601.
///
/// # Pipeline
/// 1. Validates/borrows `compiled_pattern_opt` (or compiles `pattern_opt` if provided).
/// 2. Trims pad characters per `trim_kind` and whitespace in `Lax` mode (unless `TextTrimKind::None`
///    and the pattern itself begins with literal whitespace). Rejects empty post-trim text.
/// 3. Validates `opts.default_tz` (`dfdl:calendarTimeZone`) up front so invalid time zones emit
///    `SchemaDefinition` errors rather than `Parse` errors.
/// 4. In explicit pattern mode, runs `parse_calendar_with_compiled_opts` (with an ICU4J-parity
///    fallback skipping leading whitespace when `strict_no_trim` is set and the pattern does not
///    start with literal whitespace).
/// 5. In implicit mode, parses `xs:date`, `xs:dateTime`, or `xs:time` lexical forms, enforcing
///    Daffodil's tunable year limit (`0..=9999`), handling `24:00:00` midnight day carry,
///    rolling over overflowing components in `Lax` mode, and applying `default_tz` at the resolved
///    civil date/time.
///
/// # Examples
/// ```text
/// s="2024-02-30",     pattern=None, type=Date,     Lax    -> Ok("2024-03-01")
/// s="2024-02-30",     pattern=None, type=Date,     Strict -> Err(Parse)
/// s="2024-12-31T24:00:00", pattern=None, type=DateTime, Strict -> Ok("2025-01-01T00:00:00")
/// s="10000-01-01",    pattern=None, type=Date,     Lax    -> Err(Parse / TunableLimitExceeded)
/// ```
///
/// # Arguments
/// * `s` - Raw input string from the data stream.
/// * `pattern_opt` - Optional pattern text (`None` or `Some("")` selects implicit mode).
/// * `compiled_pattern_opt` - Optional pre-compiled pattern reused when `raw == pattern_opt`.
/// * `pad_char` - Optional pad character set (`dfdl:textCalendarPadCharacter`).
/// * `trim_kind` - Pad trimming mode (`dfdl:textTrimKind`).
/// * `simple_type` - Target XML Schema calendar type (`Date`, `Time`, `DateTime`).
/// * `check_policy` - `Strict` or `Lax` check policy (`dfdl:calendarCheckPolicy`).
/// * `first_day_of_week` - Schema first day of week (`dfdl:calendarFirstDayOfWeek`).
/// * `opts` - Additional DFDL calendar options (`CalendarParseOpts`).
///
/// # Returns
/// `Ok(canonical_xml_schema_string)` on success.
///
/// # Errors
/// * `DFDLErrorKind::SchemaDefinition` - Invalid `pattern_opt` or invalid `opts.default_tz`.
/// * `DFDLErrorKind::Parse` - Empty value, pattern mismatch, invalid date/time range,
///   non-existent DST gap wall time in `Strict` mode, or `TunableLimitExceeded` for years `> 9999`.
///
/// # Normative References
/// * [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// * [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174)
/// * [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176)
/// * [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub(crate) fn parse_calendar_from_text_with_compiled_opts(
    s: &str,
    pattern_ref: CalendarPatternRef<'_>,
    pad_char: Option<&str>,
    simple_type: DfdlSimpleType,
    check_policy: dfdl_sir::types::CalendarCheckPolicy,
    first_day_of_week: dfdl_sir::types::CalendarFirstDayOfWeek,
    opts: CalendarParseOpts<'_>,
) -> DFDLResult<String> {
    use alloc::string::ToString;

    let CalendarPatternRef {
        pattern_opt,
        compiled_pattern_opt,
    } = pattern_ref;
    let trim_kind = opts.trim_kind;
    // Strict + `TextTrimKind::None` disables implicit whitespace stripping on pattern/implicit values.
    let strict_no_trim = trim_kind == dfdl_sir::types::TextTrimKind::None
        && check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict;
    // Reuse pre-compiled pattern when its raw text matches; otherwise compile and validate for `simple_type`.
    // Matching `c.raw == pat` guards against dynamic DFDL pattern expressions returning a different format.
    let compiled_cow = match (pattern_opt.filter(|p| !p.is_empty()), compiled_pattern_opt) {
        (Some(pat), Some(c)) if c.raw == pat => {
            // Re-validate cached pattern fields against the element's `DfdlSimpleType`
            // (a shared pattern cache entry may be reused across Date, Time, or DateTime elements).
            c.validate_for_type(simple_type)?;
            Some(alloc::borrow::Cow::Borrowed(c))
        }
        (Some(pat), _) => Some(alloc::borrow::Cow::Owned(CompiledCalendarPattern::compile(
            pat,
            Some(simple_type),
        )?)),
        // Empty `""` or `None` pattern triggers implicit XML Schema / ISO-8601 parsing below.
        (None, _) => None,
    };
    // Preserve leading whitespace when `TextTrimKind::None` is combined with a pattern starting in whitespace,
    // ensuring leading literal spaces in the pattern (e.g. `" yyyy"`) remain available to match.
    let starts_with_ws_lit = compiled_cow
        .as_deref()
        .is_some_and(|c| c.starts_with_literal_whitespace);
    // Strip pad characters according to `dfdl:textTrimKind`.
    let mut clean = s;
    if trim_kind != dfdl_sir::types::TextTrimKind::None {
        if let Some(pad) = pad_char {
            if !pad.is_empty() {
                // Trim only the configured ends (`Head`, `Tail`, or `Both`) matching any char in `pad`.
                clean = match trim_kind {
                    dfdl_sir::types::TextTrimKind::Head => {
                        clean.trim_start_matches(|c: char| pad.contains(c))
                    }
                    dfdl_sir::types::TextTrimKind::Tail => {
                        clean.trim_end_matches(|c: char| pad.contains(c))
                    }
                    _ => clean.trim_matches(|c: char| pad.contains(c)),
                };
            }
        }
    }
    // In Lax mode, trim surrounding whitespace unless `TextTrimKind::None` protects a leading whitespace literal.
    // Note that Strict mode leaves whitespace intact (explicit pattern fallback handles leading space per ICU4J).
    if check_policy == dfdl_sir::types::CalendarCheckPolicy::Lax
        && !(trim_kind == dfdl_sir::types::TextTrimKind::None && starts_with_ws_lit)
    {
        clean = clean.trim();
    }
    // Empty text after trimming cannot represent any calendar simple type, even in Lax mode.
    if clean.is_empty() {
        return Err(DFDLError::parse(
            dfdl_core::ParseKind::InvalidCalendarValue,
            &alloc::format!("Parse Error: Empty text value for {:?}", simple_type),
        ));
    }

    // Human-readable XML Schema type label for diagnostic error messages.
    let type_name = match simple_type {
        DfdlSimpleType::Date => "xs:date",
        DfdlSimpleType::Time => "xs:time",
        DfdlSimpleType::DateTime => "xs:dateTime",
        // Fallback label when non-calendar types invoke this helper defensively.
        _ => "calendar",
    };

    // Validate `dfdl:calendarTimeZone` syntax and resolvability up front (SchemaDefinitionError on failure)
    // so invalid schema properties fail deterministically even when every input carries an explicit offset.
    if let Some(dtz) = opts.default_tz {
        crate::calendar::iso::validate_calendar_time_zone(dtz)?;
        // Probe against non-DST winter date `2020-01-01` to ensure `dtz` resolves in TZDB / fixed offset,
        // without triggering false failures from nonexistent DST spring-forward instants.
        if normalize_calendar_tz_for_date(dtz, 2020, 1, 1, false, check_policy).is_none() {
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidCalendarConfig,
                &alloc::format!(
                    "Schema Definition Error: Invalid calendarTimeZone '{}'",
                    dtz
                ),
            ));
        }
    }

    // Explicit pattern branch: delegate to compiled ICU/LDML token parser.
    if let Some(compiled) = compiled_cow.as_deref() {
        if let Some(parsed) = parse_calendar_with_compiled_opts(
            clean,
            compiled,
            simple_type,
            check_policy,
            first_day_of_week,
            opts,
        ) {
            return Ok(parsed);
        } else if strict_no_trim && !starts_with_ws_lit && clean.starts_with(char::is_whitespace) {
            // TDML/ICU4J parity (Aligned_Data.tdml::implicitAlignmentDateT2/TimeT/DateTimeT):
            // ICU SimpleDateFormat skips leading whitespace before explicit calendar patterns
            // even when calendarCheckPolicy="strict" and textTrimKind="none" (trailing space stays rejected).
            if let Some(parsed) = parse_calendar_with_compiled_opts(
                clean.trim_start(),
                compiled,
                simple_type,
                check_policy,
                first_day_of_week,
                opts,
            ) {
                return Ok(parsed);
            }
        }
        // Surface diagnostic Parse Error including both `clean` input and compiled pattern text.
        return Err(DFDLError::parse(
            dfdl_core::ParseKind::PatternMismatch,
            &alloc::format!(
                "Parse Error: Unable to parse {} from text: '{}' with pattern '{}'",
                type_name,
                clean,
                compiled.raw
            ),
        ));
    }

    // Helper closure resolving `opts.default_tz` at a concrete wall-clock instant for implicit mode,
    // distinguishing DST gap rejections (`Parse`) from invalid zone definitions (`SchemaDefinition`).
    let default_tz_norm = |y_dst: i64,
                           m_dst: usize,
                           d_dst: i64,
                           h_dst: u32,
                           min_dst: u32,
                           sec_dst: u32,
                           eff_obs_dst: bool,
                           reject_gap: bool|
     -> DFDLResult<String> {
        if let Some(dtz) = opts.default_tz {
            // Whitespace-only or empty `dfdl:calendarTimeZone=""` disables fallback offset synthesis.
            if !dtz.trim().is_empty() {
                return normalize_calendar_tz_for_date_at_hms(
                    dtz,
                    crate::calendar::tz::CivilDateTime {
                        year: y_dst,
                        month: m_dst,
                        day: d_dst,
                        hour: h_dst,
                        minute: min_dst,
                        second: sec_dst,
                    },
                    eff_obs_dst,
                    reject_gap,
                    check_policy,
                )
                .ok_or_else(|| {
                    // When `reject_gap` is set, a `None` result indicates a non-existent spring-forward
                    // wall clock time in a valid zone; otherwise `dtz` itself could not be resolved.
                    if reject_gap {
                        DFDLError::parse(dfdl_core::ParseKind::General,
                            &alloc::format!(
                                "Parse Error: Non-existent DST wall time in time zone '{}' for '{}'",
                                dtz, s
                            ),
                        )
                    } else {
                        DFDLError::sde(dfdl_core::SdeKind::InvalidCalendarConfig,
                            &alloc::format!("Schema Definition Error: Invalid calendarTimeZone '{}'", dtz),
                        )
                    }
                });
            }
        }
        // Empty/unset `dfdl:calendarTimeZone` yields zoneless canonical XML Schema output (`""`).
        Ok(String::new())
    };

    // Implicit ISO-8601 parsing branch dispatched by XML Schema calendar simple type.
    match simple_type {
        // Implicit XML Schema `xs:date`: `[-]YYYY-MM-DD[Z|±HH:MM]`.
        DfdlSimpleType::Date => {
            // Strip an optional leading '-' sign for negative (BCE) ISO dates before splitting on '-',
            // keeping `parts[0]` aligned with the unsigned year digits.
            let (neg_sign, body) = if let Some(rest) = clean.strip_prefix('-') {
                ("-", rest)
            } else {
                ("", clean)
            };
            // Split on `'-'` to inspect year and month tokens (day+tz is sliced directly below).
            let parts: Vec<&str> = body.split('-').collect();
            let year_str = parts.first().copied().unwrap_or("");
            // Enforce Daffodil tunable year limit `maxValidYear = 9999` before generic syntax rejections
            // so e.g. `10000-01-01` or `-10000-01-01` reports `TunableLimitExceeded` rather than a plain format error.
            if let Ok(y) = year_str.parse::<u64>() {
                if y > 9999 {
                    // Emit fatal `ImplementationLimit` so enclosing PoUs cannot backtrack silently,
                    // while preserving `DFDLErrorCode::TunableLimitExceeded` and message text for TDML parity.
                    let msg = alloc::format!(
                        "Parse Error: Tunable Limit Exceeded Error: Year {} is not within the limits of minValidYear (0) and maxValidYear (9999)",
                        y
                    );
                    return Err(
                        DFDLError::limit(dfdl_core::LimitKind::CalendarYearBounds, &msg)
                            .with_code(dfdl_core::error::DFDLErrorCode::TunableLimitExceeded),
                    );
                }
            }
            // Require at least 3 `-`-separated segments (`parts.len() >= 3` permits a 4th segment when a negative
            // timezone offset like `-05:00` follows the day), 4+ year digits, ASCII digits only, and `u32` range.
            let year_digits_ok = year_str.bytes().all(|b| b.is_ascii_digit());
            if parts.len() < 3
                || year_str.len() < 4
                || !year_digits_ok
                || year_str.parse::<u32>().is_err()
            {
                // Reject malformed year tokens (`2024`, missing month/day hyphens, or non-digit characters).
                return Err(DFDLError::parse(
                    dfdl_core::ParseKind::InvalidCalendarValue,
                    &alloc::format!("Parse Error: Unable to parse xs:date from text: '{}'", s),
                ));
            }
            // Extract month digits and isolate `day_and_tz` directly after `YYYY-MM-`.
            // Guard `is_ascii_digit()` so `.parse::<u32>()` cannot accept signed tokens like `+5`.
            let m_str = parts.get(1).copied().unwrap_or("");
            let m_digits_ok = !m_str.is_empty() && m_str.bytes().all(|b| b.is_ascii_digit());
            let m_res = if m_digits_ok {
                m_str.parse::<u32>().ok()
            } else {
                None
            };
            // Slice past `year_str` + `'-'` + `m_str` + `'-'` by exact byte lengths so negative TZ suffixes
            // (e.g. `-05:00`) stay intact inside `day_and_tz`.
            // Example: `"-0044-03-15-05:00"` -> `body = "0044-03-15-05:00"` -> `day_and_tz = "15-05:00"`.
            let day_and_tz = body
                .get(
                    year_str
                        .len()
                        .saturating_add(1)
                        .saturating_add(m_str.len())
                        .saturating_add(1)..,
                )
                .unwrap_or("");
            // Scan leading ASCII digits of day-of-month; everything after `day_end` is the timezone/trailing slice.
            let day_end = day_and_tz
                .char_indices()
                .find(|(_, c)| !c.is_ascii_digit())
                .map(|(i, _)| i)
                .unwrap_or(day_and_tz.len());
            // Split contiguous day digits from optional timezone suffix (`"15"` / `"-05:00"`).
            let day_str = day_and_tz.get(..day_end).unwrap_or("");
            let tz_part = day_and_tz.get(day_end..).unwrap_or("");
            // Strict XML Schema lexical rules for `xs:date`:
            // - 2-digit month (`MM`) and 2-digit day (`DD`),
            // - no redundant leading zero on >4-digit expanded years (e.g. `02024`),
            // - under `strict_no_trim`, no stray trailing whitespace after date or timezone.
            if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict
                && (m_str.len() != 2
                    || day_str.len() != 2
                    || (year_str.len() > 4 && year_str.starts_with('0'))
                    || (strict_no_trim
                        && !tz_part.is_empty()
                        && (tz_part.trim().is_empty() || tz_part.ends_with(char::is_whitespace))))
            {
                // Enforce canonical fixed field widths and strict trailing-whitespace prohibition.
                return Err(DFDLError::parse(
                    dfdl_core::ParseKind::InvalidCalendarValue,
                    &alloc::format!("Parse Error: Unable to parse xs:date from text: '{}'", s),
                ));
            }
            // Require valid parsed unsigned month and day integers.
            let d_res = day_str.parse::<u32>().ok();
            let (m, d) = match (m_res, d_res) {
                (Some(m), Some(d)) => (m, d),
                _ => {
                    // Emit range diagnostic when month or day failed integer parsing (including empty `day_str`).
                    return Err(DFDLError::parse(dfdl_core::ParseKind::InvalidCalendarValue,
                        &alloc::format!("Parse Error: Unable to parse xs:date from text: '{}' (date value not in valid range)", s),
                    ));
                }
            };
            // Reject `-0000` (XML Schema 1.0 forbids negative sign on year zero).
            let mut y_val = year_str.parse::<i32>().unwrap_or(1970);
            if !neg_sign.is_empty() {
                if y_val == 0 {
                    // Negative zero year `-0000` is invalid in both Strict and Lax XML Schema dates.
                    return Err(DFDLError::parse(
                        dfdl_core::ParseKind::CalendarYearOutOfRange,
                        &alloc::format!("Parse Error: Unable to parse xs:date from text: '{}'", s),
                    ));
                }
                // Negate positive year magnitude for BCE proleptic representation (`-2012` = 2013 BC).
                y_val = y_val.saturating_neg();
            }
            // Validate civil month (`1..=12`) and month-length bounds (including leap Feb 29),
            // rejecting out-of-range dates in Strict mode or rolling over in Lax mode.
            let m_norm = m as usize;
            let d_norm = i64::from(d);
            let is_valid = (1..=12).contains(&m)
                && (1..=days_in_month(i64::from(y_val), m_norm)).contains(&d_norm);
            if !is_valid && check_policy != dfdl_sir::types::CalendarCheckPolicy::Lax {
                // Reject invalid month numbers or days beyond month length under Strict check policy.
                return Err(DFDLError::parse(dfdl_core::ParseKind::InvalidCalendarValue,
                    &alloc::format!("Parse Error: Unable to parse xs:date from text: '{}' (date value not in valid range)", s),
                ));
            }
            let (res_y, res_m, res_d) = if !is_valid {
                // Lax rollover: `ymd_to_days` folds overflow months/days, `days_to_ymd` reconstructs civil date.
                let total_days = ymd_to_days(i64::from(y_val), m_norm, d_norm);
                days_to_ymd(total_days)
            } else {
                // Preserve valid in-bounds civil components without epoch conversion overhead.
                (i64::from(y_val), m_norm, d_norm)
            };
            // Normalize explicit timezone suffix or synthesize `default_tz` at noon (`12:00:00`) with DST.
            // Noon avoids midnight DST gap transitions while preserving the date's standard/daylight offset.
            let tz_out = if tz_part.trim().is_empty() {
                // Zoneless date: resolve `dfdl:calendarTimeZone` (returns `""` if unset).
                default_tz_norm(
                    res_y,
                    res_m,
                    res_d,
                    12,
                    0,
                    0,
                    opts.calendar_observe_dst,
                    false,
                )?
            } else {
                // Explicit suffix: validate XML Schema timezone syntax and range (`Z` or `±HH:MM`).
                normalize_timezone_suffix(tz_part, check_policy).ok_or_else(|| {
                    DFDLError::parse(
                        dfdl_core::ParseKind::InvalidCalendarValue,
                        &alloc::format!("Parse Error: Unable to parse xs:date from text: '{}'", s),
                    )
                })?
            };
            // Format canonical `[-]YYYY-MM-DD[Z|±HH:MM]` output via `format_iso_year`.
            // Safe `try_from` fallback to 1970 is unreachable in practice since year magnitude <= 9999 + Lax carry.
            let y_fmt = format_iso_year(i32::try_from(res_y).unwrap_or(1970));
            Ok(alloc::format!(
                "{}-{:02}-{:02}{}",
                y_fmt,
                res_m,
                res_d,
                tz_out
            ))
        }
        // Implicit ISO-8601 `xs:dateTime`: `<date>T<time>[tz]` (supports `24:00:00` day rollover).
        DfdlSimpleType::DateTime => {
            // Note: time parsing tracks `extra_days` so `"24:00:00"` advances `(dy, dm, dd)` by `+1`.
            // Reject RFC-3339 `-00:00` unknown offset and textual zone names (`GMT`/`UTC`) on implicit `xs:dateTime`,
            // as XML Schema `xs:dateTime` requires numeric `±HH:MM` or `Z` in implicit lexical space.
            // Checked up front across both `Strict` and `Lax` (unlike standalone `xs:time`, where `Lax`
            // allows `normalize_timezone_suffix` to coerce `-00:00`/`GMT`/`UTC` to `+00:00`).
            if clean.ends_with("-00:00")
                || clean.ends_with("-0000")
                || clean.ends_with("-00")
                || clean.ends_with("GMT")
                || clean.ends_with("UTC")
            {
                return Err(DFDLError::parse(
                    dfdl_core::ParseKind::InvalidCalendarValue,
                    &alloc::format!(
                        "Parse Error: Unable to parse xs:dateTime from text: '{}'",
                        s
                    ),
                ));
            }
            // Strict requires `'T'` separator; Lax also accepts a single space `' '` (ISO 8601 convenience).
            // Splitting once leaves any further spaces in `time_str` to be caught or normalized there.
            let (date_str, time_str) =
                if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict {
                    clean.split_once('T')
                } else {
                    clean.split_once('T').or_else(|| clean.split_once(' '))
                }
                .ok_or_else(|| {
                    // Missing `'T'` (or `' '` in Lax) separator between date and time components.
                    DFDLError::parse(
                        dfdl_core::ParseKind::InvalidCalendarValue,
                        &alloc::format!(
                            "Parse Error: Unable to parse xs:dateTime from text: '{}'",
                            s
                        ),
                    )
                })?;
            // Reject any timezone suffix attached to the date component before 'T' (DFDL §13.11 / P1-34),
            // e.g. `2024-01-15+02:00T12:00:00`, by requiring strictly 3 ASCII-digit segments.
            let date_no_lead = date_str.strip_prefix('-').unwrap_or(date_str);
            let mut date_parts = date_no_lead.split('-');
            let date_valid_3_parts = matches!(
                (date_parts.next(), date_parts.next(), date_parts.next(), date_parts.next()),
                (Some(y), Some(m), Some(d), None)
                    if !y.is_empty()
                        && y.bytes().all(|b| b.is_ascii_digit())
                        && !m.is_empty()
                        && m.bytes().all(|b| b.is_ascii_digit())
                        && !d.is_empty()
                        && d.bytes().all(|b| b.is_ascii_digit())
            );
            if !date_valid_3_parts {
                return Err(DFDLError::parse(dfdl_core::ParseKind::InvalidCalendarValue,
                    &alloc::format!("Parse Error: Unable to parse xs:dateTime from text: '{}' (unexpected timezone before 'T')", s),
                ));
            }
            // Parse the date portion zonelessly without re-trimming; `default_tz` is deferred until
            // time parsing and day rollover produce the true final `(dy, dm, dd, hh, mm, ss)`.
            let date_only_opts = CalendarParseOpts {
                default_tz: None,
                days_in_first_week: opts.days_in_first_week,
                century_start: opts.century_start,
                reference_year: opts.reference_year,
                calendar_language: opts.calendar_language,
                calendar_observe_dst: opts.calendar_observe_dst,
                trim_kind: dfdl_sir::types::TextTrimKind::None,
                truncate_to_millis: opts.truncate_to_millis,
            };
            // Recursive implicit `Date` parse yields canonical zoneless `[-]YYYY-MM-DD` (including Lax date carry).
            let date_parsed = parse_calendar_from_text_with_opts(
                date_str,
                None,
                None,
                DfdlSimpleType::Date,
                check_policy,
                first_day_of_week,
                date_only_opts,
            )
            .map_err(|e| {
                // Preserve `TunableLimitExceeded` error code if the year exceeded `maxValidYear`.
                if e.code == Some(dfdl_core::error::DFDLErrorCode::TunableLimitExceeded) {
                    e
                } else {
                    // Wrap underlying date failure with outer `xs:dateTime` context.
                    DFDLError::parse(
                        dfdl_core::ParseKind::CalendarYearOutOfRange,
                        &alloc::format!(
                            "Parse Error: Unable to parse xs:dateTime from text: '{}' ({})",
                            s,
                            e
                        ),
                    )
                }
            })?;
            // Parse time portion, receiving any `24:00:00` or Lax rollover `extra_days`.
            let (time_only_str, extra_days, had_explicit_tz) =
                parse_implicit_time_with_rollover(time_str, s, check_policy, opts).map_err(
                    |e| {
                        // Preserve original error class while adding outer `xs:dateTime` input context.
                        let msg = alloc::format!(
                            "Parse Error: Unable to parse xs:dateTime from text: '{}' ({})",
                            s,
                            e
                        );
                        e.wrap_message(msg)
                    },
                )?;
            // Carry `extra_days` onto the parsed date when midnight (`24:00:00`) or overflow rollover occurred.
            let (final_date, dy, dm, dd) = {
                // Reconstruct signed `(dy, dm, dd)` from canonical `date_parsed` (`[-]YYYY-MM-DD`).
                // Leading `'-'` is stripped prior to splitting so negative BCE years decode with `-dy`.
                let (neg_sign, d_body) = if let Some(rest) = date_parsed.strip_prefix('-') {
                    (true, rest)
                } else {
                    (false, date_parsed.as_str())
                };
                // Split `YYYY-MM-DD` emitted by the recursive `Date` parser above.
                let dp: Vec<&str> = d_body.split('-').collect();
                let dy = dp
                    .first()
                    .and_then(|v| v.parse::<i64>().ok())
                    .unwrap_or(1970);
                // Reapply proleptic negative sign when the original date was BCE.
                let dy = if neg_sign { dy.saturating_neg() } else { dy };
                let dm = dp.get(1).and_then(|v| v.parse::<usize>().ok()).unwrap_or(1);
                let dd = dp.get(2).and_then(|v| v.parse::<i64>().ok()).unwrap_or(1);
                if extra_days > 0 {
                    // Add `extra_days` in epoch-day space to handle month/year/leap-year rollovers accurately.
                    let total_days = ymd_to_days(dy, dm, dd).saturating_add(i64::from(extra_days));
                    let (ry, rm, rd) = days_to_ymd(total_days);
                    // Reformat carried year with 4-digit zero padding and optional `-` sign.
                    let y_fmt = format_iso_year(i32::try_from(ry).unwrap_or(1970));
                    (alloc::format!("{}-{:02}-{:02}", y_fmt, rm, rd), ry, rm, rd)
                } else {
                    // Fast path when no midnight/overflow day carry occurred.
                    (date_parsed, dy, dm, dd)
                }
            };
            // If no explicit timezone was present on `time_str`, resolve `default_tz` at the final wall time,
            // rejecting nonexistent spring-forward DST gaps when `Strict`.
            let tz_append = if !had_explicit_tz {
                // Byte indices `..2`, `3..5`, `6..8` are ASCII-safe because `time_only_str` begins with `HH:MM:SS`.
                let dt_hour = time_only_str
                    .get(..2)
                    .and_then(|hs| hs.parse::<u32>().ok())
                    .unwrap_or(12);
                let dt_min = time_only_str
                    .get(3..5)
                    .and_then(|ms| ms.parse::<u32>().ok())
                    .unwrap_or(0);
                let dt_sec = time_only_str
                    .get(6..8)
                    .and_then(|ss| ss.parse::<u32>().ok())
                    .unwrap_or(0);
                // Resolve schema `dfdl:calendarTimeZone` using rolled-over `(dy, dm, dd)` and canonical `HH:MM:SS`.
                default_tz_norm(
                    dy,
                    dm,
                    dd,
                    dt_hour,
                    dt_min,
                    dt_sec,
                    opts.calendar_observe_dst,
                    check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict,
                )?
            } else {
                // Explicit timezone suffix is already embedded at the end of `time_only_str`.
                String::new()
            };
            // Combine canonical date, `'T'` separator, canonical time, and optional fallback timezone.
            Ok(alloc::format!(
                "{}T{}{}",
                final_date,
                time_only_str,
                tz_append
            ))
        }
        // Implicit XML Schema `xs:time`: `HH:MM:SS[.fff][Z|±HH:MM]`.
        DfdlSimpleType::Time => {
            // Parse implicit `xs:time`; XML Schema `xs:time` discards day carry (e.g. `24:00:00` -> `00:00:00`),
            // and `default_tz` resolves against fixed winter date `2020-01-01 12:00:00` with DST disabled.
            let (time_only_str, _, had_explicit_tz) =
                parse_implicit_time_with_rollover(clean, s, check_policy, opts)?;
            let tz_append = if !had_explicit_tz {
                // Append fallback timezone without DST or gap rejection (`xs:time` has no calendar date).
                default_tz_norm(2020, 1, 1, 12, 0, 0, false, false)?
            } else {
                // Explicit timezone suffix is already included in `time_only_str`.
                String::new()
            };
            Ok(alloc::format!("{}{}", time_only_str, tz_append))
        }
        // Non-calendar simple types pass through trimmed text untouched.
        _ => Ok(clean.to_string()),
    }
}

/// Parses an implicit XML Schema `xs:time` slice (`HH:MM[:SS[.fff]][tz]`) with rollover tracking.
///
/// Splits `clean` at the first character outside `[0-9:.]` into the time core and optional
/// timezone suffix, validates or normalizes the timezone via `normalize_timezone_suffix`,
/// checks `HH:MM:SS` syntax (requiring 3 two-digit parts in `Strict`, allowing `HH:MM` and
/// overflow carry in `Lax`), strips trailing zeros from fractional seconds per canonical
/// XML Schema rules, and converts `24:00:00(.0*)` into `00:00:00` with `extra_days = 1`.
///
/// # Edge Cases
/// * `24:00:00`, `24:00:00.0`, and `24:00:00.000` are valid in both `Strict` and `Lax`,
///   canonicalizing to `"00:00:00"` with `extra_days = 1` (for `xs:dateTime` day carry).
/// * `24:00:01` and `24:00:00.1` fail in `Strict` and carry `+1` day in `Lax`.
/// * A trailing decimal point with zero fraction digits (`"12:00:00."`) is rejected.
/// * Negative-zero offsets (`"-00:00"`, `"-0000"`, `"-00"`) fail non-`Lax` policies.
///
/// # Examples
/// ```text
/// clean="24:00:00.00Z", Strict -> Ok(("00:00:00Z", 1, true))
/// clean="12:30:45.500", Strict -> Ok(("12:30:45.5", 0, false))
/// clean="25:61:61",     Lax    -> Ok(("02:02:01", 1, false))
/// clean="12:30",        Lax    -> Ok(("12:30:00", 0, false))
/// clean="12:30",        Strict -> Err(Parse)
/// ```
///
/// # Arguments
/// * `clean` - Trimmed input time substring (either standalone `xs:time` or post-`'T'` `xs:dateTime`).
/// * `orig` - Original raw input string used in diagnostic `Parse Error` messages.
/// * `check_policy` - `Strict` (exact 2-digit `HH:MM:SS`, `00..=23` or `24:00:00`) vs `Lax`.
/// * `opts` - Calendar options checked for `TextTrimKind::None` trailing-whitespace strictness.
///
/// # Returns
/// `Ok((canonical_time_with_tz, extra_days, had_explicit_tz))` where `extra_days` is the
/// number of days carried forward by `24:00:00` (`1`) or `Lax` time overflow.
///
/// # Errors
/// * `DFDLErrorKind::Parse` - Malformed `HH:MM:SS`, invalid timezone suffix, trailing
///   whitespace under `strict_no_trim`, or out-of-range HMS values in `Strict` mode.
///
/// # Normative References
/// * [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:time` lexical & canonical representation)
/// * [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174)
fn parse_implicit_time_with_rollover(
    clean: &str,
    orig: &str,
    check_policy: dfdl_sir::types::CalendarCheckPolicy,
    opts: CalendarParseOpts<'_>,
) -> DFDLResult<(String, u32, bool)> {
    // Non-Lax policies reject negative-zero UTC offsets (`-00:00`, `-0000`, `-00`)
    // per XML Schema 1.0 timezone rules; Lax lets `normalize_timezone_suffix` map them to `+00:00`.
    if (clean.ends_with("-00:00") || clean.ends_with("-0000") || clean.ends_with("-00"))
        && check_policy != dfdl_sir::types::CalendarCheckPolicy::Lax
    {
        return Err(DFDLError::parse(
            dfdl_core::ParseKind::InvalidCalendarValue,
            &alloc::format!("Parse Error: Unable to parse xs:time from text: '{}'", orig),
        ));
    }
    // At least one `':'` separator is mandatory for implicit `xs:time` (`HH:MM`).
    if !clean.contains(':') {
        return Err(DFDLError::parse(
            dfdl_core::ParseKind::InvalidCalendarValue,
            &alloc::format!("Parse Error: Unable to parse xs:time from text: '{}'", orig),
        ));
    }
    // Split time body from trailing timezone suffix at the first character outside `[0-9:.]`
    // (such as `'Z'`, `'+'`, `'-'`, `' '`, or a textual zone identifier).
    let split_pos = clean
        .char_indices()
        .find(|(_, c)| !c.is_ascii_digit() && *c != ':' && *c != '.')
        .map(|(i, _)| i)
        .unwrap_or(clean.len());
    // Note: `split_pos` is a char boundary yielded by `char_indices()`, so direct slicing is UTF-8 safe.
    let time_no_tz = &clean[..split_pos];
    let tz_suffix = &clean[split_pos..];
    let strict_no_trim = check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict
        && opts.trim_kind == dfdl_sir::types::TextTrimKind::None;
    // Reject stray trailing whitespace when `Strict` + `TextTrimKind::None` is active
    // (either spaces alone after the time or whitespace following a timezone suffix).
    if strict_no_trim
        && !tz_suffix.is_empty()
        && (tz_suffix.trim().is_empty() || tz_suffix.ends_with(char::is_whitespace))
    {
        return Err(DFDLError::parse(
            dfdl_core::ParseKind::InvalidCalendarValue,
            &alloc::format!("Parse Error: Unable to parse xs:time from text: '{}'", orig),
        ));
    }
    // Validate and canonicalize the extracted timezone suffix (empty string when zoneless).
    let norm_tz = normalize_timezone_suffix(tz_suffix, check_policy).ok_or_else(|| {
        DFDLError::parse(dfdl_core::ParseKind::InvalidCalendarValue,
            &alloc::format!("Parse Error: Unable to parse xs:time from text: '{}' (time value not in valid range)", orig),
        )
    })?;
    // Remember whether an explicit timezone was supplied so `DateTime`/`Time` skips `default_tz`.
    let had_explicit_tz = !norm_tz.is_empty();
    // Split `HH:MM[:SS[.fff]]`; Strict requires all 3 colon-separated components while Lax permits `HH:MM`.
    let time_parts: Vec<&str> = time_no_tz.split(':').collect();
    if time_parts.len() < 2
        || time_parts.len() > 3
        || (check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict && time_parts.len() != 3)
    {
        return Err(DFDLError::parse(
            dfdl_core::ParseKind::InvalidCalendarValue,
            &alloc::format!("Parse Error: Unable to parse xs:time from text: '{}'", orig),
        ));
    }
    // Extract hour and minute digit slices; Strict enforces exact 2-digit zero-padded widths.
    let h_str = time_parts.first().copied().unwrap_or("");
    let m_str = time_parts.get(1).copied().unwrap_or("");
    if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict
        && (h_str.len() != 2 || m_str.len() != 2)
    {
        return Err(DFDLError::parse(
            dfdl_core::ParseKind::InvalidCalendarValue,
            &alloc::format!("Parse Error: Unable to parse xs:time from text: '{}'", orig),
        ));
    }
    // Verify ASCII digits exclusively because Rust `parse::<u32>()` otherwise accepts a leading `'+'`.
    let h_res = if h_str.bytes().all(|b| b.is_ascii_digit()) {
        h_str.parse::<u32>().ok()
    } else {
        // Non-digit character inside hour slice invalidates the time value.
        None
    };
    let m_res = if m_str.bytes().all(|b| b.is_ascii_digit()) {
        m_str.parse::<u32>().ok()
    } else {
        // Non-digit character inside minute slice invalidates the time value.
        None
    };
    // Parse seconds and optional fractional seconds, stripping trailing fractional zeros per XSD canonical form.
    let (s_res, frac_str) = if time_parts.len() >= 3 {
        let sec_part = time_parts.get(2).copied().unwrap_or("0");
        if let Some((s_sec, frac)) = sec_part.split_once('.') {
            // Strict requires 2-digit whole seconds (`SS.fff`), and all modes require >= 1 fractional digit.
            if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict && s_sec.len() != 2 {
                // Wrong whole-second width before `.` under Strict mode.
                (None, String::new())
            } else if !frac.is_empty()
                && frac.bytes().all(|b| b.is_ascii_digit())
                && s_sec.bytes().all(|b| b.is_ascii_digit())
            {
                // Strip trailing `'0'` digits from fractional seconds; omit `.` if all zeros remain.
                let trimmed_frac = frac.trim_end_matches('0');
                let canon_frac = if trimmed_frac.is_empty() {
                    String::new()
                } else {
                    alloc::format!(".{}", trimmed_frac)
                };
                // Parse whole seconds (`frac` is kept at arbitrary precision without float rounding).
                (s_sec.parse::<u32>().ok(), canon_frac)
            } else {
                // Reject empty fractions (trailing `.`) or non-digit seconds/fraction characters.
                (None, String::new())
            }
        } else if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict
            && sec_part.len() != 2
        {
            // Without fractional part, Strict still mandates exactly 2 digits for seconds.
            (None, String::new())
        } else if sec_part.bytes().all(|b| b.is_ascii_digit()) {
            // Valid integer seconds with no fractional part.
            (sec_part.parse::<u32>().ok(), String::new())
        } else {
            // Non-digit character in seconds slice fails parsing.
            (None, String::new())
        }
    } else {
        // Lax `HH:MM` omits seconds and defaults them to `00`.
        (Some(0), String::new())
    };
    // Unwrap validated hour, minute, and second integers, or fail with range diagnostic.
    let (h, min, sec) = match (h_res, m_res, s_res) {
        (Some(h), Some(min), Some(sec)) => (h, min, sec),
        _ => {
            return Err(DFDLError::parse(dfdl_core::ParseKind::InvalidCalendarValue,
                &alloc::format!("Parse Error: Unable to parse xs:time from text: '{}' (time value not in valid range)", orig),
            ));
        }
    };
    // XML Schema `24:00:00(.0*)` represents end-of-day midnight (`00:00:00` + 1 day) even in Strict mode;
    // any non-zero minute, second, or fraction above `24:00:00` falls through to range/overflow handling below.
    let frac_all_zero = frac_str.trim_start_matches('.').bytes().all(|b| b == b'0');
    if h == 24 && min == 0 && sec == 0 && frac_all_zero {
        // Canonicalize `24:00:00` to `00:00:00` and signal 1 rollover day to `xs:dateTime`.
        return Ok((
            alloc::format!("00:00:00{}{}", frac_str, norm_tz),
            1,
            had_explicit_tz,
        ));
    }
    // Carry overflowing seconds/minutes/hours in Lax mode; reject out-of-range fields in Strict mode.
    if h > 23 || min > 59 || sec > 59 {
        if check_policy == dfdl_sir::types::CalendarCheckPolicy::Lax {
            // Propagate excess seconds -> minutes -> hours -> full 24h days with checked/saturating math.
            let extra_min = sec.checked_div(60).unwrap_or(0);
            let s_norm = sec.checked_rem(60).unwrap_or(0);
            // Fold minute carry into hours before rolling total hours into days.
            let total_min = min.saturating_add(extra_min);
            let extra_hr = total_min.checked_div(60).unwrap_or(0);
            let m_norm = total_min.checked_rem(60).unwrap_or(0);
            // Accumulate day carry (`extra_days`) and wrap hour modulo 24.
            let total_hr = h.saturating_add(extra_hr);
            let extra_days = total_hr.checked_div(24).unwrap_or(0);
            let h_norm = total_hr.checked_rem(24).unwrap_or(0);
            return Ok((
                alloc::format!(
                    "{:02}:{:02}:{:02}{}{}",
                    h_norm,
                    m_norm,
                    s_norm,
                    frac_str,
                    norm_tz
                ),
                extra_days,
                had_explicit_tz,
            ));
        } else {
            // Reject out-of-range `HH`, `MM`, or `SS` (including `24:00:01+`) in Strict mode.
            return Err(DFDLError::parse(dfdl_core::ParseKind::InvalidCalendarValue,
                &alloc::format!("Parse Error: Unable to parse xs:time from text: '{}' (time value not in valid range)", orig),
            ));
        }
    }
    // Normal in-range time (`00:00:00..=23:59:59[.fff]`) requires zero rollover days.
    Ok((
        alloc::format!("{:02}:{:02}:{:02}{}{}", h, min, sec, frac_str, norm_tz),
        0,
        had_explicit_tz,
    ))
}
