//! Stage 1 LDML calendar pattern scanning and orchestration.

extern crate alloc;
use alloc::string::String;

use super::pattern_resolve::resolve_calendar_fields_to_iso;
use super::timezone::consume_calendar_tz_prefix;
use super::{first_day_to_iso, CalendarParseOpts, DfdlSimpleType};
use crate::calendar::locale::{
    match_day_period, match_era_name, match_month_name, match_quarter_wide_for_lang,
    match_weekday_name,
};
use dfdl_sir::semantic::{CalendarPatternToken, CompiledCalendarPattern};

/// Intermediate field accumulators populated by Stage 1 (`scan_calendar_pattern_fields`)
/// and reconciled into canonical XSD lexical output by Stage 2 (`resolve_calendar_fields_to_iso`).
pub(super) struct ParsedCalendarFields<'a> {
    pub(super) text: &'a str,
    pub(super) year: Option<i32>,
    pub(super) ext_year: Option<i32>,
    pub(super) week_year: Option<i32>,
    pub(super) month: Option<u32>,
    pub(super) quarter: Option<u32>,
    pub(super) day: Option<u32>,
    pub(super) day_of_year: Option<u32>,
    pub(super) week_of_year: Option<u32>,
    pub(super) week_of_month: Option<u32>,
    pub(super) dow_in_month: Option<u32>,
    pub(super) target_dow: Option<u32>,
    pub(super) julian_day: Option<i64>,
    pub(super) hour: Option<u32>,
    pub(super) hour_kind: Option<char>,
    pub(super) minute: Option<u32>,
    pub(super) second: Option<u32>,
    pub(super) ms_in_day: Option<u32>,
    pub(super) frac_str: String,
    pub(super) has_frac_sec: bool,
    pub(super) has_ampm: bool,
    pub(super) is_pm: bool,
    pub(super) ampm_after_hour: bool,
    pub(super) is_bc: bool,
    pub(super) has_era_token: bool,
    pub(super) tz_str: String,
    pub(super) tz_raw_token: Option<&'a str>,
    pub(super) strict_no_trim: bool,
}

/// Parses a calendar string against an uncompiled ICU/LDML pattern with default options.
///
/// Convenience test wrapper that delegates to `parse_calendar_with_pattern_opts` using
/// `CalendarParseOpts::default()`.
///
/// # Examples
/// ```text
/// parse_calendar_with_pattern("2024-02-29", "yyyy-MM-dd", Date, Strict, Sunday)
///   -> Some("2024-02-29")
/// ```
///
/// # Arguments
/// * `text` - Input calendar text to parse (must fully match `pattern` aside from lax trimming).
/// * `pattern` - Raw ICU/LDML calendar pattern string (compiled leniently).
/// * `simple_type` - Target XML Schema simple type (`Date`, `Time`, or `DateTime`).
/// * `check_policy` - Validation strictness (`Strict` vs `Lax`).
/// * `first_day_of_week` - Schema-configured first day of the week for `w`/`W`/`e`/`c` fields.
///
/// # Returns
/// `Some(canonical_iso)` when parsing and validation succeed, or `None` otherwise.
///
/// # Errors
/// Returns `None` on pattern mismatch, contradictory cross-field values under `Strict`,
/// or unconsumed trailing non-whitespace characters.
///
/// # Normative References
/// * [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175)
#[cfg(test)]
pub(crate) fn parse_calendar_with_pattern(
    text: &str,
    pattern: &str,
    simple_type: DfdlSimpleType,
    check_policy: dfdl_sir::types::CalendarCheckPolicy,
    first_day_of_week: dfdl_sir::types::CalendarFirstDayOfWeek,
) -> Option<String> {
    // Forward to `_opts` variant with standard DFDL/ICU defaults.
    parse_calendar_with_pattern_opts(
        text,
        pattern,
        simple_type,
        check_policy,
        first_day_of_week,
        CalendarParseOpts::default(),
    )
}

/// Parses a calendar string against an uncompiled ICU/LDML pattern using explicit property options.
///
/// Compiles `pattern` with `CompiledCalendarPattern::parse_lenient` (skipping schema-level
/// type validation) and forwards to `parse_calendar_with_compiled_opts`.
///
/// # Examples
/// ```text
/// parse_calendar_with_pattern_opts("24-05-01", "yy-MM-dd", Date, Strict, Monday, opts_century_53)
///   -> Some("2024-05-01")
/// ```
///
/// # Arguments
/// * `text` - Input calendar text slice.
/// * `pattern` - Raw ICU/LDML pattern string.
/// * `simple_type` - Target calendar simple type (`Date`, `Time`, or `DateTime`).
/// * `check_policy` - `Strict` or `Lax` calendar validation policy.
/// * `first_day_of_week` - First day of the week used for week/day-of-week computations.
/// * `opts` - Additional DFDL calendar options (`century_start`, `default_tz`, locale, etc.).
///
/// # Returns
/// `Some(canonical_iso)` on match and validation success, or `None` on failure.
///
/// # Edge Cases
/// Because `CompiledCalendarPattern::parse_lenient` is used, this test helper intentionally skips
/// schema-level field-type validation (for example matching time fields on a `Date` pattern).
///
/// # Normative References
/// * [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// * [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175)
#[cfg(test)]
pub(crate) fn parse_calendar_with_pattern_opts(
    text: &str,
    pattern: &str,
    simple_type: DfdlSimpleType,
    check_policy: dfdl_sir::types::CalendarCheckPolicy,
    first_day_of_week: dfdl_sir::types::CalendarFirstDayOfWeek,
    opts: CalendarParseOpts<'_>,
) -> Option<String> {
    // Lenient compilation skips schema-time `simple_type` checks so tests can exercise arbitrary tokens.
    let compiled = dfdl_kernel::shared::calendar::parse_calendar_pattern_lenient(pattern);
    parse_calendar_with_compiled_opts(
        text,
        &compiled,
        simple_type,
        check_policy,
        first_day_of_week,
        opts,
    )
}

/// Parses calendar text against a pre-compiled ICU/LDML pattern using resolved DFDL options.
///
/// Executes a two-stage pipeline:
/// 1. **Token scan**: Walks `compiled.tokens` sequentially, consuming prefixes from `text`
///    and recording parsed fields (years, month/quarter, day/day-of-year/week/weekday,
///    Julian day, hour/minute/second/fraction/ms-in-day, era, AM/PM, and timezone token).
///    Numeric fields use lookahead (`next_digit`) to bound digit consumption only when the
///    immediately following pattern token is also numeric (enabling abutted formats such as
///    `yyyyMMdd`).
/// 2. **Field reconciliation & formatting**: Resolves era (`G`) and 2-digit century pivot,
///    validates or synthesizes civil `(year, month, day)` from Julian day (`g`), day-of-year
///    (`D`), week-of-year (`w`), week-of-month (`W`), ordinal weekday-in-month (`F`), or
///    weekday (`E`/`e`/`c`), folds AM/PM (`a`) and milliseconds-in-day (`A`), applies `Lax`
///    overflow rollover or `Strict` bounds/consistency checks, resolves time zones (including
///    DST rules on the final civil timestamp), and formats the canonical XML Schema output.
///
/// # Field Reconciliation Order
/// ```text
/// G + y/Y/u/r  -->  y (proleptic year; default 1970)
/// g            -->  (y, month, day) via ICU Julian Day offset 1,721,426
/// D / w / W / F / E|e|c  -->  synthesizes missing day (and month/year)
/// Q|q          -->  validates month or synthesizes quarter start month (1,4,7,10)
/// a + H|h|K|k  -->  resolves 12-hour vs 24-hour clock into 0..=23+
/// A            -->  decomposes ms-in-day into HMS + ms (cross-checked in Strict)
/// Lax / Strict -->  carries overflow or rejects out-of-range / inconsistent fields
/// tz / default_tz  -->  resolves final civil instant offset (with DST & gap check)
/// ```
///
/// # Edge Cases & ICU/Daffodil Parity Notes
/// * Token order independence: fields like `'D'`, `'Q'`, `'a'`, and timezones may appear before
///   or after year/month/date tokens, so leap-year bounds, quarter agreement, and DST offsets
///   are deferred until Stage 2 after all tokens are scanned.
/// * Hour `'k'` (`1..=24`) maps `24 -> 0` on the same date, whereas `'h'` (`1..=12`) without `'a'`
///   defaults `12 -> 0` (midnight AM) per ICU4J `SimpleDateFormat`.
/// * Week numbering uses locale/schema `dfdl:calendarFirstDayOfWeek` and
///   `dfdl:calendarDaysInFirstWeek` so boundary dates near Jan 1 / Dec 31 may belong to
///   week-year `Y - 1` or `Y + 1`.
///
/// # Examples
/// ```text
/// pattern="yyyyMMdd"           input="20240229"      -> Some("2024-02-29")
/// pattern="G y-MM-dd"          input="BC 2013-03-01" -> Some("-2012-03-01")
/// pattern="yyyy-MM-dd hh:mm a" input="2024-06-01 12:30 PM" -> Some("2024-06-01T12:30:00")
/// ```
///
/// # Arguments
/// * `text` - Input text slice (already pad-trimmed by the caller when applicable).
/// * `compiled` - Pre-compiled `CompiledCalendarPattern` token sequence.
/// * `simple_type` - Target DFDL simple type (`Date`, `DateTime`, or `Time`).
/// * `check_policy` - `Strict` (reject invalid/contradictory fields) or `Lax` (roll over).
/// * `first_day_of_week` - Schema `dfdl:calendarFirstDayOfWeek` for week numbering and `e`/`c`.
/// * `opts` - Resolved `CalendarParseOpts` (default TZ, first-week threshold, century pivot,
///   language tag, DST flag, and trim kind).
///
/// # Returns
/// `Some(canonical_iso_string)` matching `xs:date`, `xs:dateTime`, or `xs:time`, or `None` if
/// any token fails to match, trailing unconsumed non-whitespace characters remain (or any
/// trailing characters remain when `strict_no_trim` is active), or validation/overflow fails.
///
/// # Normative References
/// * [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// * [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175)
/// * [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html)
pub(crate) fn parse_calendar_with_compiled_opts(
    text: &str,
    compiled: &CompiledCalendarPattern,
    simple_type: DfdlSimpleType,
    check_policy: dfdl_sir::types::CalendarCheckPolicy,
    first_day_of_week: dfdl_sir::types::CalendarFirstDayOfWeek,
    opts: CalendarParseOpts<'_>,
) -> Option<String> {
    let fields =
        scan_calendar_pattern_fields(text, compiled, check_policy, first_day_of_week, opts)?;
    resolve_calendar_fields_to_iso(fields, simple_type, check_policy, first_day_of_week, opts)
}

/// Scans `text` sequentially against compiled LDML tokens (Stage 1).
fn scan_calendar_pattern_fields<'a>(
    mut text: &'a str,
    compiled: &CompiledCalendarPattern,
    check_policy: dfdl_sir::types::CalendarCheckPolicy,
    first_day_of_week: dfdl_sir::types::CalendarFirstDayOfWeek,
    opts: CalendarParseOpts<'_>,
) -> Option<ParsedCalendarFields<'a>> {
    // Date-related field accumulators populated during the token scan.
    // Calendar year from `'y'` or `'r'`, adjusted by `century_start` when 2-digit and by era `G`.
    let mut year: Option<i32> = None;
    // Extended proleptic year from `'u'` (already signed astronomically; not flipped by `is_bc`).
    let mut ext_year: Option<i32> = None;
    // Week-based year from `'Y'` (ISO/locale week-numbering year, may differ from `year` near Jan 1).
    let mut week_year: Option<i32> = None;
    // 1-based month (`1..=12` in Strict; may exceed 12 in Lax before normalization).
    let mut month: Option<u32> = None;
    // 1-based calendar quarter (`1..=4` from `'Q'` or `'q'`).
    let mut quarter: Option<u32> = None;
    // 1-based day of month (`'d'`).
    let mut day: Option<u32> = None;
    // 1-based ordinal day of year (`'D'`, `1..=366`).
    let mut day_of_year: Option<u32> = None;
    // 1-based week of year (`'w'`, `1..=53`).
    let mut week_of_year: Option<u32> = None;
    // Week of month (`'W'`, `0..=6`).
    let mut week_of_month: Option<u32> = None;
    // 1-based occurrence of weekday within the month (`'F'`, e.g., `2` for 2nd Monday).
    let mut dow_in_month: Option<u32> = None;
    // Normalized 1-based ISO-8601 target weekday (`1` = Monday .. `7` = Sunday) from `'E'`/`'e'`/`'c'`.
    let mut target_dow: Option<u32> = None;
    // Modified Julian Day count from `'g'` (epoch offset `1_721_426` relative to `0001-01-01`).
    let mut julian_day: Option<i64> = None;
    // Time-of-day field accumulators (`hour_kind` tracks `'H'|'h'|'K'|'k'` for AM/PM rules).
    let mut hour: Option<u32> = None;
    // Distinguishes 24h (`H`/`k`) vs 12h (`h`/`K`) clock semantics during Stage 2 AM/PM resolution.
    let mut hour_kind: Option<char> = None;
    // Minute (`'m'`) and whole second (`'s'`) accumulators; Lax mode carries values `>= 60`.
    let mut minute: Option<u32> = None;
    let mut second: Option<u32> = None;
    // Milliseconds elapsed since midnight (`'A'`, `0..=86_399_999` in Strict mode).
    let mut ms_in_day: Option<u32> = None;
    // Canonical fractional seconds suffix (e.g. `".123000"`) formatted for XML Schema output.
    let mut frac_str = String::new();
    // Tracks whether an explicit `'S'` token was seen so `'A'` knows whether to synthesize or cross-check ms.
    let mut has_frac_sec = false;
    // Day-period (`a`) and era (`G`) state flags.
    let mut has_ampm = false;
    let mut is_pm = false;
    // True when `'a'` appeared after the most recent hour token (ICU4J overrides `'H'` with 0/12).
    let mut ampm_after_hour = false;
    // True when `'G'` matched a BC/BCE designator.
    let mut is_bc = false;
    let mut has_era_token = false;
    // Timezone suffix buffer (`tz_raw_token` keeps original slice for DST re-evaluation).
    let mut tz_str = String::new();
    let mut tz_raw_token: Option<&str> = None;
    // Strict + `TextTrimKind::None` forbids consuming extra trailing/leading whitespace.
    let strict_no_trim = check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict
        && opts.trim_kind == dfdl_sir::types::TextTrimKind::None;
    // BCP-47 locale tag passed to localized month/weekday/era/day-period tables.
    let target_locale = opts.calendar_language;

    // Token sequence and era-presence metadata computed when compiling the pattern.
    let tokens = compiled.tokens.as_slice();
    let pattern_has_era = compiled.has_era;

    // Stage 1: Consume `text` sequentially against each compiled LDML pattern token.
    for (tok_idx, tok) in tokens.iter().enumerate() {
        // Look ahead one token to decide whether numeric parsing must stop at `count` digits
        // so abutted numeric tokens (e.g. `yyyyMMddHHmmss`) do not greedily swallow neighbors.
        let next_tok = tokens.get(tok_idx.saturating_add(1));
        let next_digit = next_tok.is_some_and(CalendarPatternToken::is_numeric_field);
        match tok {
            CalendarPatternToken::QuotedLiteral(lit) => {
                // Single-quoted literal sequences (even spaces) must match byte-for-byte.
                text = text.strip_prefix(lit.as_str())?;
            }
            CalendarPatternToken::LiteralChar(ch) => {
                // Unquoted literal characters match literally; in Lax mode, whitespace literals
                // also tolerate zero or more whitespace characters (`trim_start`).
                if let Some(stripped) = text.strip_prefix(*ch) {
                    // Exact single-character literal match.
                    text = stripped;
                } else if ch.is_whitespace()
                    && check_policy == dfdl_sir::types::CalendarCheckPolicy::Lax
                {
                    // Lax mode collapses extra or missing whitespace around whitespace pattern literals.
                    text = text.trim_start();
                } else {
                    // Non-matching literal aborts pattern match immediately.
                    return None;
                }
            }
            CalendarPatternToken::Field { ch: 'g', count } => {
                // Modified Julian Day (`g`): accepts optional leading '-' for pre-epoch dates
                // (4713 BC and earlier), capped at `count` if abutted or 10 digits if separated.
                let sign_len = if text.starts_with('-') {
                    1usize
                } else {
                    0usize
                };
                let after_sign = text.get(sign_len..).unwrap_or("");
                let max_digits = if next_digit { *count } else { 10 };
                // Count consecutive ASCII digits up to the abutted/unabutted cap.
                let digit_len = after_sign
                    .chars()
                    .take(max_digits)
                    .take_while(|c| c.is_ascii_digit())
                    .count();
                // Modified Julian Day (`g`): supports optional `'-'` sign; up to `count` digits when abutted.
                if digit_len == 0 {
                    // Fail cleanly on missing digits or a lone `'-'` sign.
                    return None;
                }
                // Split signed integer slice safely on UTF-8 boundary and parse as `i64`.
                let (part, rest) = text.split_at_checked(sign_len.saturating_add(digit_len))?;
                let jd: i64 = part.parse().ok()?;
                julian_day = Some(jd);
                text = rest;
            }
            CalendarPatternToken::Field {
                ch: p_ch @ ('w' | 'W' | 'F'),
                count,
            } => {
                // Week-of-year (`w`), week-of-month (`W`), or day-of-week-in-month (`F`).
                // Bound digit scan by `count` only if the next token is numeric
                // so separated widths like `w` can parse both 1-digit (`"5"`) and 2-digit (`"52"`) weeks.
                let max_digits = if next_digit {
                    // Abutted numeric field: cap at exact pattern width `count`.
                    *count
                } else if *count <= 2 {
                    // Non-abutted 1- or 2-letter field allows up to 2 digits (e.g. `1..=53`).
                    2
                } else {
                    // Wider patterns (`www`+) allow up to 4 zero-padded digits.
                    4
                };
                // Extract greedy ASCII digits within `max_digits` (1 byte per ASCII digit).
                let num_len = text
                    .chars()
                    .take(max_digits)
                    .take_while(|c| c.is_ascii_digit())
                    .count();
                // Reject if no digits are present at the current cursor.
                if num_len == 0 {
                    return None;
                }
                // Split matched digit prefix and parse unsigned ordinal; range check runs in Stage 2c/2f.
                let (part, rest) = text.split_at_checked(num_len)?;
                let val: u32 = part.parse().ok()?;
                // Route parsed integer to the matching week/ordinal accumulator.
                match *p_ch {
                    'w' => week_of_year = Some(val),
                    'W' => week_of_month = Some(val),
                    'F' => dow_in_month = Some(val),
                    _ => {}
                }
                // Advance remaining input slice past the consumed digits.
                text = rest;
            }
            CalendarPatternToken::Field {
                ch: 'e' | 'c',
                count,
            } => {
                // Local (`e`) or stand-alone (`c`) day-of-week: text names for width >= 3,
                // or 1-based numeric index relative to `first_day_of_week` for width 1..=2.
                if *count >= 3 {
                    // Textual weekday name returns ISO weekday `1..=7` directly regardless of `first_day_of_week`.
                    let (dow, dow_len) = match_weekday_name(text, target_locale, *count)?;
                    target_dow = Some(dow);
                    // Advance cursor by matched UTF-8 byte length (`dow_len`).
                    let (_, rest) = text.split_at_checked(dow_len)?;
                    text = rest;
                } else {
                    // Numeric local weekday (`1` = `first_day_of_week`, ..., `7`).
                    // Unabutted parses up to 2 digits so `Lax` can tolerate zero-padded `"01"`.
                    let max_digits = if next_digit { *count } else { 2 };
                    let num_len = text
                        .chars()
                        .take(max_digits)
                        .take_while(|c| c.is_ascii_digit())
                        .count();
                    // Fail when no leading ASCII digits exist for the numeric weekday field.
                    if num_len == 0 {
                        return None;
                    }
                    // Slice and parse the raw 1-based local weekday index.
                    let (part, rest) = text.split_at_checked(num_len)?;
                    let dow_raw = part.parse::<u32>().ok()?;
                    // Strict mode forbids local weekday numbers outside `[1..=7]`.
                    if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict
                        && !(1..=7).contains(&dow_raw)
                    {
                        return None;
                    }
                    // Rotate 1-based local weekday into 1-based ISO weekday (`1` = Monday .. `7` = Sunday).
                    // Subtracting 1 from both `fdow_iso` and `dow_raw` yields 0-based weekday offsets before `% 7`.
                    // Example: if `first_day_of_week` is Sunday (7) and `dow_raw` is 1 -> `(6 + 0) % 7 + 1 = 7`.
                    let fdow_iso = first_day_to_iso(first_day_of_week);
                    let mapped = fdow_iso
                        .saturating_sub(1)
                        .saturating_add(i64::from(dow_raw))
                        .saturating_sub(1)
                        .rem_euclid(7)
                        .saturating_add(1);
                    target_dow = Some(mapped as u32);
                    // Advance input cursor past consumed weekday digits.
                    text = rest;
                }
            }
            CalendarPatternToken::Field {
                ch: y_char @ ('y' | 'Y' | 'u' | 'r'),
                count,
            } => {
                // Calendar year (`y`), week-based year (`Y`), extended proleptic year (`u`),
                // or related Gregorian year (`r`).
                // Negative `y`/`Y`/`r` years are disabled when an era (`G`) token is present or width is 2-digit
                // (so `-` in `yy-MM-dd` is never misread as a negative year); `'u'` allows `+` or `-` unconditionally.
                let allow_neg_y = !pattern_has_era && *count != 2 && text.starts_with('-');
                let sign_len = if (*y_char == 'u'
                    && (text.starts_with('-') || text.starts_with('+')))
                    || allow_neg_y
                {
                    // Consume leading sign character before scanning digits.
                    1usize
                } else {
                    0usize
                };
                let after_sign = text.get(sign_len..).unwrap_or("");
                // Two-digit non-`'u'` year fields consume strictly 2 digits for century pivoting.
                // Abutted fields consume exactly `count` digits (e.g. `yyyyMMdd` takes 4); unabutted consumes all digits.
                let digit_len = if *y_char != 'u' && *count == 2 {
                    // Fixed 2-digit capture for century-pivoted `yy`/`YY`/`rr`.
                    2
                } else if next_digit {
                    // Abutted year field stops at exact token width `count`.
                    *count
                } else {
                    // Unabutted year field consumes all contiguous ASCII digits (handles `0001..=9999+`).
                    after_sign
                        .chars()
                        .take_while(|c| c.is_ascii_digit())
                        .count()
                };
                // Verify all `digit_len` bytes exist and are ASCII digits before slicing
                // (prevents partial fixed-width match on short strings like `"20"` for `"yyyyMM"`).
                if digit_len == 0
                    || !after_sign.get(..digit_len).is_some_and(|d| {
                        d.len() == digit_len && d.bytes().all(|b| b.is_ascii_digit())
                    })
                {
                    return None;
                }
                // Consume sign + digits and parse signed `i32` year value.
                let num_len = sign_len.saturating_add(digit_len);
                let (part, rest) = text.split_at_checked(num_len)?;
                let y_val: i32 = part.parse().ok()?;
                text = rest;
                // Resolve 2-digit years via GFD.240 §13.11 sliding 100-year window containing
                // `opts.reference_year` (or `current_utc_year()`), matching the BCD fast path (`AUD-F10b`).
                let resolved_y = if *y_char != 'u' && *count == 2 {
                    let ref_year = opts
                        .reference_year
                        .unwrap_or_else(dfdl_kernel::shared::calendar::current_utc_year);
                    dfdl_kernel::shared::calendar::resolve_two_digit_year(
                        y_val,
                        opts.century_start,
                        ref_year,
                    )
                } else {
                    // Full-width or extended year keeps its parsed numeric value.
                    y_val
                };
                // Store into the distinct accumulator so `Y` and `u` can be cross-checked against `y`/`G` in Stage 2a.
                // Note: `'u'` skips century pivoting even at width 2 (`uu`) because extended proleptic years
                // always represent full astronomical years (e.g. `"05"` -> year `0005`, not `2005`).
                if *y_char == 'Y' {
                    week_year = Some(resolved_y);
                } else if *y_char == 'u' {
                    ext_year = Some(resolved_y);
                } else {
                    year = Some(resolved_y);
                }
            }
            CalendarPatternToken::Field { ch: 'D', count } => {
                // Day of year (`D`, `1..=366`): allow at least 3 digits when not abutted.
                // Exact 365 vs 366 leap-year check waits until Stage 2 because `y` may follow `D`.
                let max_digits = if next_digit { *count } else { (*count).max(3) };
                let num_len = text
                    .chars()
                    .take(max_digits)
                    .take_while(|c| c.is_ascii_digit())
                    .count();
                // Require at least one digit for day-of-year.
                if num_len == 0 {
                    return None;
                }
                let (part, rest) = text.split_at_checked(num_len)?;
                let doy: u32 = part.parse().ok()?;
                // Pre-check `[1..=366]` in Strict mode; exact leap-year 365 vs 366 check runs in Stage 2.
                if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict
                    && !(1..=366).contains(&doy)
                {
                    return None;
                }
                day_of_year = Some(doy);
                text = rest;
            }
            CalendarPatternToken::Field {
                ch: 'Q' | 'q',
                count,
            } => {
                // Quarter of year (`Q` format / `q` stand-alone):
                // width >= 4 matches wide phrase ("1st quarter"), width == 3 matches "Q1".."Q4"
                // (case-insensitive in Lax), width 1..=2 parses numeric quarter.
                if *count >= 4 {
                    // Localized wide ordinal quarter phrase (e.g., `"2nd quarter"`, `"2e trimestre"`) (`AUD-L03`).
                    let (q_val, q_len) = match_quarter_wide_for_lang(target_locale, text)?;
                    quarter = Some(q_val);
                    text = text.get(q_len..).unwrap_or("");
                } else if *count == 3 {
                    // Abbreviated `"Q1"`..`"Q4"` (2 ASCII bytes); Lax mode also accepts lowercase `'q'`.
                    let q_tok = text.get(..2)?;
                    let q_bytes = q_tok.as_bytes();
                    let q_first = q_bytes.first().copied()?;
                    let q_second = q_bytes.get(1).copied()?;
                    // Enforce uppercase `'Q'` under Strict policy; permit `'q'` in Lax.
                    let valid_q = if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict {
                        q_first == b'Q'
                    } else {
                        q_first == b'Q' || q_first == b'q'
                    };
                    // Quarter digit must lie in ASCII `'1'..='4'`.
                    if !valid_q || !(b'1'..=b'4').contains(&q_second) {
                        return None;
                    }
                    // Convert ASCII digit byte to numeric `1..=4` and advance 2 bytes past `Q<d>`.
                    quarter = Some(u32::from(q_second.saturating_sub(b'0')));
                    text = text.get(2..).unwrap_or("");
                } else {
                    // Numeric quarter (`1..=4` validated in Stage 2a regardless of strict/lax).
                    let max_digits = if next_digit { *count } else { (*count).max(2) };
                    // Count up to `max_digits` leading ASCII digits (1 byte per ASCII digit).
                    let num_len = text
                        .chars()
                        .take(max_digits)
                        .take_while(|c| c.is_ascii_digit())
                        .count();
                    if num_len == 0 {
                        // Missing numeric quarter digits aborts pattern match.
                        return None;
                    }
                    // Parse numeric quarter digit(s) and defer `[1..=4]` validation to Stage 2a.
                    let (part, rest) = text.split_at_checked(num_len)?;
                    let q_val: u32 = part.parse().ok()?;
                    quarter = Some(q_val);
                    text = rest;
                }
            }
            CalendarPatternToken::Field {
                ch: 'M' | 'L',
                count,
            } => {
                // Month (`M` format / `L` stand-alone): localized month name for width >= 3,
                // or 1..=2+ digit month number otherwise.
                if *count >= 3 {
                    // Match abbreviated (`MMM`), wide (`MMMM`), or narrow (`MMMMM`) month name.
                    // `m_len` is measured in UTF-8 bytes so multi-byte locale names slice safely via `split_at_checked`.
                    let (m_val, m_len) = match_month_name(text, target_locale, *count)?;
                    month = Some(m_val as u32);
                    // Advance slice past the matched localized month name.
                    let (_, rest) = text.split_at_checked(m_len)?;
                    text = rest;
                } else {
                    // Numeric month (`M` or `MM`); range `[1..=12]` vs rollover is checked in Stage 2e.
                    let max_digits = if next_digit { *count } else { (*count).max(2) };
                    // Count up to `max_digits` leading ASCII digits (1 ASCII byte each).
                    let num_len = text
                        .chars()
                        .take(max_digits)
                        .take_while(|c| c.is_ascii_digit())
                        .count();
                    // Fail immediately if no numeric month digits exist at cursor.
                    if num_len == 0 {
                        return None;
                    }
                    // Split consumed month digits and parse `u32` (preserving `> 12` for Lax carry).
                    let (part, rest) = text.split_at_checked(num_len)?;
                    let m_val: u32 = part.parse().ok()?;
                    month = Some(m_val);
                    text = rest;
                }
            }
            CalendarPatternToken::Field { ch: 'd', count } => {
                // Day of month (`d`): exact `count` if abutted, else up to `max(2, count)` digits.
                let max_digits = if next_digit { *count } else { (*count).max(2) };
                let num_len = text
                    .chars()
                    .take(max_digits)
                    .take_while(|c| c.is_ascii_digit())
                    .count();
                // Require at least one ASCII digit for day of month.
                if num_len == 0 {
                    return None;
                }
                // Parse integer day; actual month-length check or Lax carry happens in Stage 2e
                // because `M`/`y` may follow `'d'` (e.g. `"dd-MM-yyyy"`).
                let (part, rest) = text.split_at_checked(num_len)?;
                let d_val: u32 = part.parse().ok()?;
                day = Some(d_val);
                // Advance cursor past consumed day digits.
                text = rest;
            }
            CalendarPatternToken::Field { ch: 'E', count } => {
                // Day-of-week name (`E`, `EEE`, `EEEE`, `EEEEE`): always matched via locale table.
                // Returns 1-based ISO weekday (`1` = Monday .. `7` = Sunday) plus consumed UTF-8 byte length;
                // unlike `'e'`/`'c'`, `'E'` always yields ISO weekday numbers independent of `first_day_of_week`.
                let (dow, dow_len) = match_weekday_name(text, target_locale, *count)?;
                target_dow = Some(dow);
                // Advance cursor past the matched weekday name.
                let (_, rest) = text.split_at_checked(dow_len)?;
                text = rest;
            }
            CalendarPatternToken::Field {
                ch: hour_char @ ('H' | 'h' | 'K' | 'k'),
                count,
            } => {
                // Hour-of-day variants: `H` (0..=23), `k` (1..=24, 24->0), `K` (0..=11), `h` (1..=12).
                // When not abutted, cap scan at `max(2, count)` so multi-digit Lax rollover (e.g. `H=25`) still parses.
                let max_digits = if next_digit { *count } else { (*count).max(2) };
                // Scan up to `max_digits` leading ASCII digits for the hour field.
                let num_len = text
                    .chars()
                    .take(max_digits)
                    .take_while(|c| c.is_ascii_digit())
                    .count();
                // Require at least one ASCII digit for the hour field.
                if num_len == 0 {
                    return None;
                }
                // Parse raw hour digits before clock-specific range validation.
                let (part, rest) = text.split_at_checked(num_len)?;
                let h_val: u32 = part.parse().ok()?;
                // Record clock kind and reset `ampm_after_hour` until an `'a'` field follows this hour token.
                hour_kind = Some(*hour_char);
                ampm_after_hour = false;
                // Apply per-clock-type hour range validation (deferred rollover happens in Stage 2e for Lax).
                match *hour_char {
                    'H' => {
                        // 24-hour clock `0..=23`; Strict rejects `>= 24` up front, Lax defers rollover to Stage 2e.
                        if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict
                            && h_val > 23
                        {
                            // Reject out-of-range hour in Strict mode (`24` requires `'k'` or Lax mode).
                            return None;
                        }
                        hour = Some(h_val);
                    }
                    'k' => {
                        // 1-based 24-hour clock `1..=24`: ICU accepts `0..=24` in Strict and maps `24` to `00` same day.
                        if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict
                            && !(0..=24).contains(&h_val)
                        {
                            // Outside `0..=24` range for 1-based 24-hour `'k'` field.
                            return None;
                        }
                        hour = Some(if h_val == 24 { 0 } else { h_val });
                    }
                    'K' => {
                        // 0-based 12-hour clock `0..=11` (shifted `+12` for PM in Stage 2).
                        if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict
                            && h_val > 11
                        {
                            // Strict `'K'` forbids `>= 12` (noon/midnight wrap to `0..=11`).
                            return None;
                        }
                        hour = Some(h_val);
                    }
                    'h' => {
                        // 1-based 12-hour clock `1..=12` (`12` maps to `00` AM or `12` PM in Stage 2).
                        if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict
                            && !(1..=12).contains(&h_val)
                        {
                            // Strict `'h'` forbids `0` or `>= 13`.
                            return None;
                        }
                        hour = Some(h_val);
                    }
                    // Unreachable because outer match arm binds `H | h | K | k`.
                    _ => {}
                }
                // Advance cursor past consumed hour digits.
                text = rest;
            }
            CalendarPatternToken::Field { ch: 'm', count } => {
                // Minute of hour (`m`): exact `count` digits when abutted by another numeric field,
                // otherwise up to `max(2, count)` digits; range check (`<= 59`) vs Lax carry runs in Stage 2e.
                let max_digits = if next_digit { *count } else { (*count).max(2) };
                // Count leading ASCII digit bytes (1 byte == 1 char) within `max_digits`.
                let num_len = text
                    .chars()
                    .take(max_digits)
                    .take_while(|c| c.is_ascii_digit())
                    .count();
                // Require at least one ASCII digit for minutes.
                if num_len == 0 {
                    return None;
                }
                // Split matched digit slice safely on UTF-8 boundary (`split_at_checked`).
                let (part, rest) = text.split_at_checked(num_len)?;
                // Parse raw unsigned minute integer; `> 59` carries into hours in Lax or fails in Strict.
                let m_val: u32 = part.parse().ok()?;
                minute = Some(m_val);
                // Advance cursor past consumed minute digits.
                text = rest;
            }
            CalendarPatternToken::Field { ch: 's', count } => {
                // Second of minute (`s`): exact `count` digits if abutted, else up to `max(2, count)`;
                // bounds check (`<= 59`) or Lax rollover into minutes happens in Stage 2e.
                let max_digits = if next_digit { *count } else { (*count).max(2) };
                // Count leading ASCII digit bytes within `max_digits`.
                let num_len = text
                    .chars()
                    .take(max_digits)
                    .take_while(|c| c.is_ascii_digit())
                    .count();
                // Require at least one ASCII digit for whole seconds.
                if num_len == 0 {
                    return None;
                }
                // Split matched digit slice safely on UTF-8 boundary.
                let (part, rest) = text.split_at_checked(num_len)?;
                // Parse raw whole-second integer; `>= 60` carries forward in Lax or fails in Strict.
                let s_val: u32 = part.parse().ok()?;
                second = Some(s_val);
                // Advance cursor past consumed second digits.
                text = rest;
            }
            CalendarPatternToken::Field { ch: 'a', .. } => {
                // Day period (`a`, AM/PM): record presence and whether `'a'` came after the last hour token
                // (required for ICU `H` + trailing `'a'` override semantics in Stage 2).
                has_ampm = true;
                ampm_after_hour = hour.is_some();
                // Match localized AM/PM marker against `target_locale` and advance by `dp_len` UTF-8 bytes.
                let (dp_len, pm) = match_day_period(text, target_locale)?;
                is_pm = pm;
                text = text.get(dp_len..).unwrap_or("");
            }
            CalendarPatternToken::Field { ch: 'G', count } => {
                // Era designator (`G`, `GG`..`GGGG`, e.g. `"BC"`/`"AD"` or `"Before Christ"`):
                // deferred `is_bc` flag flips `y` / `Y` in Stage 2a regardless of token ordering.
                let (len, era_bc) = match_era_name(text, target_locale, *count)?;
                has_era_token = true;
                is_bc = era_bc;
                // Advance cursor past matched era designator (`len` bytes).
                text = text.get(len..).unwrap_or("");
            }
            CalendarPatternToken::Field { ch: 'A', count } => {
                // Milliseconds in day (`A`): at most 8 digits (`86_399_999` fits in 8 digits);
                // uses `count.min(8)` when abutted, else allows up to 8 digits for variable-width numbers.
                let max_digits = if next_digit { (*count).min(8) } else { 8 };
                // Scan up to `max_digits` leading ASCII digits for ms-in-day.
                let num_len = text
                    .chars()
                    .take(max_digits)
                    .take_while(|c| c.is_ascii_digit())
                    .count();
                // Require at least one ASCII digit for milliseconds-in-day.
                if num_len == 0 {
                    return None;
                }
                // Parse integer ms count; Stage 2d decomposes into HMS+ms and checks consistency.
                let (part, rest) = text.split_at_checked(num_len)?;
                let a_val: u32 = part.parse().ok()?;
                ms_in_day = Some(a_val);
                // Advance cursor past consumed millisecond digits.
                text = rest;
            }
            CalendarPatternToken::Field { ch: 'S', count } => {
                // Fractional seconds (`S`): consume up to 9 digits when not abutted,
                // truncate/right-pad to 3 millisecond digits, and emit `.mmm000` when non-zero.
                let max_frac_digits = if next_digit { (*count).min(9) } else { 9 };
                // Consume fractional second digits (up to 9) using ICU4J millisecond formatting (`ms + "000"`).
                let frac_digits = text
                    .chars()
                    .take(max_frac_digits)
                    .take_while(|c| c.is_ascii_digit())
                    .count();
                if frac_digits > 0 {
                    // Split matched fractional digit prefix cleanly on char boundary.
                    let (part, rest) = text.split_at_checked(frac_digits)?;
                    // Preserve full fractional precision (up to 9 digits) by default; truncate
                    // sub-millisecond digits past 3 only when `truncate_to_millis` is opted in.
                    let keep_digits = if opts.truncate_to_millis {
                        frac_digits.min(3)
                    } else {
                        frac_digits
                    };
                    let mut frac_buf = String::with_capacity(keep_digits.max(6));
                    for c in part.chars().take(keep_digits) {
                        frac_buf.push(c);
                    }
                    // Right-pad shorter fractions (e.g. `.5` -> `500000`, `.123` -> `123000`).
                    while frac_buf.len() < 6 {
                        frac_buf.push('0');
                    }
                    // Mark `has_frac_sec` even when all digits are zero so Stage 2d validates `'A'`.
                    has_frac_sec = true;
                    // Canonical XML Schema omits all-zero fractional seconds.
                    if frac_buf.bytes().any(|b| b != b'0') {
                        frac_str = alloc::format!(".{}", frac_buf);
                    }
                    text = rest;
                } else {
                    // Explicit `'S'` field requires at least one ASCII fraction digit.
                    return None;
                }
            }
            CalendarPatternToken::Field {
                ch: tz_ch @ ('z' | 'Z' | 'v' | 'V' | 'X' | 'x' | 'O'),
                count: tz_count,
            } => {
                // Timezone pattern field (`z`/`Z`/`v`/`V`/`X`/`x`/`O`): extract prefix token
                // and preserve the raw trimmed token so DST-aware offset lookup can run later
                // using the fully resolved civil date/time (e.g. if date/hour appear after TZ in the pattern).
                let (norm_tz, consumed) = consume_calendar_tz_prefix(
                    text,
                    next_tok.is_none(),
                    check_policy,
                    *tz_ch,
                    *tz_count,
                    !strict_no_trim,
                )?;
                // Preserve trimmed raw token for Stage 2g DST-aware re-normalization.
                tz_raw_token = text.get(..consumed).map(str::trim);
                tz_str = norm_tz;
                // Advance remaining input slice past the consumed timezone token.
                text = text.get(consumed..).unwrap_or("");
            }
            CalendarPatternToken::Field { ch, count } => {
                // Any unrecognized pattern letter (such as whitespace inside a `Field` token or custom marker)
                // acts as a literal character repeated `count` times.
                for _ in 0..*count {
                    if let Some(stripped) = text.strip_prefix(*ch) {
                        // Exact character match for one repetition of `*ch`.
                        text = stripped;
                    } else if ch.is_whitespace()
                        && check_policy == dfdl_sir::types::CalendarCheckPolicy::Lax
                    {
                        // Collapse optional or repeated whitespace literals in Lax mode.
                        text = text.trim_start();
                    } else {
                        // Missing non-whitespace literal character fails the pattern match.
                        return None;
                    }
                }
            }
        }
    }

    Some(ParsedCalendarFields {
        text,
        year,
        ext_year,
        week_year,
        month,
        quarter,
        day,
        day_of_year,
        week_of_year,
        week_of_month,
        dow_in_month,
        target_dow,
        julian_day,
        hour,
        hour_kind,
        minute,
        second,
        ms_in_day,
        frac_str,
        has_frac_sec,
        has_ampm,
        is_pm,
        ampm_after_hour,
        is_bc,
        has_era_token,
        tz_str,
        tz_raw_token,
        strict_no_trim,
    })
}
