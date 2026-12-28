//! Binary calendar decoding helpers (`packed`, `bcd`, `ibm4690Packed`, `binarySeconds`, `binaryMilliseconds`).
//!
//! # Architecture Role
//!
//! This module sits between raw wire-byte/nibble extraction in `ParserEngine::parse_binary_calendar`
//! and the shared calendar formatting/parsing utilities in `kernel::parser::calendar::parse`.
//! It exposes two decoding pipelines for `xs:date`, `xs:time`, and `xs:dateTime`:
//!
//! ```text
//! wire bytes ─┬─▶ packed / bcd / ibm4690Packed (ASCII digits)
//!             │     └─▶ parse_calendar_from_digits_sir / _plan ─▶ ISO-8601 string
//!             └─▶ binarySeconds / binaryMilliseconds (signed int)
//!                   └─▶ parse_binary_seconds_or_millis_plan    ─▶ ISO-8601 string
//! ```
//!
//! - **Digit-based binary calendars** (`packed`, `bcd`, `ibm4690Packed`): `ParserEngine::parse_calendar_from_digits_sir`
//!   and `ParserEngine::parse_calendar_from_digits_plan` consume unpacked ASCII decimal digit strings,
//!   enforce `dfdl:calendarPattern` and `dfdl:calendarLanguage` rules, normalize digit widths against
//!   `CompiledCalendarPattern::binary_digit_count`, and delegate to `parse_calendar_with_compiled_opts`.
//! - **Epoch-offset binary calendars** (`binarySeconds`, `binaryMilliseconds`):
//!   `ParserEngine::parse_binary_seconds_or_millis_plan` decodes a signed two's-complement integer
//!   from big- or little-endian wire bytes (supporting `0..=8` and `> 8` byte widths), converts it to
//!   milliseconds relative to `dfdl:binaryCalendarEpoch`, and formats the resulting wall-clock timestamp.
//!
//! # Key Invariants
//!
//! - When `dfdl:calendarPatternKind` is `'implicit'`, default patterns are selected by type:
//!   `yyyyMMdd` for `xs:date`, `HHmmss` for `xs:time`, and `yyyyMMddHHmmss` for `xs:dateTime`.
//! - Default `dfdl:calendarTimeZone` is forwarded as `CalendarParseOpts::default_tz` **only** for
//!   `BinaryCalendarRep::Packed`, matching Apache Daffodil TDML ground truth, while timezone syntax
//!   is still validated across all binary calendar representations.
//! - Byte-aligned BCD/packed wire fields whose decoded digit count differs from `binary_digit_count`
//!   are left-padded with `'0'` when shorter or stripped of leading `'0'` padding when longer.
//! - Epoch millisecond arithmetic runs in `i128` to prevent intermediate overflow before enforcing
//!   Daffodil-compatible calendar bounds (`LOWER_BOUND_MILLIS..=UPPER_BOUND_MILLIS`) and valid
//!   Gregorian year limits (`1..=9999`), using Euclidean division for negative pre-epoch offsets.
//! - Built for `no_std` + `alloc` environments; all string formatting and pattern borrowing uses
//!   `alloc::string::String` and `alloc::borrow::Cow` without `std` dependencies.
//!
//! # Caller Contracts
//!
//! - `parse_calendar_from_digits_sir` and `parse_calendar_from_digits_plan` assume `digits` has
//!   already been unpacked from wire nibbles (and any trailing sign nibble validated/stripped) by
//!   `ParserEngine::parse_binary_calendar`.
//! - `parse_binary_seconds_or_millis_plan` accepts the raw wire byte slice extracted according to
//!   the element's `dfdl:length` and `dfdl:byteOrder`, handling arbitrary byte widths `0..=8` and `> 8`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Calendar Properties)
//! - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174) (Calendar Pattern Syntax)
//! - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) (Calendar Pattern Characters)
//! - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Binary Calendar Properties)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:date`, `xs:time`, `xs:dateTime` lexical spaces)

extern crate alloc;
use alloc::string::String;

use super::super::ParserEngine;
use super::parse::{
    days_to_ymd, parse_calendar_with_compiled_opts, parse_xs_date_time_wall_ms, CalendarParseOpts,
};
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::DfdlSimpleType;
use dfdl_core::io::traits::ByteOrder;
use dfdl_sir::semantic::{CalendarPlan, CompiledCalendarPattern, SemanticTerm};

/// Immutable runtime options needed to decode a BCD binary calendar field without borrowing
/// the full `ParserEngine` (used by both the general parser and fused fixed-binary sequence sink).
#[derive(Clone, Copy)]
pub(crate) struct BcdCalendarDecodeOpts<'a> {
    pub(crate) cal: Option<&'a CalendarPlan>,
    pub(crate) simple_type: DfdlSimpleType,
    pub(crate) dynamic_overrides: &'a crate::DynamicPropOverrides,
    pub(crate) reference_year: Option<i32>,
    pub(crate) truncate_datetime_to_millis: bool,
}

/// Decodes a byte-aligned packed-BCD calendar slice into a typed [`DfdlValue`] using the same
/// strict/lax policy, dynamic overrides, and millisecond-truncation rules as `parse_binary_calendar`.
pub(crate) fn decode_bcd_calendar_bytes_with_opts(
    bytes: &[u8],
    opts: BcdCalendarDecodeOpts<'_>,
) -> DFDLResult<dfdl_core::infoset::DfdlValue> {
    use dfdl_core::infoset::{CalendarDate, CalendarDateTime, CalendarTime, DfdlValue};

    let mut stack_digits = [0u8; 64];
    let s = if bytes.len() <= 32 {
        let digit_len = crate::ParserEngine::<'_>::decode_bcd_calendar_digits_stack(
            bytes,
            false,
            opts.simple_type,
            &mut stack_digits,
        )?;
        let digit_slice = core::str::from_utf8(stack_digits.get(..digit_len).unwrap_or(&[]))
            .map_err(|_| {
                DFDLError::parse_static(
                    dfdl_core::ParseKind::InvalidPackedNibble,
                    "Parse Error: Invalid ASCII BCD digit byte",
                )
            })?;
        parse_calendar_from_digits_plan_with_opts(digit_slice, opts)?
    } else {
        let digits =
            crate::ParserEngine::<'_>::decode_bcd_calendar_digits(bytes, false, opts.simple_type)?;
        parse_calendar_from_digits_plan_with_opts(&digits, opts)?
    };

    match opts.simple_type {
        DfdlSimpleType::DateTime => {
            let dt_str = if opts.truncate_datetime_to_millis {
                dfdl_core::infoset::iso_calendar::try_truncate_iso_datetime_to_millis(&s)?
            } else {
                s
            };
            Ok(DfdlValue::DateTime(CalendarDateTime::from(dt_str)))
        }
        DfdlSimpleType::Date => Ok(DfdlValue::Date(CalendarDate::from(s))),
        _ => Ok(DfdlValue::Time(CalendarTime::from(s))),
    }
}

/// Static core behind [`ParserEngine::parse_calendar_from_digits_plan`], shared with the fused
/// fixed-binary sequence parser so `calendarCheckPolicy="lax"` and dynamic overrides match exactly.
pub(crate) fn parse_calendar_from_digits_plan_with_opts(
    digits: &str,
    decode_opts: BcdCalendarDecodeOpts<'_>,
) -> DFDLResult<String> {
    let cal = decode_opts.cal;
    let simple_type = decode_opts.simple_type;
    // Extract pattern mode/string and determine the human-readable type label for error messages.
    // When `cal` is `None`, the parser assumes `calendarPatternKind="implicit"` and no explicit pattern.
    let pat_explicit = cal.is_some_and(|c| c.pattern_kind_explicit);
    let pat_raw = cal.and_then(|c| c.pattern_raw.as_deref());
    let type_name = match simple_type {
        // Map each calendar simple type to its XSD QName string for diagnostics.
        DfdlSimpleType::DateTime => "xs:dateTime",
        DfdlSimpleType::Date => "xs:date",
        DfdlSimpleType::Time => "xs:time",
        // Defensive fallback should a non-calendar simple type ever reach this helper.
        _ => "calendar",
    };
    // DFDL §13.11 requires `dfdl:calendarPattern` to be non-empty whenever `calendarPatternKind="explicit"`.
    // Reject missing or empty patterns immediately before examining `digits` or fast paths.
    if pat_explicit && pat_raw.is_none_or(str::is_empty) {
        return Err(DFDLError::sde_static(
            dfdl_core::SdeKind::InvalidCalendarConfig,
            "Schema Definition Error: dfdl:calendarPattern must be specified when calendarPatternKind is 'explicit'",
        ));
    }
    // Resolve binary representation, runtime-overridable timezone, and runtime-overridable locale.
    let cal_rep = cal.map_or_else(Default::default, |c| c.binary_rep);
    // Runtime `{ expr }` evaluations populate `dynamic_overrides`; fall back to static `CalendarPlan` values.
    let eff_tz = decode_opts
        .dynamic_overrides
        .calendar_time_zone
        .as_deref()
        .or_else(|| cal.and_then(|c| c.time_zone.as_deref()));
    // Only `packed` binary calendars inherit `dfdl:calendarTimeZone` as a default output zone.
    let default_tz = if cal_rep == dfdl_sir::types::BinaryCalendarRep::Packed {
        eff_tz
    } else {
        None
    };
    // Apply the same dynamic-override-first precedence to `dfdl:calendarLanguage`,
    // preferring the canonicalized BCP-47 tag when static (`Lot S4`).
    let calendar_language = decode_opts
        .dynamic_overrides
        .calendar_language
        .as_deref()
        .or_else(|| cal.and_then(|c| c.canonical_language.as_deref().or(c.language.as_deref())));
    // P4: Reuse pre-validated static `calendarLanguage` / `calendarTimeZone` syntax result when
    // no dynamic override is active; IANA/Olson lookup remains at runtime below.
    let no_dyn_locale_tz = decode_opts.dynamic_overrides.calendar_language.is_none()
        && decode_opts.dynamic_overrides.calendar_time_zone.is_none();
    let static_locale_tz_ok = no_dyn_locale_tz && cal.is_some_and(|c| c.static_locale_tz_validated);
    if !static_locale_tz_ok {
        if let Some(lang) = calendar_language {
            if lang != "en" {
                super::validate_calendar_language_syntax(lang)?;
            }
        }
    }

    // Fast path for standard 6-digit UTC/unzoned `xs:time` (`HHmmss` or `hhmmss`) without pattern compilation.
    // Requires: `Time` simple type, no default/non-UTC timezone to emit or convert, exact 6-digit input,
    // and an implicit or standard 6-digit hour-minute-second pattern (repeating empty-explicit guard defensively).
    if simple_type == DfdlSimpleType::Time
        && default_tz.is_none()
        && eff_tz.is_none_or(|tz| tz.is_empty() || tz == "UTC")
        && digits.len() == 6
        && matches!(pat_raw, None | Some("") | Some("HHmmss") | Some("hhmmss"))
        && !(pat_explicit && pat_raw.is_none_or(str::is_empty))
    {
        // Verify every byte is an ASCII decimal digit and decode two-digit hour, minute, and second fields.
        if let [h1, h2, m1, m2, s1, s2] = *digits.as_bytes() {
            if h1.is_ascii_digit()
                && h2.is_ascii_digit()
                && m1.is_ascii_digit()
                && m2.is_ascii_digit()
                && s1.is_ascii_digit()
                && s2.is_ascii_digit()
            {
                // Convert each ASCII digit pair to numeric `0..=99` without overflow.
                // `hh` uses two-digit hour (`00..=23` or `01..=12`); `mm` and `ss` accept `00..=59`.
                let hh = h1
                    .saturating_sub(b'0')
                    .saturating_mul(10)
                    .saturating_add(h2.saturating_sub(b'0'));
                let mm = m1
                    .saturating_sub(b'0')
                    .saturating_mul(10)
                    .saturating_add(m2.saturating_sub(b'0'));
                let ss = s1
                    .saturating_sub(b'0')
                    .saturating_mul(10)
                    .saturating_add(s2.saturating_sub(b'0'));
                // Enforce 1..=12 for 12-hour `hhmmss` vs. 0..=23 for 24-hour `HHmmss`; invalid values fall through.
                let is_12h = pat_raw == Some("hhmmss");
                let valid_hms = mm <= 59
                    && ss <= 59
                    && if is_12h {
                        (1..=12).contains(&hh)
                    } else {
                        hh <= 23
                    };
                // Emit the formatted string immediately when valid; invalid fields fall through to general parsing.
                if valid_hms {
                    // In ISO/XSD 24-hour time without AM/PM marker, 12-hour `12` maps to `00` (midnight).
                    let (out_h1, out_h2) = if is_12h && hh == 12 {
                        (b'0', b'0')
                    } else {
                        (h1, h2)
                    };
                    // Emit canonical `HH:MM:SS` directly into an exact 8-byte buffer.
                    let mut out = String::with_capacity(8);
                    for &b in &[out_h1, out_h2, b':', m1, m2, b':', s1, s2] {
                        out.push(b as char);
                    }
                    return Ok(out);
                }
            }
        }
    }

    // Resolve the precompiled ICU calendar pattern from `CalendarPlan` (explicit or implicit).
    // Zero runtime pattern recompilation occurs here (`SIR-06`); any lowering-time syntax,
    // binary-token, or simple-type error is surfaced directly from `CalendarPlan::pattern_error`.
    let (pattern, compiled_pat): (&str, &CompiledCalendarPattern) = if let Some(explicit_pat) =
        pat_raw.filter(|p| !p.is_empty())
    {
        // Surface any deferred lowering-time validation error first (exact SdeKind/message).
        if let Some(err) = cal.and_then(|c| c.pattern_error.as_deref()) {
            return Err(err.to_dfdl_error());
        }
        let Some(c) = cal
            .and_then(|c| c.compiled_pattern.as_ref())
            .filter(|c| c.raw == explicit_pat)
        else {
            return Err(DFDLError::internal_invariant_static(
                "Internal SIR invariant error: missing precompiled explicit CalendarPlan pattern",
            ));
        };
        // Validate binary-token and simple-type rules if this plan was lowered without a
        // concrete simple type (e.g., untyped synthetic test fixtures).
        if !cal.is_some_and(|plan| plan.pattern_validated_for_type) {
            if matches!(
                cal_rep,
                dfdl_sir::types::BinaryCalendarRep::Packed
                    | dfdl_sir::types::BinaryCalendarRep::Bcd
                    | dfdl_sir::types::BinaryCalendarRep::Ibm4690Packed
            ) {
                let rep_name = match cal_rep {
                    dfdl_sir::types::BinaryCalendarRep::Packed => "packed",
                    dfdl_sir::types::BinaryCalendarRep::Ibm4690Packed => "ibm4690Packed",
                    _ => "bcd",
                };
                c.validate_binary_tokens(simple_type, rep_name)?;
            }
            c.validate_for_type(simple_type)?;
        }
        (explicit_pat, c)
    } else {
        // Implicit binary patterns per DFDL §13.13: precompiled on `CalendarPlan`.
        let Some(c) = cal.and_then(|c| c.implicit_binary_pattern.as_ref()) else {
            return Err(DFDLError::internal_invariant_static(
                "Internal SIR invariant error: missing precompiled implicit binary CalendarPlan pattern",
            ));
        };
        (c.raw.as_str(), c)
    };
    // Normalize decoded digit count against the pattern's expected decimal digit width (`0` disables normalization).
    // Wide byte-aligned BCD/packed fields can contain extra leading zeroes, whereas compact integers may omit them.
    let expected_digits = compiled_pat.binary_digit_count;
    let mut padded;
    let normalized: &str = if expected_digits > 0 && digits.len() < expected_digits {
        // Left-pad short digit sequences (e.g., stripped leading zeroes) with ASCII `'0'`.
        padded = String::with_capacity(expected_digits);
        for _ in 0..expected_digits.saturating_sub(digits.len()) {
            padded.push('0');
        }
        // Append the decoded digits after the zero prefix and borrow the stack-owned `String`.
        padded.push_str(digits);
        &padded
    } else if expected_digits > 0 && digits.len() > expected_digits {
        // Strip excess leading `'0'` padding from wider byte-aligned fields; keep non-zero excess to fail parsing.
        let excess = digits.len().saturating_sub(expected_digits);
        if digits
            .get(..excess)
            .is_some_and(|prefix| prefix.bytes().all(|b| b == b'0'))
        {
            // Slice past verified zero prefix; `unwrap_or(digits)` keeps indexing panic-free.
            digits.get(excess..).unwrap_or(digits)
        } else {
            // Non-zero leading digits mean the wire value genuinely overflows the pattern width.
            digits
        }
    } else {
        // Exact match (or pattern has no fixed digit count): pass slice through unchanged.
        digits
    };
    // Apache Daffodil TDML ground truth (SimpleTypes.tdml / TestFakeTDL.tdml):
    // default calendarTimeZone is applied only for packed binary calendars, not bcd/ibm4690Packed.
    let check_policy = cal.map_or_else(Default::default, |c| c.check_policy);
    // Assemble parser options; binary digit representations never carry text padding (`TextTrimKind::None`).
    // Fallback defaults match DFDL §13.11 (`days_in_first_week = 1`, `century_start = 53`, `observe_dst = true`).
    let opts = CalendarParseOpts {
        default_tz,
        days_in_first_week: cal.map_or(1, |c| c.days_in_first_week),
        century_start: cal.map_or(53, |c| c.century_start),
        reference_year: decode_opts.reference_year,
        calendar_language,
        calendar_observe_dst: cal.is_none_or(|c| c.observe_dst),
        trim_kind: dfdl_sir::types::TextTrimKind::None,
        truncate_to_millis: decode_opts.truncate_datetime_to_millis,
    };
    // Validate `eff_tz` syntax and ensure non-empty zones resolve cleanly on a reference date (`2000-01-01`).
    // Eager validation ensures bad `calendarTimeZone` properties fail even when the input/pattern carries no zone token.
    if let Some(tz) = eff_tz {
        if !static_locale_tz_ok {
            super::validate_calendar_time_zone(tz)?;
        }
        // Skip zone-table lookup for empty/whitespace strings; otherwise verify Olson ID or offset resolves.
        if !tz.trim().is_empty()
            && super::parse::normalize_calendar_tz_for_date(
                tz,
                2000,
                1,
                1,
                opts.calendar_observe_dst,
                check_policy,
            )
            .is_none()
        {
            // Report unknown Olson IDs or out-of-range offsets as Schema Definition Errors.
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidCalendarConfig,
                &alloc::format!("Schema Definition Error: Invalid calendarTimeZone '{}'", tz),
            ));
        }
    }
    // Delegate to the compiled ICU calendar parser and surface a DFDL parse error on mismatch.
    // `first_day_of_week` defaults to `Sunday` (per `CalendarFirstDayOfWeek::default`) when `cal` is `None`.
    if let Some(parsed) = parse_calendar_with_compiled_opts(
        normalized,
        compiled_pat,
        simple_type,
        check_policy,
        cal.map_or_else(Default::default, |c| c.first_day_of_week),
        opts,
    ) {
        // Return the canonical XSD calendar value produced by the ICU pattern parser.
        Ok(parsed)
    } else {
        // Quote original `digits` (not `normalized`) so diagnostics reflect the raw decoded input.
        let msg = alloc::format!(
            "Parse Error: Unable to parse {} from digits '{}' with pattern '{}'",
            type_name,
            digits,
            pattern
        );
        Err(DFDLError::parse(
            dfdl_core::ParseKind::PatternMismatch,
            &msg,
        ))
    }
}

/// Binary calendar parsing entry points on `ParserEngine`.
impl<'a> ParserEngine<'a> {
    /// Parses a binary digit-encoded calendar field (`packed`, `bcd`, or `ibm4690Packed`) using a SIR `SemanticTerm`.
    ///
    /// Resolves the element's lowered `CalendarPlan` from `self.core.schema` and delegates to
    /// `Self::parse_calendar_from_digits_plan`. Separating schema lookup here allows unit tests
    /// and internal callers to supply synthetic `CalendarPlan` values directly without building a
    /// full SIR `SemanticTerm`.
    ///
    /// # Arguments
    ///
    /// - `digits`: Unpacked ASCII decimal digits decoded from the wire nibbles (excluding any trailing sign nibble).
    /// - `term`: Semantic IR term whose `CalendarPlan` supplies pattern, timezone, locale, and check-policy metadata.
    /// - `simple_type`: Target XSD calendar simple type (`Date`, `Time`, or `DateTime`).
    ///
    /// # Returns
    ///
    /// Canonical XML Schema lexical string for the parsed date, time, or dateTime value.
    ///
    /// # Errors
    ///
    /// - `DFDLErrorKind::SchemaDefinition` if `dfdl:calendarPatternKind` is `'explicit'` without a pattern,
    ///   or if `dfdl:calendarPattern`, `dfdl:calendarLanguage`, or `dfdl:calendarTimeZone` is invalid.
    /// - `DFDLErrorKind::Parse` if `digits` does not satisfy the resolved calendar pattern or calendar bounds.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Calendar Properties)
    /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Binary Calendar Representation)
    pub(crate) fn parse_calendar_from_digits_sir(
        &self,
        digits: &str,
        term: &SemanticTerm,
        simple_type: DfdlSimpleType,
    ) -> DFDLResult<String> {
        // Look up the pre-lowered `CalendarPlan` on `self.core.schema`; `None` triggers implicit DFDL defaults.
        self.parse_calendar_from_digits_plan(
            digits,
            term.calendar_plan(self.core.schema),
            simple_type,
        )
    }

    /// Parses an unpacked ASCII decimal digit string into a canonical XSD calendar value using a `CalendarPlan`.
    ///
    /// Delegates to [`parse_calendar_from_digits_plan_with_opts`] with this engine's runtime
    /// calendar overrides, reference year, and millisecond-truncation setting.
    pub(crate) fn parse_calendar_from_digits_plan(
        &self,
        digits: &str,
        cal: Option<&CalendarPlan>,
        simple_type: DfdlSimpleType,
    ) -> DFDLResult<String> {
        parse_calendar_from_digits_plan_with_opts(
            digits,
            BcdCalendarDecodeOpts {
                cal,
                simple_type,
                dynamic_overrides: &self.dynamic_overrides,
                reference_year: self.options.reference_year,
                truncate_datetime_to_millis: self.options.truncate_datetime_to_millis,
            },
        )
    }

    /// Parses a `binarySeconds` or `binaryMilliseconds` wire byte slice into a canonical XSD calendar string.
    ///
    /// Interprets `bytes` as a signed two's-complement integer in `eff_byte_order`, converts it to a
    /// millisecond delta (multiplying by `1000` when `binaryCalendarRep` is `BinarySeconds`), adds it to
    /// `dfdl:binaryCalendarEpoch` (defaulting to `"1970-01-01T00:00:00+00:00"`), validates calendar
    /// bounds (`LOWER_BOUND_MILLIS..=UPPER_BOUND_MILLIS` and Gregorian years `1..=9999`), and formats the
    /// resulting wall-clock timestamp with the epoch's timezone suffix.
    ///
    /// # Decoding & Arithmetic Details
    ///
    /// - **Integer widths**: `0` bytes yields `0`; `1`, `2`, `4`, and `8` bytes decode via native
    ///   signed fixed-width conversions; non-standard widths (`3`, `5`, `6`, `7` bytes) sign-extend
    ///   from the most-significant bit (`byte[0]` for big-endian, `byte[len - 1]` for little-endian);
    ///   slices longer than `8` bytes read the leading `8` bytes.
    /// - **Epoch normalization pipeline**:
    ///
    /// ```text
    /// epoch_wall_ms ──(-UNIX_EPOCH_WALL_MS - epoch_tz_offset_ms)──▶ epoch_unix_ms
    ///                                                                   │ (+ millis_offset)
    ///                                                                   ▼
    /// target_wall_ms ◀──(+UNIX_EPOCH_WALL_MS + epoch_tz_offset_ms)── target_unix_ms
    /// ```
    ///
    /// - **Intermediate `i128` range checks**: Multiplying `i64::MIN`/`i64::MAX` by `1000` (for
    ///   `BinarySeconds`) and adding `epoch_unix_ms` are performed in `i128` so overflow is caught
    ///   deterministically and mapped to Daffodil-compatible lower/upper bounds parse errors.
    /// - **Wall-clock decomposition**: Uses Euclidean division (`div_euclid`/`rem_euclid`) by `1000`
    ///   and `86_400` so negative pre-epoch timestamps decompose into non-negative `frac_ms`
    ///   (`0..1000`) and `sec_in_day` (`0..86400`), rather than truncating toward zero.
    ///
    /// # Arguments
    ///
    /// - `bytes`: Raw wire bytes in `eff_byte_order` (`0..=8` bytes are sign-extended; slices longer than
    ///   8 bytes read the leading 8 bytes).
    /// - `cal`: Optional lowered `CalendarPlan` supplying `binary_rep` and `binary_epoch`.
    /// - `simple_type`: Target XSD calendar type (`DateTime`, `Date`, or `Time`).
    /// - `eff_byte_order`: Effective byte order (`BigEndian` or `LittleEndian`) for multi-byte integer decoding.
    ///
    /// # Returns
    ///
    /// Canonical XML Schema string (`YYYY-MM-DDTHH:MM:SS[.ffffff][tz]`, `YYYY-MM-DD[tz]`, or
    /// `HH:MM:SS[.ffffff][tz]`), where non-zero millisecond fractions are padded to 6 microsecond digits.
    ///
    /// # Errors
    ///
    /// - `DFDLErrorKind::SchemaDefinition` if `dfdl:binaryCalendarEpoch` is malformed or carries an invalid timezone offset.
    /// - `DFDLErrorKind::Parse` if millisecond scaling or epoch addition overflows/exceeds Daffodil's calendar
    ///   bounds, or if the decoded Gregorian year lies outside `1..=9999`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (`binarySeconds`, `binaryMilliseconds`, `binaryCalendarEpoch`)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:dateTime`, `xs:date`, `xs:time` lexical forms)
    pub(crate) fn parse_binary_seconds_or_millis_plan(
        bytes: &[u8],
        cal: Option<&CalendarPlan>,
        simple_type: DfdlSimpleType,
        eff_byte_order: ByteOrder,
    ) -> DFDLResult<String> {
        // Decode `bytes` as a signed two's-complement 64-bit integer in the effective byte order.
        let is_be = eff_byte_order == ByteOrder::BigEndian;
        let raw_val: i64 = match bytes.len() {
            // Empty byte slices evaluate to zero offset from the epoch.
            0 => 0,
            // Single byte sign-extends from `i8` to `i64`.
            1 => (*bytes.first().unwrap_or(&0) as i8) as i64,
            // Two-byte signed integer (`i16`) decoded according to `eff_byte_order` and sign-extended to `i64`.
            2 => {
                // Copy into a stack array via bounds-checked `get(..2)` to avoid direct slice indexing.
                let mut b = [0u8; 2];
                if let Some(sub) = bytes.get(..2) {
                    b.copy_from_slice(sub);
                }
                // Interpret as big-endian or little-endian two's-complement `i16`.
                if is_be {
                    i16::from_be_bytes(b) as i64
                } else {
                    i16::from_le_bytes(b) as i64
                }
            }
            // Four-byte signed integer (`i32`) decoded according to `eff_byte_order` and sign-extended to `i64`.
            4 => {
                // Copy into a stack array via bounds-checked `get(..4)` to avoid direct slice indexing.
                let mut b = [0u8; 4];
                if let Some(sub) = bytes.get(..4) {
                    b.copy_from_slice(sub);
                }
                // Interpret as big-endian or little-endian two's-complement `i32`.
                if is_be {
                    i32::from_be_bytes(b) as i64
                } else {
                    i32::from_le_bytes(b) as i64
                }
            }
            // Full 8-byte signed 64-bit integer (`i64`) decoded directly in `eff_byte_order`.
            8 => {
                // Copy into a stack array via bounds-checked `get(..8)` to avoid direct slice indexing.
                let mut b = [0u8; 8];
                if let Some(sub) = bytes.get(..8) {
                    b.copy_from_slice(sub);
                }
                // Interpret as big-endian or little-endian two's-complement `i64`.
                if is_be {
                    i64::from_be_bytes(b)
                } else {
                    i64::from_le_bytes(b)
                }
            }
            // Non-standard widths (3, 5, 6, 7 bytes): sign-extend from the MSB bit into an 8-byte buffer.
            len if len < 8 => {
                // Locate the byte holding the sign bit (MSB): index `0` in big-endian, last byte in little-endian.
                let check_idx = if is_be { 0 } else { len.saturating_sub(1) };
                let is_neg = (*bytes.get(check_idx).unwrap_or(&0) & 0x80) != 0;
                // Pre-fill unused high-order bytes with `0xFF` (negative) or `0x00` (non-negative).
                let mut b = if is_neg { [0xFF; 8] } else { [0u8; 8] };
                if is_be {
                    // Right-align big-endian bytes so the sign-extension fill occupies the upper bytes.
                    if let Some(dst) = b.get_mut(8usize.saturating_sub(len)..) {
                        dst.copy_from_slice(bytes);
                    }
                    i64::from_be_bytes(b)
                } else {
                    // Left-align little-endian bytes so the sign-extension fill occupies the upper bytes.
                    if let Some(dst) = b.get_mut(..len) {
                        dst.copy_from_slice(bytes);
                    }
                    i64::from_le_bytes(b)
                }
            }
            // Widths exceeding 8 bytes read the leading 8 bytes in the active byte order.
            _ => {
                // Defensive 8-byte slice copy matching the 64-bit `i64` representation ceiling.
                let mut b = [0u8; 8];
                if let Some(sub) = bytes.get(..8) {
                    b.copy_from_slice(sub);
                }
                // Decode the 8-byte window according to `eff_byte_order`.
                if is_be {
                    i64::from_be_bytes(b)
                } else {
                    i64::from_le_bytes(b)
                }
            }
        };

        // Convert the raw integer to a signed `i128` millisecond offset (`BinarySeconds` scales by 1000).
        let cal_rep = cal.map_or_else(Default::default, |c| c.binary_rep);
        let millis_offset: i128 = match cal_rep {
            dfdl_sir::types::BinaryCalendarRep::BinarySeconds => i128::from(raw_val)
                .checked_mul(1000)
                .ok_or_else(|| {
                    // Distinguish negative vs. positive overflow in the Daffodil diagnostic text.
                    let msg = if raw_val < 0 {
                        "Parse Error: milliseconds from the binaryCalendarEpoch is out of range of valid values: millis value less than lower bounds for a Calendar"
                    } else {
                        "Parse Error: milliseconds from the binaryCalendarEpoch is out of range of valid values: millis value greater than upper bounds for a Calendar"
                    };
                    DFDLError::parse_static(dfdl_core::ParseKind::CalendarYearOutOfRange, msg)
                })?,
            // `BinaryMilliseconds` (or fallback) already expresses the offset directly in milliseconds.
            _ => i128::from(raw_val),
        };

        // P4 / R04: Reuse pre-parsed `binaryCalendarEpoch` and timezone offset from `CalendarPlan`.
        let (epoch_wall_ms, tz_str, pre_tz_off) =
            match cal.and_then(|c| c.compiled_binary_epoch.as_ref()) {
                Some(Ok(compiled)) => (
                    compiled.wall_ms,
                    compiled.tz_suffix.as_ref(),
                    Some(compiled.tz_offset_minutes),
                ),
                Some(Err(def_err)) => {
                    return Err(def_err.to_dfdl_error());
                }
                None => {
                    let (w, tz) = parse_xs_date_time_wall_ms(
                        cal.and_then(|c| c.binary_epoch.as_deref())
                            .unwrap_or("1970-01-01T00:00:00+00:00"),
                    )
                    .map_err(|e| {
                        DFDLError::sde(
                            dfdl_core::SdeKind::InvalidCalendarConfig,
                            e.message.as_str(),
                        )
                    })?;
                    (w, tz, None)
                }
            };
        // Convert the epoch's timezone suffix (e.g., `+02:00`) into millisecond offset for UTC normalization.
        let epoch_tz_offset_ms = match pre_tz_off {
            Some(Some(mins)) => i64::from(mins).saturating_mul(60_000),
            Some(None) => 0i64,
            None if tz_str.is_empty() => 0i64,
            None => {
                // Fallback for uncompiled/dynamic epochs.
                let mins = super::parse_tz_offset_minutes(tz_str).ok_or_else(|| {
                    DFDLError::sde(
                        dfdl_core::SdeKind::InvalidCalendarConfig,
                        &alloc::format!(
                            "Schema Definition Error: Invalid binaryCalendarEpoch timezone '{}'",
                            tz_str
                        ),
                    )
                })?;
                i64::from(mins).saturating_mul(60_000)
            }
        };

        // Millisecond offset of `1970-01-01T00:00:00` relative to `0001-01-01T00:00:00` (`719_162 * 86_400_000` ms).
        const UNIX_EPOCH_WALL_MS: i128 = 62_135_596_800_000;
        // Upper and lower Unix-epoch millisecond bounds matching Apache Daffodil / ICU calendar limits.
        // These correspond roughly to +/- 5.8 million years around 1970, matching Java's `Calendar` bounds.
        const UPPER_BOUND_MILLIS: i128 = 183_882_168_921_600_000;
        const LOWER_BOUND_MILLIS: i128 = -184_303_902_528_000_000;

        // Normalize the epoch to UTC Unix milliseconds (`wall_ms - UNIX_EPOCH_WALL_MS - tz_offset_ms`).
        // Checked subtraction guards against extreme synthetic `binaryCalendarEpoch` years overflowing `i128`.
        let epoch_unix_ms = i128::from(epoch_wall_ms)
            .checked_sub(UNIX_EPOCH_WALL_MS)
            .and_then(|v| v.checked_sub(i128::from(epoch_tz_offset_ms)))
            .ok_or_else(|| {
                DFDLError::parse_static(dfdl_core::ParseKind::CalendarYearOutOfRange,
                    "Parse Error: milliseconds from the binaryCalendarEpoch is out of range of valid values",
                )
            })?;
        // Add the wire millisecond delta to the normalized Unix-epoch timestamp with overflow checking.
        let target_unix_ms = epoch_unix_ms.checked_add(millis_offset).ok_or_else(|| {
            // Preserve lower- vs. upper-bound phrasing for `i128` addition saturation.
            let msg = if millis_offset < 0 {
                "Parse Error: milliseconds from the binaryCalendarEpoch is out of range of valid values: millis value less than lower bounds for a Calendar"
            } else {
                "Parse Error: milliseconds from the binaryCalendarEpoch is out of range of valid values: millis value greater than upper bounds for a Calendar"
            };
            DFDLError::parse_static(dfdl_core::ParseKind::CalendarYearOutOfRange, msg)
        })?;

        // Enforce upper and lower Unix-epoch millisecond bounds before converting back to wall-clock time.
        // Bounds are checked in UTC Unix space so timezone shifts on the epoch are accounted for accurately.
        if target_unix_ms > UPPER_BOUND_MILLIS {
            // TDML parity (SimpleTypes.tdml::dateTimeBin11): JVM Long positive overflow of
            // epoch + i64::MAX (> i64::MAX) is reported as lower-bounds error.
            let msg = if target_unix_ms > i128::from(i64::MAX) {
                "Parse Error: milliseconds from the binaryCalendarEpoch is out of range of valid values: millis value less than lower bounds for a Calendar"
            } else {
                "Parse Error: milliseconds from the binaryCalendarEpoch is out of range of valid values: millis value greater than upper bounds for a Calendar"
            };
            // Return the Daffodil-compatible bounds parse error without shifting back to wall time.
            return Err(DFDLError::parse_static(
                dfdl_core::ParseKind::CalendarYearOutOfRange,
                msg,
            ));
        }
        // Reject timestamps earlier than the lower ICU/Daffodil calendar millisecond limit.
        if target_unix_ms < LOWER_BOUND_MILLIS {
            return Err(DFDLError::parse_static(dfdl_core::ParseKind::CalendarYearOutOfRange,
                "Parse Error: milliseconds from the binaryCalendarEpoch is out of range of valid values: millis value less than lower bounds for a Calendar",
            ));
        }
        // Shift the validated UTC Unix milliseconds back into the epoch's wall-clock timezone and narrow to `i64`.
        // Re-applying `epoch_tz_offset_ms` preserves the epoch's local wall-clock time and output suffix `tz_str`.
        let target_wall_ms_i128 = target_unix_ms
            .checked_add(UNIX_EPOCH_WALL_MS)
            .and_then(|v| v.checked_add(i128::from(epoch_tz_offset_ms)))
            .ok_or_else(|| {
                DFDLError::parse_static(dfdl_core::ParseKind::InvalidCalendarValue,
                    "Parse Error: milliseconds from the binaryCalendarEpoch is out of range of valid values",
                )
            })?;
        // Narrow to `i64` for Euclidean division; fail cleanly if wall-clock shifting ever exceeded `i64` range.
        let target_wall_ms = i64::try_from(target_wall_ms_i128).map_err(|_| {
            DFDLError::parse_static(dfdl_core::ParseKind::InvalidCalendarValue,
                "Parse Error: milliseconds from the binaryCalendarEpoch is out of range of valid values",
            )
        })?;

        // Decompose wall-clock milliseconds using Euclidean division so negative timestamps yield non-negative remainders.
        // For example, `-1 ms` decomposes into `total_sec = -1` and `frac_ms = 999` rather than `0` and `-1`.
        let total_sec = target_wall_ms.div_euclid(1000);
        let frac_ms = target_wall_ms.rem_euclid(1000);
        // Split whole seconds into whole days since `days_to_ymd` epoch and seconds within the day (`0..86400`).
        let days = total_sec.div_euclid(86400);
        let sec_in_day = total_sec.rem_euclid(86400);
        // Extract wall-clock hour (`0..24`), minute (`0..60`), second (`0..60`), and Gregorian `(year, month, day)`.
        let hour = sec_in_day / 3600;
        let min = (sec_in_day % 3600) / 60;
        let sec = sec_in_day % 60;
        let (year, month, day) = days_to_ymd(days);

        // Enforce DFDL tunable year limits (`minValidYear = 1`, `maxValidYear = 9999`).
        // Emit fatal `ImplementationLimit` + `TunableLimitExceeded` to match text calendars (`AUD-17`),
        // preserving the message substring for TDML parity.
        if !(1..=9999).contains(&year) {
            return Err(DFDLError::limit(dfdl_core::LimitKind::CalendarYearBounds,
                &alloc::format!(
                    "Parse Error: Tunable Limit Exceeded Error: Year {} is not within the limits of minValidYear (1) and maxValidYear (9999)",
                    year
                ),
            )
            .with_code(dfdl_core::error::DFDLErrorCode::TunableLimitExceeded));
        }

        // Format into canonical XSD infoset syntax, padding non-zero millisecond fractions to 6 digits (`microseconds`).
        // The epoch's timezone string (`tz_str`, e.g. `"+00:00"`, `"Z"`, or `""`) is preserved verbatim on output.
        let formatted = match simple_type {
            DfdlSimpleType::DateTime => {
                // Include `.mmm000` fractional seconds only when sub-second milliseconds are non-zero.
                if frac_ms > 0 {
                    alloc::format!(
                        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}000{}",
                        year,
                        month,
                        day,
                        hour,
                        min,
                        sec,
                        frac_ms,
                        tz_str
                    )
                } else {
                    // Whole-second timestamps omit the decimal point and fractional digits per Daffodil infoset output.
                    alloc::format!(
                        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{}",
                        year,
                        month,
                        day,
                        hour,
                        min,
                        sec,
                        tz_str
                    )
                }
            }
            // `xs:date` emits only the Gregorian date and epoch timezone suffix, discarding time-of-day.
            DfdlSimpleType::Date => {
                alloc::format!("{:04}-{:02}-{:02}{}", year, month, day, tz_str)
            }
            // `xs:time` (and fallback) emits time-of-day with optional 6-digit fractional seconds and epoch timezone.
            _ => {
                if frac_ms > 0 {
                    // Pad 3-digit milliseconds to 6 fractional digits (`microseconds`) for canonical infoset parity.
                    alloc::format!(
                        "{:02}:{:02}:{:02}.{:03}000{}",
                        hour,
                        min,
                        sec,
                        frac_ms,
                        tz_str
                    )
                } else {
                    // Omit fractional seconds when `frac_ms == 0`.
                    alloc::format!("{:02}:{:02}:{:02}{}", hour, min, sec, tz_str)
                }
            }
        };

        // Return the canonical formatted calendar string for insertion into the DFDL infoset.
        Ok(formatted)
    }
}
