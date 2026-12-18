//! Unified ISO-8601 `xs:dateTime`/`xs:date`/`xs:time`, timezone offset, and BCP-47
//! language tag parsers and validators.
//!
//! # Architecture Role
//!
//! This module bridges compile-time schema validation and runtime calendar evaluation:
//! - Compile-time `dfdl:binaryCalendarEpoch` validation uses a Pest PEG grammar
//!   (`calendar_props.pest`) to check strict ISO-8601 `xs:dateTime` lexical syntax
//!   before enforcing Gregorian calendar and XSD 1.0 bounds.
//! - Runtime `dfdl:calendarLanguage`, `dfdl:calendarTimeZone`, and timezone offset
//!   parsing use zero-allocation ASCII scanners (`validate_calendar_language_syntax`,
//!   `validate_calendar_time_zone`, `parse_tz_offset_minutes`) so hot parse/unparse
//!   paths avoid heap allocations.
//! - Core XSD lexical parsers (`parse_xsd_date_str`, `parse_xsd_datetime_str`,
//!   `parse_xsd_time_str`, `is_valid_tz_hm_range`) are re-exported from
//!   `crate::kernel::shared::iso_calendar` for shared calendar and XPath use.
//!
//! # Key Invariants
//!
//! - **XSD 1.0 Year Zero Prohibition**: `is_valid_xs_date_time_epoch` rejects year
//!   `0000` and maps negative years `-Y` to astronomical year `1 - Y` before
//!   proleptic Gregorian leap-year checks.
//! - **Midnight Rollover**: `24:00:00` (with optional `.0*` fractional zeros) is
//!   accepted for `xs:dateTime` epochs, whereas `24:00:01` or nonzero fractions
//!   at hour `24` are rejected.
//! - **Timezone Bounds**: Numeric UTC offsets must satisfy `00:00..=13:59` or
//!   `14:00` (`[-840, +840]` minutes).
//! - **POSIX `Etc/GMT` Sign Inversion**: In `parse_tz_offset_minutes`, POSIX
//!   `Etc/GMT+h` maps to `-h * 60` minutes and `Etc/GMT-h` maps to `+h * 60` minutes.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Calendar properties: `calendarLanguage`, `calendarTimeZone`)
//! - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Binary calendar properties: `binaryCalendarEpoch`)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:dateTime`, `xs:date`, `xs:time` lexical spaces)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Runtime date/time and timezone semantics)

extern crate alloc;

use pest::Parser;

use crate::kernel::shared::iso_calendar::days_in_month;
use super::tz::lookup_tz_standard_offset_minutes;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
pub(crate) use crate::kernel::shared::iso_calendar::{
    is_valid_tz_hm_range, parse_xsd_date_str, parse_xsd_datetime_str, parse_xsd_time_str,
};
#[cfg(test)]
use crate::kernel::shared::iso_calendar::parse_xsd_tz_offset_minutes;

/// Private Pest parser wrapper generated from `calendar_props.pest`.
///
/// Kept in a nested module with `#![allow(missing_docs)]` because `pest_derive`
/// generates the `Rule` enum and `Parser` trait implementation without docstrings.
mod pest_grammar {
    #![allow(missing_docs)]
    use pest_derive::Parser;

    /// Pest PEG parser compiled from `kernel/shared/calendar/calendar_props.pest`.
    #[derive(Parser)]
    #[grammar = "kernel/shared/calendar/calendar_props.pest"]
    pub(super) struct CalendarPropsPestParser;
}

use pest_grammar::{CalendarPropsPestParser, Rule};

/// Validates BCP-47 calendar language syntax according to DFDL §13.11.
///
/// Accepts tags matching the regular grammar
/// `([A-Za-z]{1,8}([\-_][A-Za-z0-9]{1,8})*)` after trimming surrounding
/// whitespace. Both hyphen (`-`) and underscore (`_`) subtag delimiters are
/// permitted per DFDL's `calendarLanguage` property rules.
///
/// # Arguments
///
/// - `lang`: Raw `dfdl:calendarLanguage` schema property value (whitespace trimmed).
///
/// # Returns
///
/// `Ok(())` when the trimmed string has a 1..=8 ASCII-letter primary language
/// subtag and zero or more 1..=8 ASCII-alphanumeric secondary subtags.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if the tag is empty, contains
/// empty subtags (leading, trailing, or consecutive delimiters), exceeds 8 ASCII
/// characters in any subtag, or contains non-ASCII/non-alphanumeric characters.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
pub(crate) fn validate_calendar_language_syntax(lang: &str) -> DFDLResult<()> {
    // Strip leading/trailing whitespace before splitting into subtags.
    let trimmed = lang.trim();
    // DFDL allows both standard BCP-47 `-` and locale-style `_` separators.
    let mut parts = trimmed.split(['-', '_']);
    // First subtag (primary language) must be 1..=8 ASCII letters; subsequent
    // subtags may include ASCII digits (1..=8 chars) and cannot be empty.
    let valid = match parts.next() {
        Some(first)
            if (1..=8).contains(&first.len())
                && first.bytes().all(|b| b.is_ascii_alphabetic()) =>
        {
            parts.all(|seg| {
                (1..=8).contains(&seg.len()) && seg.bytes().all(|b| b.is_ascii_alphanumeric())
            })
        }
        _ => false,
    };
    // Emit a DFDL schema definition error on any syntactic mismatch.
    if !valid {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: dfdl:calendarLanguage property syntax error: '{}'",
                trimmed
            ),
        ));
    }
    Ok(())
}

/// Parses the syntactic form `hh:mm | hhmm | h[h]` without range-checking `(hh, mm)`.
///
/// Splits an unsigned numeric offset suffix into raw `(hours, minutes)` integers.
/// Bounds checking (for example rejecting `14:30` or `05:60`) is intentionally
/// deferred to the caller via `is_valid_tz_hm_range` so syntax validation and
/// semantic range checks stay decoupled.
///
/// # Arguments
///
/// - `rest`: Unsigned offset suffix after stripping any leading `+` or `-` sign.
///
/// # Returns
///
/// `Some((hours, minutes))` for `h:mm`, `hh:mm`, `hhmm`, `h`, or `hh`; `None`
/// if `rest` does not match one of those exact ASCII digit shapes (for example
/// 3-digit `123`, single-digit minutes `5:3`, or non-digits).
fn parse_tz_hm_spec_parts(rest: &str) -> Option<(i32, i32)> {
    // Colon-separated form: 1 or 2 hour digits followed by exactly 2 minute digits (`h:mm` or `hh:mm`).
    if let Some((h_str, m_str)) = rest.split_once(':') {
        if !(1..=2).contains(&h_str.len())
            || !h_str.bytes().all(|b| b.is_ascii_digit())
            || m_str.len() != 2
            || !m_str.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        Some((h_str.parse::<i32>().ok()?, m_str.parse::<i32>().ok()?))
    // Compact 4-digit form: `hhmm` (minutes are always the trailing 2 digits).
    } else if rest.len() == 4 && rest.bytes().all(|b| b.is_ascii_digit()) {
        let h = rest.get(..2)?.parse::<i32>().ok()?;
        let m = rest.get(2..4)?.parse::<i32>().ok()?;
        Some((h, m))
    // Hour-only form: `h` or `hh`, implicitly `:00` minutes.
    } else if (1..=2).contains(&rest.len()) && rest.bytes().all(|b| b.is_ascii_digit()) {
        Some((rest.parse::<i32>().ok()?, 0))
    // Reject 3-digit or other malformed lengths (`+123`, empty, etc.).
    } else {
        None
    }
}

/// Parses `hh:mm | hhmm | h[h]` and enforces valid DFDL/XSD timezone hour/minute bounds.
///
/// Combines `parse_tz_hm_spec_parts` with `is_valid_tz_hm_range` so only offsets
/// in `00:00..=13:59` or `14:00` succeed.
///
/// # Arguments
///
/// - `rest`: Unsigned offset suffix after stripping any leading `+` or `-` sign.
///
/// # Returns
///
/// `Some((hours, minutes))` when both syntax and DFDL/XSD bounds (`<= 14:00`,
/// minutes `0..=59`) are satisfied; `None` otherwise.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
#[inline]
fn parse_tz_hm_spec(rest: &str) -> Option<(i32, i32)> {
    let (h, m) = parse_tz_hm_spec_parts(rest)?;
    if is_valid_tz_hm_range(h, m) {
        Some((h, m))
    } else {
        None
    }
}

/// Extracts signed `(hh, mm)` minutes from a Pest `xs_tz` inner token stream.
///
/// Expects the `xs_tz` branch `tz_sign ~ two_digits ~ ":" ~ two_digits` produced
/// by `calendar_props.pest`. The literal `"Z"` alternative has an empty inner
/// stream and is handled by the caller before invoking this helper.
///
/// # Arguments
///
/// - `inner`: Pest `Pair<'a, Rule>` iterator over the child tokens of `Rule::xs_tz`.
///
/// # Returns
///
/// `Some(signed_minutes)` in `[-840, +840]` east of UTC, or `None` if the token
/// sequence does not match `tz_sign ~ two_digits (~ two_digits)?` or violates
/// `is_valid_tz_hm_range`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
fn parse_pest_signed_hm<'a>(
    mut inner: impl Iterator<Item = pest::iterators::Pair<'a, Rule>>,
) -> Option<i32> {
    // First token must be the sign (`+` or `-`).
    let sign = match inner.next()?.as_str() {
        "+" => 1i32,
        "-" => -1i32,
        _ => return None,
    };
    // Second token must be a two-digit hour field.
    let hh_pair = inner.next()?;
    if hh_pair.as_rule() != Rule::two_digits {
        return None;
    }
    let hh = hh_pair.as_str().parse::<i32>().ok()?;
    // Third token is a two-digit minute field (or defaults to 0 if omitted).
    let mm = match inner.next() {
        Some(mp) if mp.as_rule() == Rule::two_digits => mp.as_str().parse::<i32>().ok()?,
        Some(_) => return None,
        None => 0,
    };
    // Enforce XSD `xs:dateTime` timezone range (`00:00..=13:59` or `14:00`).
    if !is_valid_tz_hm_range(hh, mm) {
        return None;
    }
    // Convert `(hh, mm)` into signed total minutes using saturating arithmetic.
    Some(sign.saturating_mul(hh.saturating_mul(60).saturating_add(mm)))
}

/// Validates `dfdl:calendarTimeZone` syntax without heap allocations (§13.11).
///
/// Accepts:
/// 1. Empty string (or whitespace-only), meaning no explicit timezone is forced.
/// 2. `Etc/GMT±h[h]` with hour in `0..=14`.
/// 3. `UTC`, `utc`, `GMT`, or `gmt` optionally followed by `±(hh:mm | hhmm | h[h])`.
/// 4. Bare numeric offsets `±(hh:mm | hhmm | h[h])` within `00:00..=13:59` or `14:00`.
/// 5. Literal `"Z"` (UTC).
/// 6. Any recognized IANA/Olson zone identifier or CLDR/DFDL timezone alias
///    resolved by `lookup_tz_standard_offset_minutes`.
///
/// # Arguments
///
/// - `tz`: Raw `dfdl:calendarTimeZone` property string from the schema.
///
/// # Returns
///
/// `Ok(())` if `tz` is empty or matches one of the valid DFDL timezone forms.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` when `tz` is non-empty and fails
/// syntax, range, or IANA zone resolution checks.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub(crate) fn validate_calendar_time_zone(tz: &str) -> DFDLResult<()> {
    let trimmed = tz.trim();
    // An empty `calendarTimeZone` is valid in DFDL (indicates floating/unspecified zone).
    if trimmed.is_empty() {
        return Ok(());
    }
    // Lazily construct the schema definition error only on failure paths.
    let err = || {
        DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!("Schema Definition Error: Invalid calendarTimeZone '{}'", tz),
        )
    };

    // Ordered alternatives matching DFDL timezone property grammar:
    // 1. `Etc/GMT±h[h]` (only 0..=14 allowed; exact syntactic match must not fall back to IANA).
    if let Some(after) = trimmed.strip_prefix("Etc/GMT") {
        if let Some(h_str) = after.strip_prefix('+').or_else(|| after.strip_prefix('-')) {
            // Require 1..=2 digits so inputs like `Etc/GMT+005` are rejected immediately.
            if (1..=2).contains(&h_str.len()) && h_str.bytes().all(|b| b.is_ascii_digit()) {
                return if h_str.parse::<i32>().is_ok_and(|h| (0..=14).contains(&h)) {
                    Ok(())
                } else {
                    Err(err())
                };
            }
        }
    }

    // 2. `(UTC|utc|GMT|gmt)(±(hh:mm|hhmm|h[h]))?`
    if let Some(after) = trimmed
        .strip_prefix("UTC")
        .or_else(|| trimmed.strip_prefix("utc"))
        .or_else(|| trimmed.strip_prefix("GMT"))
        .or_else(|| trimmed.strip_prefix("gmt"))
    {
        // Bare `UTC`, `utc`, `GMT`, or `gmt` without an offset is valid.
        if after.is_empty() {
            return Ok(());
        }
        // Signed suffix after prefix; malformed suffixes like `UTCZ` fall through to error.
        if let Some(rest) = after.strip_prefix('+').or_else(|| after.strip_prefix('-')) {
            if let Some((h, m)) = parse_tz_hm_spec_parts(rest) {
                return if is_valid_tz_hm_range(h, m) {
                    Ok(())
                } else {
                    Err(err())
                };
            }
        }
    }

    // 3. Bare `±(hh:mm|hhmm|h[h])`
    if let Some(rest) = trimmed.strip_prefix('+').or_else(|| trimmed.strip_prefix('-')) {
        if let Some((h, m)) = parse_tz_hm_spec_parts(rest) {
            return if is_valid_tz_hm_range(h, m) {
                Ok(())
            } else {
                Err(err())
            };
        }
    }

    // 4. `Z`
    if trimmed == "Z" {
        return Ok(());
    }

    // 5. Built-in IANA / Olson zone name
    // Pre-filter to allowed zone characters before querying the bundled TZDB.
    let is_iana_chars = trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+' | b' '));
    if is_iana_chars && lookup_tz_standard_offset_minutes(trimmed).is_some() {
        return Ok(());
    }

    Err(err())
}

/// Validates ISO-8601 `xs:dateTime` syntax and calendar bounds for `dfdl:binaryCalendarEpoch` (§13.13).
///
/// Parses `s` using the Pest `xs_date_time` rule and then enforces semantic XSD 1.0
/// constraints that a context-free PEG grammar cannot express cleanly:
/// - Years with more than 4 digits cannot have a leading `'0'`.
/// - Year `0000` is prohibited by XSD 1.0.
/// - Days must lie within `1..=days_in_month(leap_y, month)` under the proleptic
///   Gregorian calendar (shifting negative XSD years by `+1` for leap calculation).
/// - Clock values must be `00:00:00..=23:59:59` (with arbitrary fractional digits)
///   or `24:00:00` with optional `.0*` zero-only fractional digits.
/// - Any signed timezone suffix must satisfy `00:00..=13:59` or `14:00`.
///
/// # Arguments
///
/// - `s`: Candidate `dfdl:binaryCalendarEpoch` lexical value (no outer whitespace trimming).
///
/// # Returns
///
/// `true` if `s` is a valid XSD 1.0 `xs:dateTime` epoch string; `false` otherwise.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub(crate) fn is_valid_xs_date_time_epoch(s: &str) -> bool {
    // Parse against the strict Pest `xs_date_time` PEG rule (`SOI` to `EOI`).
    let Ok(mut pairs) = CalendarPropsPestParser::parse(Rule::xs_date_time, s) else {
        return false;
    };
    let Some(root) = pairs.next() else {
        return false;
    };
    // Collect optional sign, year, fixed 2-digit fields `[MM, DD, hh, mm, ss]`,
    // optional fractional second digits, and optional timezone pair.
    let mut is_neg = false;
    let mut year_str: Option<&str> = None;
    let mut two_digit_parts = [0u32; 5];
    let mut td_idx = 0usize;
    let mut frac: Option<&str> = None;
    let mut tz_pair = None;
    for part in root.into_inner() {
        match part.as_rule() {
            Rule::neg_sign => is_neg = true,
            Rule::year => year_str = Some(part.as_str()),
            Rule::two_digits => {
                // Store each two-digit capture sequentially into `[month, day, hour, minute, second]`.
                if let Some(slot) = two_digit_parts.get_mut(td_idx) {
                    let Ok(val) = part.as_str().parse::<u32>() else {
                        return false;
                    };
                    *slot = val;
                    td_idx = td_idx.saturating_add(1);
                } else {
                    return false;
                }
            }
            Rule::frac_digits => frac = Some(part.as_str()),
            Rule::xs_tz => tz_pair = Some(part),
            _ => {}
        }
    }
    let Some(y_s) = year_str else {
        return false;
    };
    // Reject missing date/time components and XSD-invalid leading zeros on 5+ digit years (e.g. `01970`).
    if td_idx != 5 || (y_s.len() > 4 && y_s.starts_with('0')) {
        return false;
    }
    let Ok(raw_y) = y_s.parse::<i64>() else {
        return false;
    };
    // Year 0000 is disallowed in XML Schema 1.0 `xs:dateTime`.
    if raw_y == 0 {
        return false;
    }
    let Some(year) = (if is_neg { raw_y.checked_neg() } else { Some(raw_y) }) else {
        return false;
    };
    let [month_u, day_u, hour, minute, second] = two_digit_parts;
    // Validate 1-based month (`1..=12`).
    let month = month_u as usize;
    if !(1..=12).contains(&month) {
        return false;
    }
    // XSD 1.0 omits year 0, so `-0001` corresponds to astronomical year `0` (leap)
    // and `-0004` corresponds to `-3` (non-leap) when computing `days_in_month`.
    let leap_y = if year < 0 { year.saturating_add(1) } else { year };
    let max_d = days_in_month(leap_y, month);
    // Validate 1-based day against the actual month length (accounting for leap Feb 29).
    let day = i64::from(day_u);
    if day < 1 || day > max_d {
        return false;
    }
    // Allow `00:00:00..=23:59:59` with any fractional seconds, or `24:00:00` with zero-only fraction.
    let valid_clock = (hour <= 23 && minute <= 59 && second <= 59)
        || (hour == 24
            && minute == 0
            && second == 0
            && frac.is_none_or(|f| f.bytes().all(|b| b == b'0')));
    if !valid_clock {
        return false;
    }
    // If a timezone was matched, literal `"Z"` has an empty inner iterator; `±HH:MM` must pass bounds.
    if let Some(tz_p) = tz_pair {
        let inner = tz_p.into_inner();
        if inner.peek().is_some() && parse_pest_signed_hm(inner).is_none() {
            return false;
        }
    }
    true
}

/// Parses numeric offsets (`Z`, `±HH:MM`, `±HHMM`, `±HH`, `UTC±...`, `GMT±...`, `Etc/GMT±H`)
/// and built-in IANA time zone names into UTC offset minutes.
///
/// Positive return values denote offsets east of UTC (e.g. `+05:30` -> `330`),
/// while negative values denote offsets west of UTC (e.g. `-05:00` -> `-300`).
///
/// # Arguments
///
/// - `s`: Timezone specification string (surrounding whitespace is trimmed).
///
/// # Returns
///
/// `Some(offset_minutes)` in `[-840, +840]` (or the standard offset of the
/// resolved IANA/alias zone), or `None` if `s` is empty, unrecognized, or out of range.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub(crate) fn parse_tz_offset_minutes(s: &str) -> Option<i32> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Fast path: resolve known IANA zones and CLDR/DFDL aliases first.
    if let Some(offset) = lookup_tz_standard_offset_minutes(trimmed) {
        return Some(offset);
    }
    // POSIX Etc/GMT signs are inverted relative to ISO 8601 (`Etc/GMT+5` == `-05:00`).
    if let Some(etc_off) = trimmed.strip_prefix("Etc/GMT") {
        if let Some(h_str) = etc_off.strip_prefix('+') {
            // `Etc/GMT+h[h]` (west of Greenwich): negate positive hour count to negative minutes.
            if (1..=2).contains(&h_str.len()) && h_str.bytes().all(|b| b.is_ascii_digit()) {
                if let Ok(h) = h_str.parse::<i32>() {
                    if (0..=14).contains(&h) {
                        return Some(h.saturating_mul(60).saturating_neg());
                    }
                }
            }
            return None;
        } else if let Some(h_str) = etc_off.strip_prefix('-') {
            // `Etc/GMT-h[h]` (east of Greenwich): convert to positive minutes.
            if (1..=2).contains(&h_str.len()) && h_str.bytes().all(|b| b.is_ascii_digit()) {
                if let Ok(h) = h_str.parse::<i32>() {
                    if (0..=14).contains(&h) {
                        return Some(h.saturating_mul(60));
                    }
                }
            }
            return None;
        }
    }

    // Strip optional `UTC`/`utc`/`GMT`/`gmt` prefix while tracking whether one was present.
    let mut clean = trimmed;
    let mut had_prefix = false;
    if let Some(stripped) = clean.strip_prefix("UTC").or_else(|| clean.strip_prefix("utc")) {
        clean = stripped;
        had_prefix = true;
    } else if let Some(stripped) = clean.strip_prefix("GMT").or_else(|| clean.strip_prefix("gmt")) {
        clean = stripped;
        had_prefix = true;
    }
    // Bare `UTC`/`GMT` or bare `Z` (without a prefix, rejecting `UTCZ`/`GMTZ`) means UTC+0.
    if (clean.is_empty() && had_prefix) || (clean == "Z" && !had_prefix) {
        return Some(0);
    }
    // Require a leading `+` or `-` sign for the remaining numeric offset forms.
    let (sign, rest): (i32, &str) = if let Some(stripped) = clean.strip_prefix('+') {
        (1, stripped)
    } else {
        let stripped = clean.strip_prefix('-')?;
        (-1, stripped)
    };
    // Parse and range-check `(hh, mm)` then convert to signed minutes east of UTC.
    let (h, m) = parse_tz_hm_spec(rest)?;
    Some(sign.saturating_mul(h.saturating_mul(60).saturating_add(m)))
}

/// Unit tests for BCP-47 language syntax, `calendarTimeZone`, `binaryCalendarEpoch`,
/// and runtime XSD `xs:dateTime` / timezone offset parsing.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Verifies `validate_calendar_language_syntax` and `validate_calendar_time_zone`
    /// across valid and invalid DFDL §13.11 property values.
    #[test]
    fn validates_bcp47_and_timezones() {
        // Valid BCP-47 tags: 1..=8 alpha primary, optional `-`/`_` + 1..=8 alphanumeric subtags.
        assert!(validate_calendar_language_syntax("en").is_ok());
        assert!(validate_calendar_language_syntax("en-US").is_ok());
        assert!(validate_calendar_language_syntax("en_US").is_ok());
        assert!(validate_calendar_language_syntax("zh-Hans-CN").is_ok());
        assert!(validate_calendar_language_syntax("de_DE").is_ok());
        assert!(validate_calendar_language_syntax("abcdefgh").is_ok());
        assert!(validate_calendar_language_syntax("a-12345678").is_ok());
        // Invalid BCP-47 tags: empty, digit-leading primary, over-long subtags, bad delimiters/chars.
        assert!(validate_calendar_language_syntax("").is_err());
        assert!(validate_calendar_language_syntax("   ").is_err());
        assert!(validate_calendar_language_syntax("1en").is_err());
        assert!(validate_calendar_language_syntax("toolongprimary").is_err());
        assert!(validate_calendar_language_syntax("en-").is_err());
        assert!(validate_calendar_language_syntax("-en").is_err());
        assert!(validate_calendar_language_syntax("en--US").is_err());
        assert!(validate_calendar_language_syntax("en-123456789").is_err());
        assert!(validate_calendar_language_syntax("en@US").is_err());

        // Valid `calendarTimeZone` values: empty, UTC/GMT variants, bare offsets, Etc/GMT, IANA zones.
        assert!(validate_calendar_time_zone("").is_ok());
        assert!(validate_calendar_time_zone("UTC").is_ok());
        assert!(validate_calendar_time_zone("utc").is_ok());
        assert!(validate_calendar_time_zone("GMT").is_ok());
        assert!(validate_calendar_time_zone("gmt").is_ok());
        assert!(validate_calendar_time_zone("Z").is_ok());
        assert!(validate_calendar_time_zone("UTC+05:30").is_ok());
        assert!(validate_calendar_time_zone("GMT-4").is_ok());
        assert!(validate_calendar_time_zone("UTC+0530").is_ok());
        assert!(validate_calendar_time_zone("+14:00").is_ok());
        assert!(validate_calendar_time_zone("-14:00").is_ok());
        assert!(validate_calendar_time_zone("+00:00").is_ok());
        assert!(validate_calendar_time_zone("Etc/GMT+0").is_ok());
        assert!(validate_calendar_time_zone("Etc/GMT+5").is_ok());
        assert!(validate_calendar_time_zone("Etc/GMT+14").is_ok());
        assert!(validate_calendar_time_zone("Etc/GMT-14").is_ok());
        assert!(validate_calendar_time_zone("GMT+05:30").is_ok());
        assert!(validate_calendar_time_zone("America/New_York").is_ok());
        assert!(validate_calendar_time_zone("Australia/Lord_Howe").is_ok());
        assert!(validate_calendar_time_zone("GMT0").is_ok());
        // Invalid `calendarTimeZone` values: bad combinations, out-of-range offsets, unknown zones.
        assert!(validate_calendar_time_zone("UTCZ").is_err());
        assert!(validate_calendar_time_zone("GMTZ").is_err());
        assert!(validate_calendar_time_zone("Etc/GMT+005").is_err());
        assert!(validate_calendar_time_zone("Etc/GMT+15").is_err());
        assert!(validate_calendar_time_zone("Etc/GMT-15").is_err());
        assert!(validate_calendar_time_zone("UTC+14:01").is_err());
        assert!(validate_calendar_time_zone("UTC+15:00").is_err());
        assert!(validate_calendar_time_zone("+05:60").is_err());
        assert!(validate_calendar_time_zone("+123").is_err());
        assert!(validate_calendar_time_zone("ZZ").is_err());
        assert!(validate_calendar_time_zone("GMT99").is_err());
        assert!(validate_calendar_time_zone("GMT+99:99").is_err());
        assert!(validate_calendar_time_zone("Invalid/Zone").is_err());
        assert!(validate_calendar_time_zone("UTC+5:3").is_err());
        assert!(validate_calendar_time_zone("+14:30").is_err());
    }

    /// Verifies compile-time `is_valid_xs_date_time_epoch` calendar/clock edge cases
    /// alongside runtime `parse_xsd_datetime_str` and `parse_xsd_tz_offset_minutes`.
    #[test]
    fn validates_xs_date_time_epochs_and_runtime_values() {
        // Valid epochs: standard Unix epoch and leap-day `24:00:00.000` midnight with `+14:00`.
        assert!(is_valid_xs_date_time_epoch("1970-01-01T00:00:00Z"));
        assert!(is_valid_xs_date_time_epoch("2024-02-29T24:00:00.000+14:00"));
        // Invalid epochs: year 0000, non-leap Feb 29, `24:00:01` overflow, 5-digit leading zero.
        assert!(!is_valid_xs_date_time_epoch("0000-01-01T00:00:00"));
        assert!(!is_valid_xs_date_time_epoch("2023-02-29T00:00:00"));
        assert!(!is_valid_xs_date_time_epoch("2023-01-01T24:00:01"));
        assert!(!is_valid_xs_date_time_epoch("01970-01-01T00:00:00"));

        // Runtime XSD parser with `allow_year_zero = true` accepts `0000` and `24:00:00`.
        let dt = parse_xsd_datetime_str("0000-01-01T24:00:00.000-05:00", true).unwrap();
        assert_eq!(dt.date.year, 0);
        assert_eq!(dt.time.hour, 24);
        assert_eq!(dt.tz, Some("-05:00"));
        // Verify runtime XSD timezone offset bounds (`-05:00` valid, `+14:01` rejected).
        assert_eq!(parse_xsd_tz_offset_minutes("-05:00"), Some(-300));
        assert_eq!(parse_xsd_tz_offset_minutes("+14:01"), None);
    }
}
