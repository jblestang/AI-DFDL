//! Compile-time DFDL calendar property syntax and timezone name validation.
//!
//! Lives in `dfdl_sir::common` so `dfdl-hir` can validate `dfdl:calendarLanguage`,
//! `dfdl:calendarTimeZone`, and `dfdl:binaryCalendarEpoch` without depending on
//! `dfdl-kernel` (and therefore without pulling `jiff` or `icu_*` into schema compilation).
//!
//! # Key Invariants
//!
//! - **Parity with `jiff`'s bundled TZDB**: [`IANA_TIMEZONE_NAMES`] and
//!   [`CLDR_DFDL_TZ_ALIASES`] are strictly sorted and guarded by a parity test in
//!   `dfdl-kernel::shared::calendar::tz` against `jiff::tz::TimeZoneDatabase::bundled()`.
//! - **Exact-case matching**: [`is_known_tz_name`] uses binary search on exact-case
//!   entries and excludes synthetic `"Etc/Unknown"`.
//! - **`#![no_std]` compatible**: zero `std`, `jiff`, or `icu_*` dependencies.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (`calendarLanguage`, `calendarTimeZone`)
//! - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (`binaryCalendarEpoch`)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:dateTime` lexical space)

extern crate alloc;


use dfdl_infoset::iso_calendar::is_valid_tz_hm_range;
use dfdl_types::error::{DFDLError, DFDLResult};

mod epoch;
mod tz_table;

pub use self::epoch::is_valid_xs_date_time_epoch;
pub use self::tz_table::{
    is_known_tz_name, lookup_cldr_tz_alias, CompiledTimeZone, TzAliasTarget, CLDR_DFDL_TZ_ALIASES,
    IANA_TIMEZONE_NAMES,
};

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
pub fn validate_calendar_language_syntax(lang: &str) -> DFDLResult<()> {
    // Strip leading/trailing whitespace before splitting into subtags.
    let trimmed = lang.trim();
    // DFDL allows both standard BCP-47 `-` and locale-style `_` separators.
    let mut parts = trimmed.split(['-', '_']);
    // First subtag (primary language) must be 1..=8 ASCII letters; subsequent
    // subtags may include ASCII digits (1..=8 chars) and cannot be empty.
    let valid = match parts.next() {
        Some(first)
            if (1..=8).contains(&first.len()) && first.bytes().all(|b| b.is_ascii_alphabetic()) =>
        {
            parts.all(|seg| {
                (1..=8).contains(&seg.len()) && seg.bytes().all(|b| b.is_ascii_alphanumeric())
            })
        }
        _ => false,
    };
    // Emit a DFDL schema definition error on any syntactic mismatch.
    if !valid {
        return Err(DFDLError::sde(
            dfdl_types::SdeKind::InvalidCalendarConfig,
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
pub fn parse_tz_hm_spec(rest: &str) -> Option<(i32, i32)> {
    let (h, m) = parse_tz_hm_spec_parts(rest)?;
    if is_valid_tz_hm_range(h, m) {
        Some((h, m))
    } else {
        None
    }
}


/// Returned by [`parse_numeric_tz_offset`] when a syntactic numeric offset is out of range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TzOffsetOutOfRange;

/// Parses numeric/fixed timezone forms (`Z`, `Etc/GMT±h[h]`, `UTC/GMT±...`, `±...`)
/// into signed UTC offset minutes without touching the IANA table.
///
/// Returns:
/// - `Ok(Some(minutes))` for valid fixed offset forms (east positive, west negative).
/// - `Ok(None)` when `trimmed` is not a recognized numeric offset form (caller should
///   fall back to IANA/CLDR lookup, which accepts e.g. `GMT0` / `Etc/GMT` and rejects `UTCZ`).
/// - `Err(TzOffsetOutOfRange)` when `trimmed` matches a numeric offset syntax whose range is
///   invalid (e.g. `Etc/GMT+15`, `UTC+14:01`, `+05:60`).
pub fn parse_numeric_tz_offset(trimmed: &str) -> Result<Option<i32>, TzOffsetOutOfRange> {
    // 1. `Etc/GMT±h[h]` (POSIX sign is inverted: `Etc/GMT+5` == `-05:00`, range 0..=14).
    if let Some(after) = trimmed.strip_prefix("Etc/GMT") {
        if let Some((sign, h_str)) = after
            .strip_prefix('+')
            .map(|r| (-1i32, r))
            .or_else(|| after.strip_prefix('-').map(|r| (1i32, r)))
        {
            if (1..=2).contains(&h_str.len()) && h_str.bytes().all(|b| b.is_ascii_digit()) {
                return match h_str.parse::<i32>() {
                    Ok(h) if (0..=14).contains(&h) => {
                        Ok(Some(sign.saturating_mul(h.saturating_mul(60))))
                    }
                    _ => Err(TzOffsetOutOfRange),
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
        if after.is_empty() {
            return Ok(Some(0));
        }
        if let Some((sign, rest)) = after
            .strip_prefix('+')
            .map(|r| (1i32, r))
            .or_else(|| after.strip_prefix('-').map(|r| (-1i32, r)))
        {
            if let Some((h, m)) = parse_tz_hm_spec_parts(rest) {
                return if is_valid_tz_hm_range(h, m) {
                    Ok(Some(
                        sign.saturating_mul(h.saturating_mul(60).saturating_add(m)),
                    ))
                } else {
                    Err(TzOffsetOutOfRange)
                };
            }
        }
    }

    // 3. Bare `±(hh:mm|hhmm|h[h])`
    if let Some((sign, rest)) = trimmed
        .strip_prefix('+')
        .map(|r| (1i32, r))
        .or_else(|| trimmed.strip_prefix('-').map(|r| (-1i32, r)))
    {
        if let Some((h, m)) = parse_tz_hm_spec_parts(rest) {
            return if is_valid_tz_hm_range(h, m) {
                Ok(Some(
                    sign.saturating_mul(h.saturating_mul(60).saturating_add(m)),
                ))
            } else {
                Err(TzOffsetOutOfRange)
            };
        }
    }

    // 4. Bare ISO/XSD `Z` designator.
    if trimmed == "Z" {
        return Ok(Some(0));
    }

    Ok(None)
}

/// Parses and validates `dfdl:calendarTimeZone` into a compact `Copy` [`CompiledTimeZone`]
/// without heap allocation (§13.11).
///
/// Single source of truth for both compile-time validation and static SIR timezone lowering:
/// 1. Empty string (or whitespace-only) -> [`CompiledTimeZone::None`].
/// 2. `Z`, `UTC/GMT±...`, `Etc/GMT±h[h]`, bare `±(hh:mm|hhmm|h[h])` -> `Utc` or `FixedOffsetMinutes`.
/// 3. Exact-case [`IANA_TIMEZONE_NAMES`] -> `Iana(idx)`.
/// 4. [`CLDR_DFDL_TZ_ALIASES`] -> `Utc`, `FixedOffsetMinutes`, or canonical `Iana(idx)`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` when `tz` is non-empty and fails syntax,
/// range, or IANA/CLDR lookup checks.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub fn parse_calendar_time_zone(tz: &str) -> DFDLResult<CompiledTimeZone> {
    let trimmed = tz.trim();
    if trimmed.is_empty() {
        return Ok(CompiledTimeZone::None);
    }
    let err = || {
        DFDLError::sde(
            dfdl_types::SdeKind::InvalidCalendarConfig,
            &alloc::format!("Schema Definition Error: Invalid calendarTimeZone '{}'", tz),
        )
    };

    match parse_numeric_tz_offset(trimmed) {
        Ok(Some(0)) => return Ok(CompiledTimeZone::Utc),
        Ok(Some(mins)) => return Ok(CompiledTimeZone::FixedOffsetMinutes(mins)),
        Err(TzOffsetOutOfRange) => return Err(err()),
        Ok(None) => {}
    }

    // Pre-filter to allowed zone characters before binary-searching static tables.
    let is_iana_chars = trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+' | b' '));
    if !is_iana_chars {
        return Err(err());
    }

    if let Ok(idx) = IANA_TIMEZONE_NAMES.binary_search(&trimmed) {
        let idx_u16 = u16::try_from(idx).map_err(|_| err())?;
        return Ok(CompiledTimeZone::Iana(idx_u16));
    }

    if let Some(target) = lookup_cldr_tz_alias(trimmed) {
        return match target {
            TzAliasTarget::FixedMinutes(0) => Ok(CompiledTimeZone::Utc),
            TzAliasTarget::FixedMinutes(mins) => Ok(CompiledTimeZone::FixedOffsetMinutes(mins)),
            TzAliasTarget::Iana(canonical) => {
                let idx = IANA_TIMEZONE_NAMES
                    .binary_search(&canonical)
                    .map_err(|_| err())?;
                let idx_u16 = u16::try_from(idx).map_err(|_| err())?;
                Ok(CompiledTimeZone::Iana(idx_u16))
            }
        };
    }

    Err(err())
}

/// Validates `dfdl:calendarTimeZone` syntax without heap allocations (§13.11).
///
/// Thin wrapper around [`parse_calendar_time_zone`].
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
pub fn validate_calendar_time_zone(tz: &str) -> DFDLResult<()> {
    parse_calendar_time_zone(tz).map(|_| ())
}


/// Unit tests for BCP-47 language syntax, `calendarTimeZone`, and `binaryCalendarEpoch`.
#[cfg(test)]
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

    /// Verifies `parse_calendar_time_zone` returns compact typed variants and that
    /// `CLDR_DFDL_TZ_ALIASES` stays strictly sorted with valid IANA targets.
    #[test]
    fn parses_compiled_time_zones_and_validates_alias_table() {
        assert_eq!(
            parse_calendar_time_zone("").ok(),
            Some(CompiledTimeZone::None)
        );
        assert_eq!(
            parse_calendar_time_zone("   ").ok(),
            Some(CompiledTimeZone::None)
        );

        for utc in [
            "Z",
            "UTC",
            "utc",
            "GMT",
            "gmt",
            "+00:00",
            "-00:00",
            "UTC+0",
            "GMT-0000",
            "Etc/GMT+0",
            "Etc/GMT-0",
        ] {
            assert_eq!(
                parse_calendar_time_zone(utc).ok(),
                Some(CompiledTimeZone::Utc),
                "expected Utc for '{utc}'"
            );
        }

        assert_eq!(
            parse_calendar_time_zone("+05:30").ok(),
            Some(CompiledTimeZone::FixedOffsetMinutes(330))
        );
        assert_eq!(
            parse_calendar_time_zone("-0500").ok(),
            Some(CompiledTimeZone::FixedOffsetMinutes(-300))
        );
        assert_eq!(
            parse_calendar_time_zone("UTC+5").ok(),
            Some(CompiledTimeZone::FixedOffsetMinutes(300))
        );
        assert_eq!(
            parse_calendar_time_zone("GMT-4").ok(),
            Some(CompiledTimeZone::FixedOffsetMinutes(-240))
        );
        assert_eq!(
            parse_calendar_time_zone("Etc/GMT+5").ok(),
            Some(CompiledTimeZone::FixedOffsetMinutes(-300))
        );
        assert_eq!(
            parse_calendar_time_zone("Etc/GMT-14").ok(),
            Some(CompiledTimeZone::FixedOffsetMinutes(840))
        );
        assert_eq!(
            parse_calendar_time_zone("EDT").ok(),
            Some(CompiledTimeZone::FixedOffsetMinutes(-240))
        );
        assert_eq!(
            parse_calendar_time_zone("IST").ok(),
            Some(CompiledTimeZone::FixedOffsetMinutes(330))
        );
        assert_eq!(
            parse_calendar_time_zone("JST").ok(),
            Some(CompiledTimeZone::FixedOffsetMinutes(540))
        );

        assert_eq!(
            parse_calendar_time_zone("America/New_York")
                .ok()
                .and_then(CompiledTimeZone::iana_name),
            Some("America/New_York")
        );
        assert_eq!(
            parse_calendar_time_zone("Eastern Time")
                .ok()
                .and_then(CompiledTimeZone::iana_name),
            Some("America/New_York")
        );
        assert_eq!(
            parse_calendar_time_zone("usnyc")
                .ok()
                .and_then(CompiledTimeZone::iana_name),
            Some("America/New_York")
        );
        assert_eq!(
            parse_calendar_time_zone("GMT0")
                .ok()
                .and_then(CompiledTimeZone::iana_name),
            Some("GMT0")
        );
        assert_eq!(
            parse_calendar_time_zone("Etc/GMT")
                .ok()
                .and_then(CompiledTimeZone::iana_name),
            Some("Etc/GMT")
        );

        for invalid in [
            "Etc/GMT+15",
            "Etc/GMT+005",
            "UTC+14:01",
            "UTCZ",
            "Invalid/Zone",
        ] {
            assert_eq!(
                parse_calendar_time_zone(invalid).err().map(|e| e.kind),
                Some(dfdl_types::DFDLErrorKind::SchemaDefinition),
                "expected SDE for '{invalid}'"
            );
        }

        assert!(CLDR_DFDL_TZ_ALIASES
            .windows(2)
            .all(|w| matches!((w.first(), w.get(1)), (Some((a, _)), Some((b, _))) if a < b)));
        for &(alias, target) in CLDR_DFDL_TZ_ALIASES {
            if let TzAliasTarget::Iana(canon) = target {
                assert!(
                    IANA_TIMEZONE_NAMES.binary_search(&canon).is_ok(),
                    "CLDR alias '{alias}' targets unknown IANA zone '{canon}'"
                );
            }
        }
    }

    /// Verifies compile-time `is_valid_xs_date_time_epoch` calendar and clock edge cases.
    #[test]
    fn validates_xs_date_time_epochs() {
        // Valid epochs: standard Unix epoch and leap-day `24:00:00.000` midnight with `+14:00`.
        assert!(is_valid_xs_date_time_epoch("1970-01-01T00:00:00Z"));
        assert!(is_valid_xs_date_time_epoch("2024-02-29T24:00:00.000+14:00"));
        // Invalid epochs: year 0000, non-leap Feb 29, `24:00:01` overflow, 5-digit leading zero.
        assert!(!is_valid_xs_date_time_epoch("0000-01-01T00:00:00"));
        assert!(!is_valid_xs_date_time_epoch("2023-02-29T00:00:00"));
        assert!(!is_valid_xs_date_time_epoch("2023-01-01T24:00:01"));
        assert!(!is_valid_xs_date_time_epoch("01970-01-01T00:00:00"));
    }
}
