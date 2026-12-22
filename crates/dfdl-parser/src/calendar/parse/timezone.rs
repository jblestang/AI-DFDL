//! Timezone token scanning, strict validation, and DST-aware offset normalization.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::calendar::tz::MULTI_WORD_TZ_ALIASES;

/// Normalizes a numeric UTC offset string into canonical `±HH:MM` format.
///
/// Accepts `±HH:MM`, `±H:MM`, `±HH`, `±H`, and `±HHMM` shapes within XML Schema
/// offset bounds (`-14:00..=+14:00`, i.e., hours `< 14` with minutes `00..=59`, or `14:00`).
/// Negative-zero variants (`"-00:00"`, `"-0000"`, `"-00"`) are coerced to `"+00:00"` under
/// `CalendarCheckPolicy::Lax` and rejected under `CalendarCheckPolicy::Strict`.
///
/// # Edge Cases
/// * Hours with 3+ digits (such as `"+005:00"`) are rejected even if mathematically `< 14`.
/// * Minutes `>= 60` or `14:01..=14:59` are rejected in both `Strict` and `Lax` modes per XSD.
/// * Signed forms without a leading `'+'` or `'-'` (e.g. `"05:00"`) return `None`.
///
/// # Examples
/// ```text
/// "+5"      -> Some("+05:00")
/// "-0530"   -> Some("-05:30")
/// "+14:00"  -> Some("+14:00")
/// "+14:01"  -> None (exceeds XML Schema ±14:00 limit)
/// "-00:00"  -> Some("+00:00") in Lax, None in Strict
/// ```
///
/// # Arguments
/// * `tz` - Raw numeric offset slice (leading/trailing whitespace is trimmed).
/// * `check_policy` - Policy governing `-00:00` negative-zero acceptance.
///
/// # Returns
/// `Some("")` for an empty/whitespace-only input, `Some("±HH:MM")` on success, or `None`
/// when syntax or bounds are invalid.
///
/// # Normative References
/// * [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Timezone offset range `±14:00`)
/// * [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
fn normalize_numeric_tz(
    tz: &str,
    check_policy: dfdl_sir::types::CalendarCheckPolicy,
) -> Option<String> {
    // Strip surrounding whitespace; empty input represents a zoneless timestamp.
    let t = tz.trim();
    if t.is_empty() {
        return Some(String::new());
    }
    // XML Schema forbids `-00:00`; Lax coerces it to `+00:00`, Strict rejects it.
    if t == "-00:00" || t == "-0000" || t == "-00" {
        return if check_policy == dfdl_sir::types::CalendarCheckPolicy::Lax {
            Some(String::from("+00:00"))
        } else {
            None
        };
    }
    // Require explicit `+` or `-` sign prefix (unsigned offsets fall back to TZDB name lookup).
    let (sign, rest) = if let Some(r) = t.strip_prefix('+') {
        ('+', r)
    } else {
        let r = t.strip_prefix('-')?;
        ('-', r)
    };
    // Dispatch between colon-separated (`±H:MM` / `±HH:MM`) and compact digit forms.
    let parts: Vec<&str> = rest.split(':').collect();
    if parts.len() == 2 {
        // Colon-separated form: `H:MM` or `HH:MM`.
        if let (Some(p0), Some(p1)) = (parts.first(), parts.get(1)) {
            // Require 1..=2 ASCII hour digits and exactly 2 ASCII minute digits
            // (checking `is_ascii_digit()` prevents nested `+`/`-` signs inside hour/minute parts).
            if !p0.is_empty()
                && p0.bytes().all(|b| b.is_ascii_digit())
                && p1.len() == 2
                && p1.bytes().all(|b| b.is_ascii_digit())
            {
                if let (Ok(h), Ok(m)) = (p0.parse::<u32>(), p1.parse::<u32>()) {
                    // Enforce XML Schema offset cap (`-14:00..=+14:00`) and max 2 hour digits.
                    if p0.len() <= 2 && ((h < 14 && m <= 59) || (h == 14 && m == 0)) {
                        return Some(alloc::format!("{}{:02}:{:02}", sign, h, m));
                    }
                }
            }
        }
    } else if parts.len() == 1 && !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
        // Compact digit-only form: `H`, `HH` (`<= 14`), or `HHMM` (`3`-digit compact offsets are invalid).
        if rest.len() == 1 || rest.len() == 2 {
            // Hour-only offset (`±H` or `±HH`) defaults minutes to `:00`.
            if let Ok(h) = rest.parse::<u32>() {
                if h <= 14 {
                    return Some(alloc::format!("{}{:02}:00", sign, h));
                }
            }
        } else if rest.len() == 4 {
            // Packed four-digit offset (`±HHMM`) split into 2-digit hour (`..2`) and minute (`2..`).
            if let (Some(h_str), Some(m_str)) = (rest.get(..2), rest.get(2..)) {
                if let (Ok(h), Ok(m)) = (h_str.parse::<u32>(), m_str.parse::<u32>()) {
                    // Enforce XML Schema offset cap: `-14:00..=+14:00`.
                    if (h < 14 && m <= 59) || (h == 14 && m == 0) {
                        return Some(alloc::format!("{}{:02}:{:02}", sign, h, m));
                    }
                }
            }
        }
    }
    // Unrecognized shape (e.g. `±HMM`, multiple colons) or out-of-range offset.
    None
}

/// Normalizes a calendar time zone string at a fixed winter reference date (`2020-01-01`).
///
/// Used during pattern token scanning when the final civil date/time may not yet be known;
/// DST is disabled (`observe_dst = false`). Named zones are re-evaluated later at the
/// resolved civil timestamp in `parse_calendar_with_compiled_opts`.
///
/// # Arguments
/// * `tz` - Raw timezone token or identifier.
/// * `check_policy` - Policy governing numeric `-00:00` offsets.
///
/// # Returns
/// `Some(canonical_offset)` (`""` or `"±HH:MM"`) or `None` if `tz` cannot be resolved.
///
/// # Normative References
/// * [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
pub(crate) fn normalize_calendar_tz(
    tz: &str,
    check_policy: dfdl_sir::types::CalendarCheckPolicy,
) -> Option<String> {
    normalize_calendar_tz_for_date(tz, 2020, 1, 1, false, check_policy)
}

/// Normalizes a calendar time zone at civil date/time `(year, month, day, hour, minute, second)`.
///
/// Handles empty strings, UTC aliases (`"Z"`, `"GMT"`, `"UTC"`, `"unk"`), `"GMT±..."` /
/// `"UTC±..."` prefixes, numeric offsets (`±...`), and named/IANA/abbreviated time zones
/// via `crate::calendar::tz::effective_tz_offset_minutes_at_hms`.
///
/// # Resolution Order
/// 1. Empty/whitespace -> `Some("")` (zoneless).
/// 2. Case-insensitive `"Z"`, `"GMT"`, `"UTC"`, `"unk"` -> `Some("+00:00")`.
/// 3. `"GMT±..."` / `"UTC±..."` (any case) -> delegates suffix to `normalize_numeric_tz`.
///    Non-signed suffixes like `"GMT0"` fall through to step 5 (TZDB lookup).
/// 4. Leading `'+'` / `'-'` -> `normalize_numeric_tz`.
/// 5. Named/IANA/abbreviation lookup -> `crate::calendar::tz::effective_tz_offset_minutes_at_hms`.
///
/// # Examples
/// ```text
/// tz="America/New_York", 2024-07-01 12:00:00, observe_dst=true  -> Some("-04:00")
/// tz="America/New_York", 2024-07-01 12:00:00, observe_dst=false -> Some("-05:00")
/// tz="America/New_York", 2024-03-10 02:30:00, reject_gap=true   -> None (DST spring-forward gap)
/// tz="GMT+05:30", ...                                           -> Some("+05:30")
/// ```
///
/// # Arguments
/// * `tz` - Time zone string to normalize (trimmed before matching).
/// * `year` - Proleptic Gregorian year for DST rule evaluation.
/// * `month` - 1-based month (`1..=12`).
/// * `day` - 1-based day of month.
/// * `hour` - Wall-clock hour (`0..=23`).
/// * `minute` - Wall-clock minute (`0..=59`).
/// * `second` - Wall-clock second (`0..=59`).
/// * `observe_dst` - Whether Daylight Saving Time transitions apply.
/// * `reject_gap` - When `true`, non-existent spring-forward DST gap wall times return `None`.
/// * `check_policy` - Policy governing `-00:00` numeric offsets.
///
/// # Returns
/// `Some("")` for empty `tz`, `Some("±HH:MM")` on resolution success, or `None` if invalid
/// or rejected due to a DST gap.
///
/// # Normative References
/// * [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (`dfdl:calendarTimeZone`, `dfdl:calendarObserveDST`)
pub(crate) fn normalize_calendar_tz_for_date_at_hms(
    tz: &str,
    dt: crate::calendar::tz::CivilDateTime,
    observe_dst: bool,
    reject_gap: bool,
    check_policy: dfdl_sir::types::CalendarCheckPolicy,
) -> Option<String> {
    // Empty or whitespace-only zone produces a zoneless canonical string.
    let t = tz.trim();
    if t.is_empty() {
        return Some(String::new());
    }
    // Canonical zero-offset aliases (`unk` represents ICU unknown zone `Etc/Unknown` / GMT+00:00).
    if t.eq_ignore_ascii_case("Z")
        || t.eq_ignore_ascii_case("GMT")
        || t.eq_ignore_ascii_case("UTC")
        || t.eq_ignore_ascii_case("unk")
    {
        return Some(String::from("+00:00"));
    }
    // Check whether an explicit `+`/`-` numeric suffix follows `"GMT"`/`"UTC"`.
    if let Some(r) = t
        .strip_prefix("GMT")
        .or_else(|| t.strip_prefix("UTC"))
        .or_else(|| t.strip_prefix("gmt"))
        .or_else(|| t.strip_prefix("utc"))
    {
        if r.starts_with('+') || r.starts_with('-') {
            // Delegate offset part (e.g. `"+05:30"`, `"-5"`) directly to numeric offset normalization.
            return normalize_numeric_tz(r, check_policy);
        }
        // Non-signed suffixes fall through to TZDB lookup so valid zone IDs like `"GMT0"` resolve cleanly.
    }
    // Bare signed numeric offsets bypass TZDB lookup.
    if t.starts_with('+') || t.starts_with('-') {
        return normalize_numeric_tz(t, check_policy);
    }
    // Look up named / IANA / multi-word timezone offset in minutes at the exact wall-clock instant.
    if let Some(mins) =
        crate::calendar::tz::effective_tz_offset_minutes_at_hms(t, dt, observe_dst, reject_gap)
    {
        // Convert signed minute offset into canonical `±HH:MM` format (`+00:00` when zero;
        // `unsigned_abs` avoids negation overflow on `i32::MIN`).
        let sign = if mins < 0 { '-' } else { '+' };
        let abs_m = mins.unsigned_abs();
        return Some(alloc::format!(
            "{}{:02}:{:02}",
            sign,
            abs_m / 60,
            abs_m % 60
        ));
    }
    // Unknown timezone name or non-existent DST gap wall time (`reject_gap == true`).
    None
}

/// Normalizes a calendar time zone at civil date `(year, month, day)` and wall `hour`.
///
/// Convenience wrapper over `normalize_calendar_tz_for_date_at_hms` setting `minute = 0`,
/// `second = 0`, and `reject_gap = false`.
///
/// # Examples
/// ```text
/// ("America/New_York", 2024, 1, 15, 12, true,  Strict) -> Some("-05:00")
/// ("America/New_York", 2024, 7, 15, 12, true,  Strict) -> Some("-04:00")
/// ("America/New_York", 2024, 7, 15, 12, false, Strict) -> Some("-05:00")
/// ```
///
/// # Arguments
/// * `tz` - Raw time zone string.
/// * `year` - Proleptic Gregorian year.
/// * `month` - 1-based month (`1..=12`).
/// * `day` - 1-based day of month.
/// * `hour` - Hour of day (`0..=23`).
/// * `observe_dst` - Whether DST transitions are observed.
/// * `check_policy` - Policy governing numeric `-00:00` offsets.
///
/// # Returns
/// `Some(canonical_offset)` or `None` if `tz` is invalid.
///
/// # Normative References
/// * [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (`dfdl:calendarObserveDST`)
pub(crate) fn normalize_calendar_tz_for_date_at(
    tz: &str,
    year: i64,
    month: usize,
    day: i64,
    hour: u32,
    observe_dst: bool,
    check_policy: dfdl_sir::types::CalendarCheckPolicy,
) -> Option<String> {
    normalize_calendar_tz_for_date_at_hms(
        tz,
        crate::calendar::tz::CivilDateTime {
            year,
            month,
            day,
            hour,
            minute: 0,
            second: 0,
        },
        observe_dst,
        false,
        check_policy,
    )
}

/// Normalizes a calendar time zone at noon (`12:00:00`) on civil date `(year, month, day)`.
///
/// Convenience wrapper over `normalize_calendar_tz_for_date_at` for date-only elements (`xs:date`)
/// and static schema-time timezone validation. Evaluating at `12:00:00` avoids midnight DST
/// boundary transitions (most zones transition at `01:00`–`03:00`).
///
/// # Examples
/// ```text
/// ("America/New_York", 2024, 1, 15, true, Strict) -> Some("-05:00")
/// ("America/New_York", 2024, 7, 15, true, Strict) -> Some("-04:00")
/// ```
///
/// # Arguments
/// * `tz` - Raw time zone string.
/// * `year` - Proleptic Gregorian year.
/// * `month` - 1-based month (`1..=12`).
/// * `day` - 1-based day of month.
/// * `observe_dst` - Whether DST transitions are observed.
/// * `check_policy` - Policy governing numeric `-00:00` offsets.
///
/// # Returns
/// `Some(canonical_offset)` or `None` if `tz` is invalid.
///
/// # Normative References
/// * [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
pub(crate) fn normalize_calendar_tz_for_date(
    tz: &str,
    year: i64,
    month: usize,
    day: i64,
    observe_dst: bool,
    check_policy: dfdl_sir::types::CalendarCheckPolicy,
) -> Option<String> {
    normalize_calendar_tz_for_date_at(tz, year, month, day, 12, observe_dst, check_policy)
}

/// Validates strict localized `GMT`/`UTC` offset syntax (`GMT`/`UTC` or `GMT±...`/`UTC±...`).
///
/// When `require_long_hhmm` is `true` (used by `OOOO` and `ZZZZ` patterns), only bare
/// `GMT`/`UTC` or exact `±HH:MM` (5 bytes after sign) is accepted. Otherwise, short
/// `±H`, `±HH`, `±H:MM`, and `±HH:MM` forms are permitted.
///
/// # Examples
/// ```text
/// t="GMT",       require_long_hhmm=true  -> true
/// t="GMT+05:30", require_long_hhmm=true  -> true
/// t="GMT+5",     require_long_hhmm=true  -> false (requires ±HH:MM)
/// t="UTC-5:30",  require_long_hhmm=false -> true
/// t="gmt+05:30", require_long_hhmm=false -> false (Strict requires uppercase prefix)
/// ```
///
/// # Arguments
/// * `t` - Trimmed timezone candidate token.
/// * `require_long_hhmm` - Whether `±HH:MM` format is mandatory when an offset is present.
///
/// # Returns
/// `true` if `t` conforms to strict GMT/UTC localized offset syntax.
///
/// # Normative References
/// * [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html) (Localized GMT Format `O`, `ZZZZ`)
pub(super) fn is_strict_gmt_utc_offset(t: &str, require_long_hhmm: bool) -> bool {
    // Strip required `"GMT"` or `"UTC"` prefix (case-sensitive in Strict mode).
    let Some(rest) = t.strip_prefix("GMT").or_else(|| t.strip_prefix("UTC")) else {
        return false;
    };
    // Bare `"GMT"` or `"UTC"` (zero offset) is valid in both short and long localized forms.
    if rest.is_empty() {
        return true;
    }
    // Any non-empty trailing offset after `"GMT"`/`"UTC"` must begin with `'+'` or `'-'`.
    let Some(num) = rest.strip_prefix('+').or_else(|| rest.strip_prefix('-')) else {
        return false;
    };
    if require_long_hhmm {
        // Long form (`OOOO` / `ZZZZ`) requires exact 5-byte `HH:MM` after the sign.
        // Byte indexing `.get(2)` is UTF-8 safe only alongside `.bytes()` digit verification.
        return num.len() == 5
            && num.as_bytes().get(2) == Some(&b':')
            && num
                .bytes()
                .enumerate()
                .all(|(i, b)| i == 2 || b.is_ascii_digit());
    }
    // Short form (`O..OOO`, `Z..ZZZ`) accepts:
    // 1. `H` or `HH` (1 or 2 ASCII digits),
    ((1..=2).contains(&num.len()) && num.bytes().all(|b| b.is_ascii_digit()))
        // 2. `H:MM` (4 bytes with `:` at index 1 and ASCII digits elsewhere), or
        || (num.len() == 4
            && num.as_bytes().get(1) == Some(&b':')
            && num
                .bytes()
                .enumerate()
                .all(|(i, b)| i == 1 || b.is_ascii_digit()))
        // 3. `HH:MM` (5 bytes with `:` at index 2 and ASCII digits elsewhere).
        || (num.len() == 5
            && num.as_bytes().get(2) == Some(&b':')
            && num
                .bytes()
                .enumerate()
                .all(|(i, b)| i == 2 || b.is_ascii_digit()))
}

/// Validates a timezone token against LDML pattern field rules under `CalendarCheckPolicy::Strict`.
///
/// Enforces width- and letter-specific syntax:
/// * `'X'` / `'x'`: ISO-8601 offsets (`'Z'` allowed only for `'X'`, never `'x'`; `X`/`x` -> `±HH` or `±HHMM`,
///   `XX`/`xx`/`XXXX`/`xxxx` -> `±HHMM`, `XXX`/`xxx`/`XXXXX`+ -> `±HH:MM`).
/// * `'O'`: localized GMT (`GMT±...`, requiring long `±HH:MM` for `tz_count >= 4`).
/// * `'Z'`: `Z..ZZZ` accepts RFC-822 `±HHMM` or short GMT/UTC; `ZZZZ` requires long GMT/UTC;
///   `ZZZZZ`+ accepts `'Z'` or `±HH:MM`.
/// * `'z'` / `'v'`: generic/specific zone names (must not be empty, signed numeric, `'Z'`, or contain `'/'`).
/// * `'V'`: time zone IDs (`VV` requires IANA `'/'`, `"UTC"`, or `"GMT"`).
///
/// # Examples
/// ```text
/// cand="Z",                tz_ch='X', tz_count=1 -> true
/// cand="Z",                tz_ch='x', tz_count=1 -> false ('x' forbids 'Z')
/// cand="+0530",            tz_ch='X', tz_count=3 -> false ('XXX' requires colon ±HH:MM)
/// cand="America/New_York", tz_ch='V', tz_count=2 -> true
/// cand="EST",              tz_ch='V', tz_count=2 -> false ('VV' requires '/' or UTC/GMT)
/// ```
///
/// # Arguments
/// * `cand` - Candidate timezone substring (trimmed internally).
/// * `tz_ch` - LDML timezone pattern character.
/// * `tz_count` - Repetition count of `tz_ch` in the pattern.
///
/// # Returns
/// `true` if `cand` satisfies the strict LDML syntax for `(tz_ch, tz_count)`.
///
/// # Normative References
/// * [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html) (Time Zone Pattern Fields)
/// * [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175)
pub(super) fn is_valid_strict_tz_token(cand: &str, tz_ch: char, tz_count: usize) -> bool {
    let t = cand.trim();
    match tz_ch {
        'X' | 'x' => {
            // `'X'` allows uppercase `'Z'` for UTC; `'x'` forbids `'Z'`; neither allows lowercase `'z'`.
            if t == "Z" {
                return tz_ch == 'X';
            }
            if t == "z" {
                return false;
            }
            // Otherwise must be a signed numeric ISO offset whose punctuation matches `tz_count`.
            let Some(rest) = t.strip_prefix('+').or_else(|| t.strip_prefix('-')) else {
                return false;
            };
            if tz_count == 1 {
                // `X` / `x`: `±HH` (2 digits) or `±HHMM` (4 digits) with no colon.
                !rest.contains(':')
                    && (rest.len() == 2 || rest.len() == 4)
                    && rest.bytes().all(|b| b.is_ascii_digit())
            } else if tz_count == 2 || tz_count == 4 {
                // `XX` / `XXXX` / `xx` / `xxxx`: compact `±HHMM` (4 digits, no colon).
                rest.len() == 4 && rest.bytes().all(|b| b.is_ascii_digit())
            } else {
                // `XXX` / `XXXXX`+: extended `±HH:MM` (5 bytes with `:` at index 2).
                rest.len() == 5
                    && rest.as_bytes().get(2) == Some(&b':')
                    && rest
                        .bytes()
                        .enumerate()
                        .all(|(i, b)| i == 2 || b.is_ascii_digit())
            }
        }
        // `O..OOO` allows short `GMT±H(:MM)`; `OOOO`+ requires `GMT±HH:MM`.
        'O' => is_strict_gmt_utc_offset(t, tz_count >= 4),
        'Z' => {
            if tz_count < 4 {
                // `Z`, `ZZ`, `ZZZ`: RFC-822 5-byte `±HHMM` or short localized GMT/UTC.
                let is_rfc822 = (t.starts_with('+') || t.starts_with('-'))
                    && t.len() == 5
                    && t.get(1..)
                        .is_some_and(|r| r.bytes().all(|b| b.is_ascii_digit()));
                is_rfc822 || is_strict_gmt_utc_offset(t, false)
            } else if tz_count == 4 {
                // `ZZZZ`: long localized GMT/UTC (`GMT±HH:MM` or bare `GMT`/`UTC`).
                is_strict_gmt_utc_offset(t, true)
            } else {
                // `ZZZZZ`+: ISO-8601 extended `'Z'` or 6-byte `±HH:MM` (`:` at index 3 including sign).
                t == "Z"
                    || ((t.starts_with('+') || t.starts_with('-'))
                        && t.len() == 6
                        && t.as_bytes().get(3) == Some(&b':')
                        && t.get(1..).is_some_and(|r| {
                            r.bytes()
                                .enumerate()
                                .all(|(i, b)| i == 2 || b.is_ascii_digit())
                        }))
            }
        }
        'z' | 'v' => {
            // Specific (`z`) and generic (`v`) zone names cannot be empty, signed offsets, `'Z'`/`'z'`, or IANA `'/'` IDs.
            !t.is_empty() && !t.starts_with(['+', '-']) && t != "Z" && t != "z" && !t.contains('/')
        }
        'V' => {
            // Timezone ID (`V`): reject empty, signed offsets, and `'Z'`/`'z'` in all widths.
            if t.is_empty() || t.starts_with(['+', '-']) || t == "Z" || t == "z" {
                false
            } else if tz_count == 2 {
                // `VV` requires an IANA zone ID (`Area/Location`) or `UTC`/`GMT`.
                t.contains('/') || t == "UTC" || t == "GMT"
            } else {
                // `V`, `VVV`, `VVVV` accept generic/short/exemplar zone IDs verified later by TZDB lookup.
                true
            }
        }
        // Any other timezone field character delegates directly to zone normalization.
        _ => true,
    }
}

/// Returns candidate lengths (in bytes from `+`/`-`, including sign) for bounded timezone offsets.
///
/// Ordered from most-preferred to least-preferred length so prefix scanning matches
/// longer forms (e.g. `+05:30` = 6 bytes, `+0530` = 5 bytes) before shorter prefixes
/// (`+05` = 3 bytes, `+5` = 2 bytes) without over-consuming trailing pattern characters.
///
/// # Examples
/// ```text
/// ('X', 3, strict=true)  -> &[6]          // ±HH:MM only
/// ('X', 2, strict=true)  -> &[5]          // ±HHMM only
/// ('X', 1, strict=true)  -> &[5, 3]       // ±HHMM then ±HH
/// ('Z', 3, strict=true)  -> &[5]          // RFC-822 ±HHMM
/// ('X', 3, strict=false) -> &[6, 5, 3, 2] // Lax tries all offset widths
/// ```
///
/// # Arguments
/// * `tz_ch` - LDML timezone pattern character (`'X'`, `'x'`, `'Z'`, etc.).
/// * `tz_count` - Repetition count of `tz_ch`.
/// * `strict` - Whether `CalendarCheckPolicy::Strict` restricts allowed lengths.
///
/// # Returns
/// Static slice of candidate byte lengths (including the leading `+`/`-` sign).
///
/// # Normative References
/// * [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html) (ISO-8601 `X`/`x` and RFC-822 `Z` widths)
fn candidate_tz_offset_lens(tz_ch: char, tz_count: usize, strict: bool) -> &'static [usize] {
    match tz_ch {
        'X' | 'x' => {
            if strict {
                // Strict ISO pattern widths permit only the exact signed byte count for `tz_count`.
                if tz_count == 3 || tz_count >= 5 {
                    // `XXX`, `XXXXX`+: `±HH:MM` (6 bytes).
                    &[6]
                } else if tz_count == 2 || tz_count == 4 {
                    // `XX`, `XXXX`: `±HHMM` (5 bytes).
                    &[5]
                } else {
                    // `X`: `±HHMM` (5 bytes) or `±HH` (3 bytes).
                    &[5, 3]
                }
            } else if tz_count == 1 {
                // Lax `X`/`x` prefers `±HHMM` / `±HH` before `±HH:MM` / `±H`.
                &[5, 3, 6, 2]
            } else if tz_count == 2 || tz_count == 4 {
                // Lax `XX`/`XXXX` prefers `±HHMM` (5 bytes) then `±HH:MM` (6 bytes).
                &[5, 6, 3, 2]
            } else {
                // Lax `XXX`/`XXXXX`+ prefers `±HH:MM` (6 bytes) first.
                &[6, 5, 3, 2]
            }
        }
        'Z' => {
            if strict {
                // Strict `Z..ZZZ` expects 5-byte RFC-822 (`±HHMM`); `ZZZZZ`+ expects 6-byte `±HH:MM`.
                if tz_count < 4 {
                    &[5]
                } else {
                    &[6]
                }
            } else {
                // Lax `Z` allows any signed offset length from longest to shortest.
                &[6, 5, 3, 2]
            }
        }
        // Fallback probe order: `±HH:MM` (6), `±HHMM` (5), `±HH` (3), `±H` (2).
        _ => &[6, 5, 3, 2],
    }
}

/// Checks whether `cand` matches one of the allowed ASCII signed timezone offset shapes.
///
/// Valid shapes are `±D`, `±DD`, `±D:DD`, `±DDDD`, and `±DD:DD` (where `D` is an ASCII digit).
///
/// # Examples
/// ```text
/// "+5"     -> true
/// "-05:30" -> true
/// "+0530"  -> true
/// "+5:30"  -> true
/// "+5:3"   -> false
/// "GMT+5"  -> false (missing leading '+'/'-')
/// ```
///
/// # Arguments
/// * `cand` - Candidate slice starting at a `+` or `-` sign.
///
/// # Returns
/// `true` if `cand` has a valid signed numeric offset shape.
///
/// # Edge Cases
/// Rejects 3-digit compact forms (`±HMM`), partial minutes (`±H:M`), and bare signs (`"+"`/`"-"`).
fn is_valid_offset_shape(cand: &str) -> bool {
    // Must begin with an explicit ASCII `+` or `-` sign.
    let Some(rest) = cand.strip_prefix('+').or_else(|| cand.strip_prefix('-')) else {
        return false;
    };
    // Match exact byte-length patterns so partial prefixes never misclassify trailing text.
    match rest.as_bytes() {
        // `±H` (single-digit hour).
        [d0] => d0.is_ascii_digit(),
        // `±HH` (two-digit hour).
        [d0, d1] => d0.is_ascii_digit() && d1.is_ascii_digit(),
        // `±H:MM` (single-digit hour with colon and two-digit minute).
        [d0, b':', d1, d2] => d0.is_ascii_digit() && d1.is_ascii_digit() && d2.is_ascii_digit(),
        // `±HHMM` (compact four-digit hour and minute).
        [d0, d1, d2, d3] => {
            d0.is_ascii_digit() && d1.is_ascii_digit() && d2.is_ascii_digit() && d3.is_ascii_digit()
        }
        // `±HH:MM` (extended ISO-8601 offset).
        [d0, d1, b':', d2, d3] => {
            d0.is_ascii_digit() && d1.is_ascii_digit() && d2.is_ascii_digit() && d3.is_ascii_digit()
        }
        // Any other byte sequence (including empty or 3-digit offsets) is not a valid shape.
        _ => false,
    }
}

/// Consumes a timezone prefix token from `text`, allowing remaining pattern tokens to follow `z`/`Z`.
///
/// Handles both terminal timezone fields (`at_pat_end == true`, consuming the full trimmed
/// remainder) and mid-pattern timezone fields (`at_pat_end == false`), checking in order:
/// 1. Standalone `'Z'` / `'z'` (rejected upfront when `tz_ch == 'x'`).
/// 2. `"GMT"` / `"UTC"` / `"gmt"` / `"utc"` with optional `±offset` suffix.
/// 3. Bare signed numeric offsets (`+05:30`, `-0500`, `+5`) using `candidate_tz_offset_lens`.
/// 4. Multi-word timezone display aliases from `MULTI_WORD_TZ_ALIASES` delimited by whitespace
///    or punctuation.
/// 5. Single-word/IANA zone identifiers delimited by whitespace, `','`, or `';'`.
///
/// # Examples
/// ```text
/// text="GMT+05:30 2024", at_pat_end=false, tz_ch='O' -> Some(("+05:30", 9))
/// text="+0200-01",       at_pat_end=false, tz_ch='X' -> Some(("+02:00", 5))
/// text="Z",              at_pat_end=true,  tz_ch='x' -> None ('x' forbids 'Z')
/// ```
///
/// # Arguments
/// * `text` - Remaining unparsed input slice.
/// * `at_pat_end` - `true` when this timezone field is the final token in the compiled pattern.
/// * `check_policy` - `Strict` or `Lax` policy governing token shape and `-00:00` handling.
/// * `tz_ch` - LDML timezone pattern character (`'z'`, `'Z'`, `'v'`, `'V'`, `'X'`, `'x'`, `'O'`).
/// * `tz_count` - Repetition count of `tz_ch`.
/// * `allow_ws` - Whether leading/trailing whitespace around the token is permitted.
///
/// # Returns
/// `Some((normalized_offset, bytes_consumed))` on success, or `None` on mismatch/invalid zone.
pub(super) fn consume_calendar_tz_prefix(
    text: &str,
    at_pat_end: bool,
    check_policy: dfdl_sir::types::CalendarCheckPolicy,
    tz_ch: char,
    tz_count: usize,
    allow_ws: bool,
) -> Option<(String, usize)> {
    let strict = check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict;
    // Skip leading whitespace only when `allow_ws` is enabled (`!(strict && trim_kind == None)`),
    // tracking byte length `lead_ws` so consumed offset counts cover skipped spaces accurately.
    let lead_ws = if allow_ws {
        text.len().saturating_sub(text.trim_start().len())
    } else {
        0
    };
    let s = text.get(lead_ws..).unwrap_or("");
    // Empty remainder or unallowed leading whitespace fails immediately.
    if s.is_empty() || (!allow_ws && s.chars().next().is_some_and(char::is_whitespace)) {
        return None;
    }
    // LDML `'x'` never matches literal `'Z'`/`'z'` (only `'X'` does).
    if tz_ch == 'x' && (s.starts_with('Z') || s.starts_with('z')) {
        return None;
    }
    // Fast path when timezone is the final token in the pattern: validate and consume entire tail
    // (supports multi-word names and IANA IDs without needing delimiter heuristics).
    if at_pat_end {
        let candidate = if allow_ws { s.trim() } else { s };
        // When trailing whitespace is disallowed (`!allow_ws`), reject any trailing spaces in `candidate`.
        if !allow_ws && candidate != candidate.trim() {
            return None;
        }
        // In Strict mode, verify the terminal timezone token matches `(tz_ch, tz_count)`.
        if strict && !is_valid_strict_tz_token(candidate, tz_ch, tz_count) {
            return None;
        }
        // Resolve terminal candidate and consume the entire remaining slice (`text.len()`).
        let norm = normalize_calendar_tz(candidate, check_policy)?;
        return Some((norm, text.len()));
    }
    // Mid-pattern timezone field (`!at_pat_end`): probe prefixes cleanly without consuming subsequent tokens.
    if s.starts_with('Z') || s.starts_with('z') {
        // Only treat `'Z'`/`'z'` as a standalone UTC designator if not followed by an alphanumeric char
        // (so `"ZDT"` falls through to zone-name scanning instead of matching `'Z'` + `"DT"`).
        let next_alpha = s.as_bytes().get(1).is_some_and(u8::is_ascii_alphanumeric);
        if !next_alpha {
            let z_slice = s.get(..1).unwrap_or("Z");
            // Strict mode validates whether `'Z'`/`'z'` is allowed for `(tz_ch, tz_count)`.
            if strict && !is_valid_strict_tz_token(z_slice, tz_ch, tz_count) {
                return None;
            }
            let norm = normalize_calendar_tz(z_slice, check_policy)?;
            return Some((norm, lead_ws.saturating_add(1)));
        }
    }
    // Match `GMT`/`UTC` prefixes, greedily probing longer numeric offset suffixes before bare `GMT`/`UTC`.
    for pfx in ["GMT", "UTC", "gmt", "utc"] {
        if let Some(after) = s.strip_prefix(pfx) {
            if after.starts_with('+') || after.starts_with('-') {
                // Probe 6 (`±HH:MM`), 5 (`±HHMM`), 3 (`±HH`), then 2 (`±H`) bytes after `GMT`/`UTC`.
                for &off_len in &[6usize, 5, 3, 2] {
                    if let Some(off_cand) = after.get(..off_len) {
                        if is_valid_offset_shape(off_cand) {
                            let cand_len = pfx.len().saturating_add(off_len);
                            if let Some(cand) = s.get(..cand_len) {
                                // Validate both strict LDML syntax and offset bounds before committing.
                                if (!strict || is_valid_strict_tz_token(cand, tz_ch, tz_count))
                                    && normalize_calendar_tz(cand, check_policy).is_some()
                                {
                                    let norm = normalize_calendar_tz(cand, check_policy)?;
                                    return Some((norm, lead_ws.saturating_add(cand_len)));
                                }
                            }
                        }
                    }
                }
            }
            // No valid numeric offset followed `GMT`/`UTC`; try bare `"GMT"`/`"UTC"`.
            if !strict || is_valid_strict_tz_token(pfx, tz_ch, tz_count) {
                let norm = normalize_calendar_tz(pfx, check_policy)?;
                return Some((norm, lead_ws.saturating_add(pfx.len())));
            }
            // Strict mode rejected the bare `GMT`/`UTC` prefix for this pattern field.
            return None;
        }
    }
    // Match bare `+`/`-` numeric offset using pattern-appropriate candidate lengths.
    if s.starts_with('+') || s.starts_with('-') {
        for &off_len in candidate_tz_offset_lens(tz_ch, tz_count, strict) {
            if let Some(cand) = s.get(..off_len) {
                // Check shape, strict LDML token width, and numeric `±14:00` range.
                if is_valid_offset_shape(cand)
                    && (!strict || is_valid_strict_tz_token(cand, tz_ch, tz_count))
                {
                    if let Some(norm) = normalize_calendar_tz(cand, check_policy) {
                        // Return normalized offset and total bytes including any skipped leading spaces.
                        return Some((norm, lead_ws.saturating_add(off_len)));
                    }
                }
            }
        }
    }
    // Match multi-word localized timezone names (e.g. `"Pacific Standard Time"`) before single-token scan.
    for &mw in MULTI_WORD_TZ_ALIASES {
        if let Some(after) = s.strip_prefix(mw) {
            // Require a word/delimiter boundary immediately after the multi-word alias so prefixes never overmatch.
            if after.is_empty()
                || after
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_whitespace() || matches!(c, ',' | ';' | '.' | '-' | ':'))
            {
                // Enforce strict token validation (e.g. `VV` forbids non-IANA aliases).
                if strict && !is_valid_strict_tz_token(mw, tz_ch, tz_count) {
                    return None;
                }
                let norm = normalize_calendar_tz(mw, check_policy)?;
                return Some((norm, lead_ws.saturating_add(mw.len())));
            }
        }
    }
    // Scan single timezone identifier token ending at whitespace or separator punctuation (`,` / `;`).
    let end = s
        .char_indices()
        .find(|(_, c)| c.is_whitespace() || matches!(*c, ',' | ';'))
        .map(|(i, _)| i)
        .unwrap_or(s.len());
    let cand = s.get(..end).unwrap_or("");
    // Reject tokens that violate Strict LDML rules for `(tz_ch, tz_count)`.
    if strict && !is_valid_strict_tz_token(cand, tz_ch, tz_count) {
        return None;
    }
    // Normalize single-token abbreviation or IANA zone ID (e.g. `"EST"`, `"America/New_York"`).
    let norm = normalize_calendar_tz(cand, check_policy)?;
    Some((norm, lead_ws.saturating_add(end)))
}

/// Normalizes an implicit XML Schema timezone suffix (`"Z"`, `"±HH:MM"`, or lax variants).
///
/// Used by implicit (`calendarPatternKind="implicit"`) `xs:date` and `xs:time` parsing:
/// * Under `CalendarCheckPolicy::Strict`, rejects leading whitespace and permits only
///   empty, `"Z"`, or exact `"±HH:MM"` offsets (preserving `"Z"` rather than converting to `"+00:00"`).
/// * Under `CalendarCheckPolicy::Lax`, also accepts `"z"`, `"GMT"`, `"UTC"`, `"GMT±..."`,
///   `"UTC±..."`, and compact numeric offsets via `normalize_numeric_tz`.
///
/// # Examples
/// ```text
/// tz="Z",         Strict -> Some("Z")
/// tz="z",         Strict -> None
/// tz="z",         Lax    -> Some("Z")
/// tz="GMT+05:30", Strict -> None
/// tz="GMT+05:30", Lax    -> Some("+05:30")
/// tz=" -05:00",   Strict -> None (leading whitespace disallowed)
/// ```
///
/// # Arguments
/// * `tz` - Raw trailing timezone substring following the date or time body.
/// * `check_policy` - Validation policy (`Strict` vs `Lax`).
///
/// # Returns
/// `Some("")` if `tz` is whitespace-only/empty, `Some("Z")` or `Some("±HH:MM")` on success,
/// or `None` if malformed or out of `±14:00` range.
///
/// # Normative References
/// * [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Canonical timezone representation)
/// * [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174)
pub(crate) fn normalize_timezone_suffix(
    tz: &str,
    check_policy: dfdl_sir::types::CalendarCheckPolicy,
) -> Option<String> {
    let t = tz.trim();
    // Empty or whitespace-only timezone suffix produces a zoneless canonical string.
    if t.is_empty() {
        return Some(String::new());
    }
    if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict {
        // Strict implicit XSD parsing forbids leading whitespace between the date/time body and its timezone.
        if tz.starts_with(char::is_whitespace) {
            return None;
        }
        // Preserve uppercase `'Z'` as canonical UTC marker rather than converting to `"+00:00"`.
        if t == "Z" {
            return Some(String::from("Z"));
        }
        // Strict XML Schema timezone requires exact signed 6-byte `±HH:MM` (no `z`, `±HH`, `±HHMM`, or `-00:00`).
        let rest = t.strip_prefix('+').or_else(|| t.strip_prefix('-'))?;
        if rest.len() == 5
            && rest.as_bytes().get(2) == Some(&b':')
            && rest
                .get(..2)
                .is_some_and(|h| h.bytes().all(|b| b.is_ascii_digit()))
            && rest
                .get(3..)
                .is_some_and(|m| m.bytes().all(|b| b.is_ascii_digit()))
        {
            // Range check (`±14:00`) and `-00:00` rejection happen inside `normalize_numeric_tz`.
            return normalize_numeric_tz(t, check_policy);
        }
        // Any non-matching strict suffix (textual zone ID, short offset, etc.) fails.
        return None;
    }
    // Lax mode: preserve `"Z"`/`"z"` as canonical `"Z"`, map bare `GMT`/`UTC` to `"+00:00"`.
    if t == "Z" || t == "z" {
        return Some(String::from("Z"));
    }
    if t.eq_ignore_ascii_case("GMT") || t.eq_ignore_ascii_case("UTC") {
        return Some(String::from("+00:00"));
    }
    // Lax `GMT±...` / `UTC±...` strips prefix and delegates numeric offset normalization.
    if let Some(r) = t
        .strip_prefix("GMT")
        .or_else(|| t.strip_prefix("UTC"))
        .or_else(|| t.strip_prefix("gmt"))
        .or_else(|| t.strip_prefix("utc"))
    {
        if r.starts_with('+') || r.starts_with('-') {
            return normalize_numeric_tz(r, check_policy);
        }
        // Reject bare suffixes like `"GMTfoo"` instead of guessing.
        return None;
    }
    // Fallback for bare numeric offsets (`±H`, `±HH`, `±HHMM`, `±HH:MM`, or Lax `-00:00`).
    normalize_numeric_tz(t, check_policy)
}
