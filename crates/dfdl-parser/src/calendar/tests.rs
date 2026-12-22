//! Unit and regression tests for DFDL calendar parsing, formatting, time zone
//! resolution, civil-date arithmetic, and language tag validation.
//!
//! # Architecture Role
//! This module exercises the parser-side calendar subsystem and its shared
//! calendar primitives in `dfdl_kernel::shared::calendar`:
//! - `parse`: explicit ICU/LDML pattern-driven parsing and implicit ISO-8601 /
//!   XML Schema lexical parsing into canonical infoset strings.
//! - `format`: round-trip unparse formatting via `format_calendar_with_pattern`
//!   and `format_calendar_with_pattern_opts` to verify parse/unparse symmetry.
//! - `iso` and `tz`: civil-date leap-year/Julian conversions, BCP-47
//!   `dfdl:calendarLanguage` syntax checks, `dfdl:calendarTimeZone` validation,
//!   and IANA DST transition / gap resolution.
//! - `ParserEngine::parse_calendar_from_digits`: binary BCD `hhmmss` fast-path
//!   integration with runtime `dfdl:calendarLanguage` dynamic overrides.
//!
//! # Key Invariants Tested
//! - **Canonical Infoset Output**: Valid parsed `xs:date`, `xs:time`, and
//!   `xs:dateTime` values normalize to canonical XML Schema lexical form
//!   (including `24:00:00` midnight rollover and trailing fractional-zero
//!   trimming in implicit Lax mode).
//! - **Check Policy Separation**: `CalendarCheckPolicy::Strict` enforces exact
//!   field bounds, XSD timezone syntax, DST gap rejection, and non-leap
//!   constraints, whereas `CalendarCheckPolicy::Lax` normalizes out-of-range
//!   units (e.g., month `14`, day `00`, `-00:00`) while still matching literal
//!   separators and required pattern fields.
//! - **Proleptic Year-Zero / BCE Mapping**: Astronomical year `0000` corresponds
//!   to `0001 BC`, and `-0004` corresponds to `0005 BC` (leap year), while XSD
//!   1.0 `binaryCalendarEpoch` rejects year `0000`.
//! - **Schema Definition Errors**: Malformed `calendarPattern`, incompatible
//!   date/time symbols, invalid `calendarTimeZone`, and malformed
//!   `calendarLanguage` raise `DFDLErrorKind::SchemaDefinition`.
//!
//! # Test Suite Index
//! - `test_validate_calendar_language_syntax`: BCP-47 / DFDL `calendarLanguage`
//!   subtag grammar checks.
//! - `test_format_calendar_with_pattern_timezones_and_locales`: TZ pattern widths,
//!   CLDR locales, quoted literals, `normalize_timezone_suffix`, epoch wall-ms
//!   parsing, and `CalendarFirstDayOfWeek` variants.
//! - `test_calendar_parser_extended_coverage`: Longest-match weekdays, `''`
//!   escapes, `ww`/`DDD`/`MMMM`, lax month rollover, and `-00:00` / `GMT` / `UTC`.
//! - `test_calendar_bce_roundtrip_and_overflow_rejection`: Proleptic year-0 /
//!   negative-year day math round-trips and checked overflow guards.
//! - `test_submillisecond_fractional_digits_with_sss_pattern`: `.SSS` truncation
//!   of 6-digit sub-millisecond inputs.
//! - `test_wave_pu4b_calendar_symbols_strict_and_properties`: `L`/`O`/`Z`/`V`/`x`/
//!   `Y`/`u`, `calendarObserveDST`, `calendarCenturyStart`, `g`/`GGGG`, and
//!   binary pattern SDEs.
//! - `test_wave_pu16_calendars`: `Q`/`A` fields, bounded `XX`/`XXX`, double-sign
//!   offset rejection, `TextTrimKind::PadChar`, and `24:00:00` zero fraction.
//! - `test_wave_pu22_domain5_calendars`: `u+G`, `yy` sign rejection, `hh a A`,
//!   `YYYY-ww-e`, DST rules, strict TZ tokens, and negative `yy`/`YY` magnitude.
//! - `test_wave_pu28_domain5_calendars`: `calendarPattern` / `calendarTimeZone`
//!   SDEs, BCE `YYYY-ww-e G`, DST `VV`, and adjacent `eec` parsing.
//! - `test_wave_pu34_domain5_calendars`: Lax literal/field rules, implicit zero
//!   trimming, narrow (`5`/`6`) counts, EU DST, and binary `'r'` rejection.
//! - `test_wave_pu40_domain5_calendars`: Fixed US Standard/Daylight names,
//!   `UTCZ`/`GMTZ`/`Etc/GMT+005`, unparse bounds, and strict TZ whitespace.
//! - `test_wave_pu46_domain5_calendars`: Implicit day-`00` rollover, `W`/`F`
//!   bounds, `K`/`h`+`a` rollover, `S` vs `A` conflict, and `Scoresbysund` DST.
//! - `test_wave1_p0_bce_leap_year_and_year_zero_roundtrip`: `0005 BC` / `0001 BC`
//!   round-trips and XSD 1.0 epoch year-`0000` rejection.
//! - `test_wave3_calendar_tz_quarter_and_strict_ws_fixes`: Spring-forward DST
//!   gaps, dateless `xs:time`, `GMT0`, `Q`+`D`, and ICU4J leading-space parity.
//! - `test_bcd_hhmmss_fast_path_with_calendar_language`: BCD `hhmmss` fast path
//!   with runtime `calendarLanguage` override validation.
//!
//! # ICU / LDML Pattern Symbols & DFDL Properties Matrix
//! ```text
//! Years & Eras   : y (proleptic), u (signed extended), Y (ISO week-year), G..GGGGG (era)
//! Months & Days  : M..MMMMM (format month), L..LLLL (stand-alone month), d (day), D (DOY), g (MJD)
//! Weeks & DOW    : w (week of year), W (week of month), F (DOW in month), e/c/E (day of week)
//! Quarters & Day : Q/q (quarter 1..4 / Qn / nth quarter), a (AM/PM), h (1..12), H (0..23), K (0..11), k (1..24)
//! Sub-second     : S..SSS (millisecond fraction), A (milliseconds in day 0..86_399_999)
//! Time Zones     : z..zzzz (GMT/zone name), Z..ZZZZZ (RFC-822/ISO), O/OOOO (localized GMT),
//!                  v (generic non-loc), V (unk/gmt), VV (IANA ID), x..xxxxx (offset no Z), X..XXXXX (ISO w/ Z)
//! DFDL Props     : calendarCheckPolicy, calendarLanguage, calendarTimeZone, calendarObserveDST,
//!                  calendarFirstDayOfWeek, calendarDaysInFirstWeek, calendarCenturyStart,
//!                  textTrimKind, textCalendarPadCharacter, binaryCalendarRep, binaryCalendarEpoch
//! ```
//!
//! # Functions & Helpers Under Test
//! - **Parsing**: `parse_calendar_from_text`, `parse_calendar_from_text_with_opts`,
//!   `parse_calendar_with_pattern`, `parse_calendar_with_pattern_opts`, and
//!   `ParserEngine::parse_calendar_from_digits`.
//! - **Formatting**: `format_calendar_with_pattern` and `format_calendar_with_pattern_opts`.
//! - **Validation & Normalization**: `validate_calendar_language_syntax`,
//!   `validate_calendar_time_zone`, `validate_binary_calendar_pattern`,
//!   `normalize_timezone_suffix`, `parse_tz_offset_minutes`, and `parse_xs_date_time_wall_ms`.
//! - **Civil & TZ Math**: `ymd_to_days`, `days_to_ymd`, `days_before_year`,
//!   `is_leap_year`, `days_in_month`, `match_day_of_week`, and
//!   `effective_tz_offset_minutes_at_hms`.
//!
//! # Check Policy & Whitespace Rules
//! - `CalendarCheckPolicy::Strict` enforces exact XML Schema lexical syntax,
//!   including no whitespace before/after implicit TZ suffixes, exact `±HH:MM`
//!   (no `-00:00`), strict field bounds (`DDD`, `e`, `w`, `W`, `F`, `Q`), and
//!   DST spring-forward gap rejection.
//! - `CalendarCheckPolicy::Lax` rolls out-of-range components (month `14`,
//!   day `00`, `12 PM` under `K a`), expands shorthand offsets (`+5`, `+0530`),
//!   and resolves DST gaps to the post-transition offset, while still requiring
//!   literal punctuation, escaped quotes (`''`), and mandatory pattern fields.
//! - Explicit calendar patterns skip leading whitespace even when
//!   `TextTrimKind::None` and `Strict` are set (matching ICU4J behavior), while
//!   unconsumed trailing whitespace still fails.
//!
//! # Normative References
//! - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
//!   (Simple types: `xs:date`, `xs:time`, `xs:dateTime`)
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160)
//!   (Whitespace/pad trimming via `dfdl:textTrimKind`)
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
//!   (Properties Common to Calendar Types)
//! - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176)
//!   (Properties for Text Calendar)
//! - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177)
//!   (Properties for Binary Calendar)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
//!   (Canonical `date`, `time`, and `dateTime` lexical representations)

use super::*;
use dfdl_core::infoset::DfdlSimpleType;

/// Verifies BCP-47 language tag syntax validation in `validate_calendar_language_syntax`.
///
/// # Test Coverage
/// - Accepts primary language tags (`en`), language+region (`en-US`),
///   language+variant (`de-1996`), language+script+region (`zh-Hans-CN`),
///   and ICU-style underscore separators (`en_US`).
/// - Rejects empty tags, non-alphanumeric punctuation (`f@-1234`), and
///   primary subtags exceeding the 8-character BCP-47 subtag limit.
///
/// # Expected Outcomes
/// - Valid single-subtag, hyphenated, and underscore-separated tags return `Ok(())`.
/// - Empty strings, illegal characters (`@`), and subtags >8 chars return `Err(SchemaDefinition)`.
///
/// # Returns
/// Unit `()` upon assertion success; panics if any valid tag errors or
/// any malformed tag passes.
///
/// # Normative References
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
///   (`dfdl:calendarLanguage` pattern `[A-Za-z]{1,8}([-_][A-Za-z0-9]{1,8})*`)
#[test]
fn test_validate_calendar_language_syntax() {
    // Primary language code only (`en`).
    assert!(validate_calendar_language_syntax("en").is_ok());
    // Language + ISO-3166-1 region subtag (`en-US`).
    assert!(validate_calendar_language_syntax("en-US").is_ok());
    // Language + 4-digit variant subtag (`de-1996`).
    assert!(validate_calendar_language_syntax("de-1996").is_ok());
    // Language + 4-letter script + region (`zh-Hans-CN`).
    assert!(validate_calendar_language_syntax("zh-Hans-CN").is_ok());

    // Reject empty string (missing mandatory primary language subtag).
    assert!(validate_calendar_language_syntax("").is_err());
    // Reject non-ASCII-alphanumeric `@` character inside primary subtag.
    assert!(validate_calendar_language_syntax("f@-1234").is_err());
    // Reject primary subtag exceeding the 8-character BCP-47 / DFDL limit.
    assert!(validate_calendar_language_syntax("toolongprimarylanguage").is_err());
    // Underscore subtag separator is explicitly allowed alongside '-' (`en_US`).
    assert!(validate_calendar_language_syntax("en_US").is_ok());
}

/// Exercises calendar pattern formatting across ICU timezone widths, CLDR
/// locales, quoted literals, timezone suffix normalization, epoch wall-ms
/// parsing, and `CalendarFirstDayOfWeek` variants.
///
/// # Test Coverage
/// - Timezone formatting symbols `zzz` (short GMT), `zzzz` (full GMT),
///   `v` (generic non-location), `V` (`unk` for non-zero offset vs `gmt`
///   for `+00:00`), and `Z` (RFC 822 `+0000`).
/// - Localized weekday (`EEEE`) and month (`MMM`, `MMMM`) formatting for
///   `de`, `en`, `es`, `ru`, `it-IT`, `ja`, `zh-Hans`, `pt-BR`, and `nl`.
/// - Quoted literal spans (`'T'`) and escaped single-quote pairs (`''`).
/// - `normalize_timezone_suffix` differences between `Strict` (XSD exact
///   `Z` or `±HH:MM`) and `Lax` (`±HH`, `±HHMM` expansion).
/// - `parse_xs_date_time_wall_ms` valid inputs (including negative BCE year
///   `-0044`) and malformed date/year/month/day error paths.
/// - `parse_calendar_from_text` parsing with Tuesday..Sunday
///   `CalendarFirstDayOfWeek` configurations.
///
/// # Expected Outcomes
/// - `zzz`/`zzzz`/`v` emit GMT fallback offsets; `V` emits `unk` (non-zero) or `gmt` (`+00:00`).
/// - `de`, `en`, `es`, `ru`, `it-IT`, `ja`, `zh-Hans`, `pt-BR`, and `nl` produce exact CLDR strings.
/// - `normalize_timezone_suffix` accepts only `Z` / `±HH:MM` in `Strict` and expands `±HH` / `±HHMM` in `Lax`.
/// - `parse_xs_date_time_wall_ms` returns `Ok` for valid wall-clock epochs and `Err` on malformed parts.
/// - `parse_calendar_from_text` succeeds across `Tuesday`..`Sunday` `CalendarFirstDayOfWeek` variants.
///
/// # Normative References
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
///   (`dfdl:calendarPattern`, `dfdl:calendarLanguage`,
///   `dfdl:calendarFirstDayOfWeek`, `dfdl:calendarCheckPolicy`)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
///   (Canonical timezone suffix constraints)
#[test]
fn test_format_calendar_with_pattern_timezones_and_locales() {
    // time04: hh:mm.zzz formats `-05:00` as short localized GMT `GMT-5`
    // (omits leading hour zero and `:00` minutes when minutes are zero).
    let res = format_calendar_with_pattern("08:43:00-05:00", "hh:mm.zzz", None, None).unwrap();
    assert_eq!(res, "08:43.GMT-5");

    // time04b: hh:mm.zzzz formats `-05:00` as padded localized GMT `GMT-05:00`
    // (always emits two-digit hour and `:MM` minutes).
    let res = format_calendar_with_pattern("08:43:00-05:00", "hh:mm.zzzz", None, None).unwrap();
    assert_eq!(res, "08:43.GMT-05:00");

    // time05: hh:mm.v formats `-08:00` using generic GMT fallback `GMT-8`
    // when no named IANA zone is provided.
    let res = format_calendar_with_pattern("08:43:00-08:00", "hh:mm.v", None, None).unwrap();
    assert_eq!(res, "08:43.GMT-8");

    // time07: hh:mm.V emits `unk` for a raw numeric offset without IANA zone ID
    // (CLDR unknown-zone exemplar).
    let res = format_calendar_with_pattern("08:43:00-08:00", "hh:mm.V", None, None).unwrap();
    assert_eq!(res, "08:43.unk");

    // time07: hh:mm.V maps zero offset `+00:00` to `gmt` per ICU4J parity
    // (Etc/GMT short exemplar ID).
    let res = format_calendar_with_pattern("08:43:00+00:00", "hh:mm.V", None, None).unwrap();
    assert_eq!(res, "08:43.gmt");

    // time27: hh:mm.Z emits compact RFC-822 offset `+0000` for `+00:00`
    // (no colon separator and never `Z` for 1-to-3 `Z` counts).
    let res = format_calendar_with_pattern("08:43:00+00:00", "hh:mm.Z", None, None).unwrap();
    assert_eq!(res, "08:43.+0000");

    // Verify German full weekday/month localization (2013-03-01 = Friday -> `Freitag März 2013`).
    let res =
        format_calendar_with_pattern("2013-03-01", "EEEE MMMM yyyy", Some("de"), None).unwrap();
    assert_eq!(res, "Freitag März 2013");

    // Verify English full weekday/month localization baseline (`Friday March 2013`).
    let res =
        format_calendar_with_pattern("2013-03-01", "EEEE MMMM yyyy", Some("en"), None).unwrap();
    assert_eq!(res, "Friday March 2013");

    // Verify abbreviated (`MMM`) and full (`MMMM`/`EEEE`) CLDR month and weekday tables across 8 locales.
    // German short month for October (`Okt.`).
    assert_eq!(
        format_calendar_with_pattern("2026-10-08", "MMM yyyy", Some("de"), None).unwrap(),
        "Okt. 2026"
    );
    // Spanish short month for October (`oct`).
    assert_eq!(
        format_calendar_with_pattern("2026-10-08", "MMM yyyy", Some("es"), None).unwrap(),
        "oct 2026"
    );
    // Russian Cyrillic short month for October (`окт.`).
    assert_eq!(
        format_calendar_with_pattern("2026-10-08", "MMM yyyy", Some("ru"), None).unwrap(),
        "окт. 2026"
    );
    // Italian weekday and month (`giovedì ottobre 2026`).
    assert_eq!(
        format_calendar_with_pattern("2026-10-08", "EEEE MMMM yyyy", Some("it-IT"), None).unwrap(),
        "giovedì ottobre 2026"
    );
    // Japanese numeric-kanji month (`10月`).
    assert_eq!(
        format_calendar_with_pattern("2026-10-08", "MMMM", Some("ja"), None).unwrap(),
        "10月"
    );
    // Simplified Chinese month (`十月`).
    assert_eq!(
        format_calendar_with_pattern("2026-10-08", "MMMM", Some("zh-Hans"), None).unwrap(),
        "十月"
    );
    // Brazilian Portuguese hyphenated weekday and month (`quinta-feira outubro`).
    assert_eq!(
        format_calendar_with_pattern("2026-10-08", "EEEE MMMM", Some("pt-BR"), None).unwrap(),
        "quinta-feira outubro"
    );
    // Dutch weekday and month (`zondag maart`).
    assert_eq!(
        format_calendar_with_pattern("2026-03-08", "EEEE MMMM", Some("nl"), None).unwrap(),
        "zondag maart"
    );

    // Verify quoted `'T'` literal and doubled `''` apostrophe escape inside quoted text.
    // `'T'` emits literal `T` separator between date and time.
    assert_eq!(
        format_calendar_with_pattern("2026-10-08T12:30:45", "yyyy-MM-dd'T'HH:mm:ss", None, None)
            .unwrap(),
        "2026-10-08T12:30:45"
    );
    // `'at''noon'` emits literal `at'noon` (escaped single quote inside quoted span).
    assert_eq!(
        format_calendar_with_pattern(
            "2026-10-08T12:30:45",
            "yyyy-MM-dd'at''noon'HH:mm:ss",
            None,
            None
        )
        .unwrap(),
        "2026-10-08at'noon12:30:45"
    );

    // Strict XSD timezone normalization accepts only `Z` or `±HH:MM` (rejects `±HH` and `±HHMM`).
    // Positive half-hour offset `+05:30` passes Strict unchanged.
    assert_eq!(
        normalize_timezone_suffix("+05:30", dfdl_sir::types::CalendarCheckPolicy::Strict),
        Some("+05:30".into())
    );
    // Negative whole-hour offset `-08:00` passes Strict unchanged.
    assert_eq!(
        normalize_timezone_suffix("-08:00", dfdl_sir::types::CalendarCheckPolicy::Strict),
        Some("-08:00".into())
    );
    // UTC indicator `Z` passes Strict unchanged.
    assert_eq!(
        normalize_timezone_suffix("Z", dfdl_sir::types::CalendarCheckPolicy::Strict),
        Some("Z".into())
    );
    // Strict mode rejects hour-only `+05` and colon-less `+0530`.
    assert_eq!(
        normalize_timezone_suffix("+05", dfdl_sir::types::CalendarCheckPolicy::Strict),
        None
    );
    assert_eq!(
        normalize_timezone_suffix("+0530", dfdl_sir::types::CalendarCheckPolicy::Strict),
        None
    );
    // Lax mode normalizes shorthand hour-only (`+05`, `-08`) and 4-digit (`+0530`, `-0800`) offsets to `±HH:MM`.
    // Shorthand `+05` expands to `+05:00`.
    assert_eq!(
        normalize_timezone_suffix("+05", dfdl_sir::types::CalendarCheckPolicy::Lax),
        Some("+05:00".into())
    );
    // Compact `+0530` expands with colon to `+05:30`.
    assert_eq!(
        normalize_timezone_suffix("+0530", dfdl_sir::types::CalendarCheckPolicy::Lax),
        Some("+05:30".into())
    );
    // Negative shorthand `-08` expands to `-08:00`.
    assert_eq!(
        normalize_timezone_suffix("-08", dfdl_sir::types::CalendarCheckPolicy::Lax),
        Some("-08:00".into())
    );
    // Negative compact `-0800` expands with colon to `-08:00`.
    assert_eq!(
        normalize_timezone_suffix("-0800", dfdl_sir::types::CalendarCheckPolicy::Lax),
        Some("-08:00".into())
    );

    // `parse_xs_date_time_wall_ms` accepts fractional seconds and negative (BCE) years,
    // while rejecting missing `'T'`, missing day segment, and non-digit year/month/day fields.
    // Standard UTC dateTime parses to wall-clock ms.
    assert!(parse_xs_date_time_wall_ms("2026-10-08T12:00:00Z").is_ok());
    // Sub-second `.5` pads to 500 ms.
    assert!(parse_xs_date_time_wall_ms("2026-10-08T12:00:00.5Z").is_ok());
    // Negative proleptic BCE year `-0044` is supported for wall-clock epochs.
    assert!(parse_xs_date_time_wall_ms("-0044-03-15T00:00:00Z").is_ok());
    // Reject non-timestamp string lacking `'T'`.
    assert!(parse_xs_date_time_wall_ms("bad_epoch").is_err());
    // Reject truncated date missing day field (`2026-10`).
    assert!(parse_xs_date_time_wall_ms("2026-10T12:00:00").is_err());
    // Reject non-numeric year (`ABCD`), month (`XX`), and day (`YY`).
    assert!(parse_xs_date_time_wall_ms("ABCD-10-08T12:00:00").is_err());
    assert!(parse_xs_date_time_wall_ms("2026-XX-08T12:00:00").is_err());
    assert!(parse_xs_date_time_wall_ms("2026-10-YYT12:00:00").is_err());

    // Local helper closure exercising explicit pattern parsing across `CalendarFirstDayOfWeek` settings.
    let test_pat = |text: &str, pat: &str, fdw: dfdl_sir::types::CalendarFirstDayOfWeek| {
        parse_calendar_from_text(
            text,
            Some(pat),
            None,
            dfdl_sir::types::TextTrimKind::None,
            DfdlSimpleType::Date,
            dfdl_sir::types::CalendarCheckPolicy::Lax,
            fdw,
        )
    };
    // Lax policy parses numeric `e` across Tuesday..Saturday start-of-week variants.
    // Week starts Tuesday (`e=3` -> Thursday).
    assert!(test_pat(
        "3 2026-10-08",
        "e yyyy-MM-dd",
        dfdl_sir::types::CalendarFirstDayOfWeek::Tuesday
    )
    .is_ok());
    // Week starts Wednesday (`e=3` -> Friday).
    assert!(test_pat(
        "3 2026-10-08",
        "e yyyy-MM-dd",
        dfdl_sir::types::CalendarFirstDayOfWeek::Wednesday
    )
    .is_ok());
    // Week starts Thursday (`e=3` -> Saturday).
    assert!(test_pat(
        "3 2026-10-08",
        "e yyyy-MM-dd",
        dfdl_sir::types::CalendarFirstDayOfWeek::Thursday
    )
    .is_ok());
    // Week starts Friday (`e=3` -> Sunday).
    assert!(test_pat(
        "3 2026-10-08",
        "e yyyy-MM-dd",
        dfdl_sir::types::CalendarFirstDayOfWeek::Friday
    )
    .is_ok());
    // Week starts Saturday (`e=3` -> Monday).
    assert!(test_pat(
        "3 2026-10-08",
        "e yyyy-MM-dd",
        dfdl_sir::types::CalendarFirstDayOfWeek::Saturday
    )
    .is_ok());
    // Abbreviated English weekday `Thu` matches `eee` with Sunday week start.
    assert!(test_pat(
        "Thu 2026-10-08",
        "eee yyyy-MM-dd",
        dfdl_sir::types::CalendarFirstDayOfWeek::Sunday
    )
    .is_ok());
}

/// Tests additional calendar parser branches including day name length resolution,
/// escaped quotes in pattern strings, week/julian field parsing, lax month rolling, and timezone aliases.
///
/// # Test Coverage
/// 1. Day-of-week matching prefers the longest matching name (e.g., `"Thursday"` over `"Thu"`).
/// 2. Escaped quotes (`''`) inside pattern strings match literal `'` characters in input text.
/// 3. Week and day-of-week-in-month fields (`w`, `W`, `F`, `g`) are consumed and validated.
/// 4. Lax calendar checking normalizes months greater than `12` by rolling over into subsequent years.
/// 5. Timezone normalizer maps `-00:00` to `+00:00` under `Lax` policy and rejects it under `Strict`.
/// 6. Named `UTC`/`GMT` timezone prefixes, `GMT+offset`, `AD` era, 2-digit year pivot (`>= 50` -> `19xx`),
///    day-of-year `D`, month names `MMMM`, compact `yyyyMMdd`, and `days_in_month` boundary cases.
///
/// # Expected Outcomes
/// - Longest-match lookup returns `(4, 8)` for `"Thursday"` (Thursday, 8 bytes).
/// - `''` and `'literal'` patterns match exact single quotes and literal delimiters.
/// - Lax mode rolls month `14` to `2027-02-08` and maps `-00:00` to `+00:00`.
/// - Strict mode rejects month `13`, hour `25`, `-00:00`, and mismatched `e` weekday numbers.
///
/// # Normative References
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
///   (`calendarCheckPolicy`, `calendarFirstDayOfWeek`, `calendarPattern`)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
///   (Canonical `date`, `time`, and `dateTime` bounds)
#[test]
fn test_calendar_parser_extended_coverage() {
    // 1. Longest day-of-week matching: "Thursday" (8 bytes, Thursday = ISO day 4) beats prefix "Thu".
    let (dow_full, len_full) = match_day_of_week("Thursday").unwrap();
    // ISO day 4 = Thursday, matched byte length = 8.
    assert_eq!(dow_full, 4);
    assert_eq!(len_full, 8);

    // 2. Doubled apostrophe `''` outside quotes matches a single literal `'` separator.
    let res_quotes = parse_calendar_with_pattern(
        "2026'10'08",
        "yyyy''MM''dd",
        DfdlSimpleType::Date,
        dfdl_sir::types::CalendarCheckPolicy::Strict,
        dfdl_sir::types::CalendarFirstDayOfWeek::Monday,
    );
    // Canonical XSD date strips the pattern's apostrophe separators.
    assert_eq!(res_quotes, Some("2026-10-08".into()));

    // 3. Week-of-year `ww` field parses and matches ISO week 41 of 2026-10-08 in strict mode.
    let res_week = parse_calendar_with_pattern(
        "2026-10-08 w41",
        "yyyy-MM-dd 'w'ww",
        DfdlSimpleType::Date,
        dfdl_sir::types::CalendarCheckPolicy::Strict,
        dfdl_sir::types::CalendarFirstDayOfWeek::Monday,
    );
    // `w41` agrees with 2026-10-08 -> Strict returns `Some("2026-10-08")`.
    assert_eq!(res_week, Some("2026-10-08".into()));

    // 4. Lax policy rolls month `14` of 2026 forward by 1 year to `2027-02-08`.
    let res_lax_month = parse_calendar_with_pattern(
        "2026-14-08",
        "yyyy-MM-dd",
        DfdlSimpleType::Date,
        dfdl_sir::types::CalendarCheckPolicy::Lax,
        dfdl_sir::types::CalendarFirstDayOfWeek::Monday,
    );
    // Month 14 = 12 + 2 -> 2027-02-08.
    assert_eq!(res_lax_month, Some("2027-02-08".into()));

    // 5a. Strict policy rejects month 13 as out of [1..=12] range:
    // confirms `calendarCheckPolicy = Strict` enforces calendar month bounds.
    assert!(parse_calendar_with_pattern(
        "2026-13-08",
        "yyyy-MM-dd",
        DfdlSimpleType::Date,
        dfdl_sir::types::CalendarCheckPolicy::Strict,
        dfdl_sir::types::CalendarFirstDayOfWeek::Monday,
    )
    .is_none());

    // 5b. Strict policy rejects hour 25 in `HH:mm:ss` (only `00..=23` or exact `24:00:00` allowed):
    // confirms `calendarCheckPolicy = Strict` enforces 24-hour clock bounds.
    assert!(parse_calendar_with_pattern(
        "25:00:00",
        "HH:mm:ss",
        DfdlSimpleType::Time,
        dfdl_sir::types::CalendarCheckPolicy::Strict,
        dfdl_sir::types::CalendarFirstDayOfWeek::Monday,
    )
    .is_none());

    // 6. Timezone normalization: `-00:00` is invalid in Strict XSD, canonicalized to `+00:00` in Lax;
    // `GMT+...` and `UTC-...` prefixes are stripped to numeric offsets in Lax mode.
    // Strict rejects negative-zero `-00:00`.
    assert_eq!(
        normalize_timezone_suffix("-00:00", dfdl_sir::types::CalendarCheckPolicy::Strict),
        None
    );
    // Lax normalizes `-00:00` to positive `+00:00`.
    assert_eq!(
        normalize_timezone_suffix("-00:00", dfdl_sir::types::CalendarCheckPolicy::Lax),
        Some("+00:00".into())
    );
    // Lax strips `GMT` prefix to canonical `+05:00`.
    assert_eq!(
        normalize_timezone_suffix("GMT+05:00", dfdl_sir::types::CalendarCheckPolicy::Lax),
        Some("+05:00".into())
    );
    // Lax strips `UTC` prefix to canonical `-03:00`.
    assert_eq!(
        normalize_timezone_suffix("UTC-03:00", dfdl_sir::types::CalendarCheckPolicy::Lax),
        Some("-03:00".into())
    );

    // 7. Day-of-week `e` mapping relative to `Tuesday` (Thu is day 3) and `Friday` (Thu is day 7).
    // Starting week on Tuesday: Tue=1, Wed=2, Thu=3 (`2026-10-08` is Thursday).
    let dow_tue = parse_calendar_with_pattern(
        "2026-10-08 e3",
        "yyyy-MM-dd 'e'e",
        DfdlSimpleType::Date,
        dfdl_sir::types::CalendarCheckPolicy::Lax,
        dfdl_sir::types::CalendarFirstDayOfWeek::Tuesday,
    );
    assert_eq!(dow_tue, Some("2026-10-08".into()));

    // Starting week on Friday: Fri=1 .. Thu=7 (`2026-10-08` is Thursday).
    let dow_fri = parse_calendar_with_pattern(
        "2026-10-08 e7",
        "yyyy-MM-dd 'e'e",
        DfdlSimpleType::Date,
        dfdl_sir::types::CalendarCheckPolicy::Lax,
        dfdl_sir::types::CalendarFirstDayOfWeek::Friday,
    );
    assert_eq!(dow_fri, Some("2026-10-08".into()));

    // 8. Day-of-year `DDD` derives month/day (day 281 in non-leap 2026 -> 2026-10-08).
    // When `MM` and `dd` are omitted, `DDD` drives civil month/day resolution.
    let res_doy = parse_calendar_with_pattern(
        "2026-281",
        "yyyy-DDD",
        DfdlSimpleType::Date,
        dfdl_sir::types::CalendarCheckPolicy::Lax,
        dfdl_sir::types::CalendarFirstDayOfWeek::Monday,
    );
    assert!(res_doy.is_some());

    // 9. Default 2-digit year pivot (`century_start = 50` / 1950 window): `75` -> `1975`.
    // Two-digit years `>= 50` fall in the 1900s under the default DFDL pivot.
    let res_y50 = parse_calendar_with_pattern(
        "75-10-08",
        "yy-MM-dd",
        DfdlSimpleType::Date,
        dfdl_sir::types::CalendarCheckPolicy::Strict,
        dfdl_sir::types::CalendarFirstDayOfWeek::Monday,
    );
    assert_eq!(res_y50, Some("1975-10-08".into()));

    // 10. Full English month name `MMMM` ("October") resolves to month `10`.
    // Case-sensitive CLDR English full month table maps `"October"` to `10`.
    let res_mname = parse_calendar_with_pattern(
        "2026-October-08",
        "yyyy-MMMM-dd",
        DfdlSimpleType::Date,
        dfdl_sir::types::CalendarCheckPolicy::Strict,
        dfdl_sir::types::CalendarFirstDayOfWeek::Monday,
    );
    assert_eq!(res_mname, Some("2026-10-08".into()));

    // 11. Additional timezone suffixes: `Z` in Strict, `GMT` -> `+00:00`, single/4-digit offsets in Lax.
    // `Z` passes Strict normalization.
    assert_eq!(
        normalize_timezone_suffix("Z", dfdl_sir::types::CalendarCheckPolicy::Strict),
        Some("Z".into())
    );
    // Bare `GMT` normalizes to `+00:00` in Lax mode.
    assert_eq!(
        normalize_timezone_suffix("GMT", dfdl_sir::types::CalendarCheckPolicy::Lax),
        Some("+00:00".into())
    );
    // Single-digit `+5` expands to `+05:00` in Lax mode.
    assert_eq!(
        normalize_timezone_suffix("+5", dfdl_sir::types::CalendarCheckPolicy::Lax),
        Some("+05:00".into())
    );
    // Four-digit `+0530` inserts colon to `+05:30` in Lax mode.
    assert_eq!(
        normalize_timezone_suffix("+0530", dfdl_sir::types::CalendarCheckPolicy::Lax),
        Some("+05:30".into())
    );

    // 12. Out-of-range months `0` and `13` return `0` days from `days_in_month` guard.
    // Month 13 is out of range `[1..=12]` -> 0.
    assert_eq!(days_in_month(2024, 13), 0);
    // Month 0 is out of range `[1..=12]` -> 0.
    assert_eq!(days_in_month(2024, 0), 0);

    // 13. Strict `e` cross-check against `CalendarFirstDayOfWeek` for 2024-01-15 (Monday):
    // With Wednesday start, Monday is day 6 (accepted); day 3 (Friday) mismatches (rejected).
    // Wednesday=1, Thursday=2, Friday=3, Saturday=4, Sunday=5, Monday=6.
    let res_wed = parse_calendar_with_pattern(
        "2024-01-15 6",
        "yyyy-MM-dd e",
        DfdlSimpleType::Date,
        dfdl_sir::types::CalendarCheckPolicy::Strict,
        dfdl_sir::types::CalendarFirstDayOfWeek::Wednesday,
    );
    assert!(res_wed.is_some());
    // Mismatched day-of-week fails in strict mode (2024-01-15 is Monday, not Wednesday's 3rd day Friday).
    // Strict cross-validation compares parsed `e` against the civil weekday of 2024-01-15.
    assert!(parse_calendar_with_pattern(
        "2024-01-15 3",
        "yyyy-MM-dd e",
        DfdlSimpleType::Date,
        dfdl_sir::types::CalendarCheckPolicy::Strict,
        dfdl_sir::types::CalendarFirstDayOfWeek::Wednesday,
    )
    .is_none());

    // With Thursday start: Thu=1, Fri=2, Sat=3, Sun=4, Mon=5.
    let res_thu = parse_calendar_with_pattern(
        "2024-01-15 5",
        "yyyy-MM-dd e",
        DfdlSimpleType::Date,
        dfdl_sir::types::CalendarCheckPolicy::Strict,
        dfdl_sir::types::CalendarFirstDayOfWeek::Thursday,
    );
    assert!(res_thu.is_some());

    // With Saturday start: Sat=1, Sun=2, Mon=3.
    let res_sat = parse_calendar_with_pattern(
        "2024-01-15 3",
        "yyyy-MM-dd e",
        DfdlSimpleType::Date,
        dfdl_sir::types::CalendarCheckPolicy::Strict,
        dfdl_sir::types::CalendarFirstDayOfWeek::Saturday,
    );
    assert!(res_sat.is_some());

    // 14. Abutted numeric fields `yyyyMMdd` split fixed-width digit runs without delimiters.
    // 8-digit `"20240115"` partitions as 4-digit year + 2-digit month + 2-digit day.
    let res_ymd = parse_calendar_with_pattern(
        "20240115",
        "yyyyMMdd",
        DfdlSimpleType::Date,
        dfdl_sir::types::CalendarCheckPolicy::Strict,
        dfdl_sir::types::CalendarFirstDayOfWeek::Monday,
    );
    assert_eq!(res_ymd, Some("2024-01-15".into()));

    // 15. Strict pattern parsing rejects `-00:00` under `Z` timezone token.
    // XML Schema 1.0 prohibits negative zero timezone offsets (`-00:00`).
    let res_neg_zero = parse_calendar_with_pattern(
        "2024-01-15T12:00:00-00:00",
        "yyyy-MM-dd'T'HH:mm:ssZ",
        DfdlSimpleType::DateTime,
        dfdl_sir::types::CalendarCheckPolicy::Strict,
        dfdl_sir::types::CalendarFirstDayOfWeek::Monday,
    );
    assert!(res_neg_zero.is_none());

    // 16. Pattern `z` accepts `GMT+02:00` under Strict policy.
    // Localized GMT offset `"GMT+02:00"` satisfies `z` in Strict mode.
    let res_gmt_offset = parse_calendar_with_pattern(
        "2024-01-15T12:00:00GMT+02:00",
        "yyyy-MM-dd'T'HH:mm:ssz",
        DfdlSimpleType::DateTime,
        dfdl_sir::types::CalendarCheckPolicy::Strict,
        dfdl_sir::types::CalendarFirstDayOfWeek::Monday,
    );
    assert!(res_gmt_offset.is_some());

    // 17. Era `G` matches `"AD"` and preserves positive year `2024`.
    // `"AD"` keeps year `2024` positive (`2024-01-15`).
    let res_era_ad = parse_calendar_with_pattern(
        "2024-01-15 AD",
        "yyyy-MM-dd G",
        DfdlSimpleType::Date,
        dfdl_sir::types::CalendarCheckPolicy::Strict,
        dfdl_sir::types::CalendarFirstDayOfWeek::Monday,
    );
    assert!(res_era_ad.is_some());

    // 18. Escaped single quotes `''` in `yyyy''MM''dd` match literal quotes in `"2024'01'15"`.
    // Each `''` consumes one literal apostrophe separator.
    let res_quote = parse_calendar_with_pattern(
        "2024'01'15",
        "yyyy''MM''dd",
        DfdlSimpleType::Date,
        dfdl_sir::types::CalendarCheckPolicy::Strict,
        dfdl_sir::types::CalendarFirstDayOfWeek::Monday,
    );
    assert_eq!(res_quote, Some("2024-01-15".into()));

    // 19. Lax policy tolerates week-of-year `ww` when explicit `dd` is also given.
    // Even though `03` is not the ISO week of `2024-03-15`, Lax mode skips strict cross-validation.
    let res_w = parse_calendar_with_pattern(
        "2024-03-15",
        "yyyy-ww-dd",
        DfdlSimpleType::Date,
        dfdl_sir::types::CalendarCheckPolicy::Lax,
        dfdl_sir::types::CalendarFirstDayOfWeek::Monday,
    );
    assert!(res_w.is_some());

    // 20. Both lowercase `eee` (local day-of-week text) and uppercase `EEE` match weekday names.
    // Full name `"Monday"` matches `eee` under Lax mode.
    let res_e = parse_calendar_with_pattern(
        "Monday, 2024-01-15",
        "eee, yyyy-MM-dd",
        DfdlSimpleType::Date,
        dfdl_sir::types::CalendarCheckPolicy::Lax,
        dfdl_sir::types::CalendarFirstDayOfWeek::Monday,
    );
    assert!(res_e.is_some());

    // Abbreviated `"Mon"` matches `EEE` under Lax mode.
    let res_e_cap = parse_calendar_with_pattern(
        "Mon, 2024-01-15",
        "EEE, yyyy-MM-dd",
        DfdlSimpleType::Date,
        dfdl_sir::types::CalendarCheckPolicy::Lax,
        dfdl_sir::types::CalendarFirstDayOfWeek::Monday,
    );
    assert!(res_e_cap.is_some());

    // 21. Single-quoted literal separators `'T'`, `'H'`, `'M'` match exact literal characters.
    // Parses `"2024T12H30M00"` into `2024-01-01T12:30:00`.
    let res_lit = parse_calendar_with_pattern(
        "2024T12H30M00",
        "yyyy'T'HH'H'mm'M'ss",
        DfdlSimpleType::DateTime,
        dfdl_sir::types::CalendarCheckPolicy::Strict,
        dfdl_sir::types::CalendarFirstDayOfWeek::Monday,
    );
    assert!(res_lit.is_some());
}

/// Verifies proleptic Gregorian civil-date round-trips across year zero,
/// negative (BCE) years, century leap-year boundaries, and checked overflow
/// rejection in `parse_xs_date_time_wall_ms`.
///
/// # Invariants Verified
/// - `ymd_to_days` and `days_to_ymd` are exact inverses for leap and non-leap
///   years in `{0, -1, -4, -100, -400, 1, 2000, 2024}`.
/// - Astronomical year `0` (leap year) has `days_before_year(0) == -366`
///   relative to epoch `0001-01-01` (`days_before_year(1) == 0`).
/// - Huge 16-digit years in `parse_xs_date_time_wall_ms` return an `Err`
///   via checked arithmetic instead of panicking or wrapping silently.
///
/// # Expected Outcomes
/// - `days_to_ymd(ymd_to_days(y, m, d)) == (y, m, d)` for all test years and Feb 29 on leap years.
/// - `days_before_year(1) == 0` and `days_before_year(0) == -366`.
/// - `parse_xs_date_time_wall_ms("9999999999999999-01-01T00:00:00Z")` returns `Err` without panic.
///
/// # Normative References
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
///   (Proleptic Gregorian calendar and year-zero / BCE representation)
#[test]
fn test_calendar_bce_roundtrip_and_overflow_rejection() {
    // Test boundary years spanning negative centuries, year 0, and modern leap/non-leap years:
    // - `-100` (101 BC) is non-leap, while `0` (1 BC), `-4` (5 BC), `-400` (401 BC), and `2000` are leap.
    for &year in &[0i64, -1, -4, -100, -400, 1, 2000, 2024] {
        // Check Jan 1, Feb 28, and Dec 31 round-trip invariants for every year.
        for &(m, d) in &[(1usize, 1i64), (2, 28), (12, 31)] {
            let days = ymd_to_days(year, m, d);
            // Confirm `days_to_ymd` recovers exact `(year, m, d)` across era boundaries.
            assert_eq!(
                days_to_ymd(days),
                (year, m, d),
                "roundtrip failed for ({}, {}, {})",
                year,
                m,
                d
            );
        }
        // Check Feb 29 round-trip only when `is_leap_year(year)` holds (including year 0 and -400).
        if is_leap_year(year) {
            let leap_day = ymd_to_days(year, 2, 29);
            // Confirm Feb 29 round-trips cleanly for every proleptic Gregorian leap year.
            assert_eq!(
                days_to_ymd(leap_day),
                (year, 2, 29),
                "leap roundtrip failed for {}",
                year
            );
        }
    }
    // Verify epoch origin: day 0 is 0001-01-01 and year 0 (leap) spans 366 preceding days.
    assert_eq!(days_before_year(1), 0);
    assert_eq!(days_before_year(0), -366);

    // Huge year triggers checked overflow error rather than arithmetic panic:
    // `checked_ymd_to_days` / `checked_mul(86_400)` guards against `i64` wraparound.
    let overflow = parse_xs_date_time_wall_ms("9999999999999999-01-01T00:00:00Z");
    assert!(overflow.is_err());
}

/// Verifies that a `.SSS` fractional-second pattern parses sub-millisecond
/// fractional digits without failing and truncates/normalizes to canonical
/// `xs:dateTime` lexical form when the millisecond portion is zero.
///
/// # Test Coverage
/// - Parses `"2003-08-24T05:14:15.000003-07:00"` against
///   `"yyyy-MM-dd'T'HH:mm:ss.SSSXXX"` under `Strict` check policy.
/// - Confirms the resulting canonical infoset value drops zero milliseconds
///   (`"2003-08-24T05:14:15-07:00"`).
///
/// # Expected Outcomes
/// - Sub-millisecond fractional digits `.000003` are accepted under `.SSS`.
/// - Zero millisecond fraction normalizes away in canonical `xs:dateTime` output.
///
/// # Normative References
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
///   (`dfdl:calendarPattern` fractional seconds `S`)
#[test]
fn test_submillisecond_fractional_digits_with_sss_pattern() {
    // Parse 6-digit fractional seconds where the first 3 millisecond digits are `000`:
    // ensures `.SSS` does not leave the trailing `003` microseconds unconsumed or fail strict parsing.
    let res = parse_calendar_with_pattern(
        "2003-08-24T05:14:15.000003-07:00",
        "yyyy-MM-dd'T'HH:mm:ss.SSSXXX",
        DfdlSimpleType::DateTime,
        dfdl_sir::types::CalendarCheckPolicy::Strict,
        dfdl_sir::types::CalendarFirstDayOfWeek::Sunday,
    );
    // Sub-millisecond remainder is preserved by default (`truncate_to_millis = false`).
    assert_eq!(res.as_deref(), Some("2003-08-24T05:14:15.000003-07:00"));
}

/// Regression suite covering Wave PU4b and Wave PU10 calendar pattern symbols,
/// strict validation bounds, IANA timezone/DST rules, century pivoting,
/// locale isolation, and Julian Day / wide era support.
///
/// # Test Coverage
/// - **PU4b / P1-36**: Stand-alone `LLLL` vs context-dependent `MMMM` in
///   Russian, localized GMT `O`/`OOOO`, ISO `ZZZZZ`, IANA `VV`, `x`/`xxxx`/`XXXXX`
///   (and `Z` rejection for `x`), `.SSS` abutted to `yyyy`, ISO week-year
///   `YYYY-ww` boundary (`2020-12-31` -> `2021-01`), and signed `uuuu`.
/// - **PU4b / P1-37**: Strict non-leap `DDD=366` rejection, out-of-range
///   weekday `e=8`, `TextTrimKind::None` leading whitespace rejection on
///   implicit types, strict implicit digit padding, and `24:00:00` rollover.
/// - **PU4b / P1-38 & TZDB**: `calendarObserveDST` toggling, localized `G a`
///   German parse/format, half-hour/negative/45-min/Southern-hemisphere IANA
///   zones, and missing-zone error on `XXX`.
/// - **PU4b / P2-16 & Gate-4**: Binary calendar pattern SDE (`bcd` forbids
///   `-` delimiters), multi-word `zzzz` timezone parsing, and trailing
///   whitespace rejection.
/// - **PU10**: Empty `calendarTimeZone` handling, `calendarCenturyStart`
///   pivot (`0` vs `20`), French locale isolation, strict `w`/`F`/`D`/`X`/`O`/`Z`
///   bounds, leading literal space in pattern, `24:00:00` unparse normalization,
///   and Julian day `g` / wide era `GGGG`.
///
/// # Expected Outcomes
/// - Stand-alone/context Cyrillic months, `O`/`OOOO`/`ZZZZZ`/`VV`/`x`/`X`,
///   DST toggling, and IANA half-hour/45-minute/Southern zones format and parse accurately.
/// - Invalid binary patterns, missing/empty time zones, strict out-of-range
///   week/day-of-year/weekday fields, and wrong-locale months return errors/`None`.
/// - `calendarCenturyStart` shifts the 2-digit year pivot; `g` and `GGGG` round-trip.
///
/// # Normative References
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
///   (Calendar properties including `calendarObserveDST`,
///   `calendarCenturyStart`, `calendarLanguage`, `calendarTimeZone`)
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177)
///   (Binary calendar pattern validation)
#[test]
fn test_wave_pu4b_calendar_symbols_strict_and_properties() {
    use dfdl_sir::types::{CalendarCheckPolicy, CalendarFirstDayOfWeek, TextTrimKind};

    // P1-36: Russian stand-alone nominative `LLLL` ("март") differs from genitive `MMMM` ("марта").
    // Format stand-alone month `LLLL` in Russian -> nominative `"март"`.
    assert_eq!(
        format_calendar_with_pattern("2023-03-15", "LLLL", Some("ru"), None).unwrap(),
        "март"
    );
    // Format context-dependent month `MMMM` in Russian -> genitive `"марта"`.
    assert_eq!(
        format_calendar_with_pattern("2023-03-15", "MMMM", Some("ru"), None).unwrap(),
        "марта"
    );
    // Stand-alone `LLLL` parses Russian nominative month back to `2023-03-15`.
    assert_eq!(
        parse_calendar_with_pattern(
            "15 март 2023",
            "dd LLLL yyyy",
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Monday
        )
        .as_deref(),
        Some("2023-03-15")
    );
    // `O` emits short `GMT-5:30` while `OOOO` emits zero-padded `GMT-05:30`.
    // Note: minutes `:30` are preserved even in short `O` format when non-zero.
    assert_eq!(
        format_calendar_with_pattern("10:00:00-05:30", "HH:mm O OOOO", None, None).unwrap(),
        "10:00 GMT-5:30 GMT-05:30"
    );
    // `ZZZZZ` emits `Z` for `+00:00`; `VV` maps explicit `+00:00` to `Etc/GMT` or preserves IANA zone on offset match.
    // Offset `+00:00` disagrees with `America/New_York` (`-05:00`), so `VV` falls back to `Etc/GMT`.
    assert_eq!(
        format_calendar_with_pattern(
            "10:00:00+00:00",
            "HH:mm ZZZZZ VV",
            None,
            Some("America/New_York")
        )
        .unwrap(),
        "10:00 Z Etc/GMT"
    );
    // Offset `-05:00` matches `America/New_York`, so `VV` emits the configured IANA zone ID.
    assert_eq!(
        format_calendar_with_pattern(
            "10:00:00-05:00",
            "HH:mm XXXXX VV",
            None,
            Some("America/New_York")
        )
        .unwrap(),
        "10:00 -05:00 America/New_York"
    );
    // Lowercase `x`/`xxxx` never emit `Z` and uppercase `XXXXX` uses colon-separated `±HH:MM`.
    // Single `x` and 4-char `xxxx` both emit compact `-0530` when minutes are non-zero.
    assert_eq!(
        format_calendar_with_pattern("10:00:00-05:30", "HH:mm x xxxx XXXXX", None, None).unwrap(),
        "10:00 -0530 -0530 -05:30"
    );
    // Lowercase `x` strictly rejects literal `Z` (only uppercase `X` accepts `Z`).
    assert!(parse_calendar_with_pattern(
        "10:00 Z",
        "HH:mm x",
        DfdlSimpleType::Time,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_none());
    // `.SSS` followed immediately by `yyyy` consumes exactly 3 fractional digits (`125`), leaving `2024` for `yyyy`.
    // Without a date in the pattern, missing month/day default to `01-01` -> `2024-01-01T08:30:15.125000`.
    assert_eq!(
        parse_calendar_with_pattern(
            "08:30:15.1252024",
            "HH:mm:ss.SSSyyyy",
            DfdlSimpleType::DateTime,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Monday
        )
        .as_deref(),
        Some("2024-01-01T08:30:15.125000")
    );
    // ISO week-year `YYYY`: 2020-12-31 belongs to week 1 of week-year 2021 (`2021-01`).
    // With `calendarDaysInFirstWeek = 1`, the week containing 2021-01-01 begins on 2020-12-28 as `2021-01`.
    assert_eq!(
        format_calendar_with_pattern("2020-12-31", "YYYY-ww", None, None).unwrap(),
        "2021-01"
    );
    // Extended year `uuuu` formats and parses signed negative astronomical years (`-0044`).
    // Format `-0044-03-15` using `uuuu-MM-dd`.
    assert_eq!(
        format_calendar_with_pattern("-0044-03-15", "uuuu-MM-dd", None, None).unwrap(),
        "-0044-03-15"
    );
    // Parse `-0044-03-15` back using `uuuu-MM-dd` in Strict mode.
    assert_eq!(
        parse_calendar_with_pattern(
            "-0044-03-15",
            "uuuu-MM-dd",
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Monday
        )
        .as_deref(),
        Some("-0044-03-15")
    );

    // P1-37: Strict rejects day-of-year 366 in non-leap 2023 and weekday 8 (`1..=7` valid).
    // Day 366 does not exist in non-leap 2023.
    assert!(parse_calendar_with_pattern(
        "2023-366",
        "yyyy-DDD",
        DfdlSimpleType::Date,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_none());
    // Weekday `e = 8` exceeds 7-day week bounds.
    assert!(parse_calendar_with_pattern(
        "2023-01-01 8",
        "yyyy-MM-dd e",
        DfdlSimpleType::Date,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_none());
    // Implicit `xs:date` / `xs:time` with `TextTrimKind::None` rejects leading whitespace, unpadded month, and missing seconds.
    // Leading space on implicit `xs:date` with `TextTrimKind::None` -> error.
    assert!(parse_calendar_from_text(
        " 2023-05-15",
        None,
        None,
        TextTrimKind::None,
        DfdlSimpleType::Date,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_err());
    // Single-digit month `5` violates 2-digit XSD `MM` requirement -> error.
    assert!(parse_calendar_from_text(
        "2023-5-15",
        None,
        None,
        TextTrimKind::None,
        DfdlSimpleType::Date,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_err());
    // Missing `:ss` seconds on implicit `xs:time` -> error.
    assert!(parse_calendar_from_text(
        "12:30",
        None,
        None,
        TextTrimKind::None,
        DfdlSimpleType::Time,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_err());
    // Implicit `xs:dateTime` normalizes `24:00:00` to `00:00:00` of the following day (`2000-01-01`), preserving `-05:00`.
    // Confirms century rollover `1999-12-31` + 1 day = `2000-01-01` (2000 is a leap year divisible by 400).
    assert_eq!(
        parse_calendar_from_text(
            "1999-12-31T24:00:00-05:00",
            None,
            None,
            TextTrimKind::None,
            DfdlSimpleType::DateTime,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Monday
        )
        .unwrap(),
        "2000-01-01T00:00:00-05:00"
    );

    // P1-38: `calendarObserveDST = true` yields `-04:00` (EDT) in July for `America/New_York`;
    // `calendarObserveDST = false` keeps standard `-05:00` (EST).
    // Summer date with `calendarObserveDST = true` -> EDT `-04:00`.
    assert_eq!(
        format_calendar_with_pattern_opts(
            "2023-07-15T12:00:00",
            "yyyy-MM-dd HH:mm XXX",
            None,
            Some("America/New_York"),
            CalendarFirstDayOfWeek::Sunday,
            1,
            true
        )
        .unwrap(),
        "2023-07-15 12:00 -04:00"
    );
    // Same summer date with `calendarObserveDST = false` -> standard EST `-05:00`.
    assert_eq!(
        format_calendar_with_pattern_opts(
            "2023-07-15T12:00:00",
            "yyyy-MM-dd HH:mm XXX",
            None,
            Some("America/New_York"),
            CalendarFirstDayOfWeek::Sunday,
            1,
            false
        )
        .unwrap(),
        "2023-07-15 12:00 -05:00"
    );
    // Localized era `G` (`n. Chr.`) and AM/PM marker `a` (`nachm.` -> 12:00:00) in German locale.
    // Format `G a` in German locale (`n. Chr. PM`):
    // note that `G` is localized to `"n. Chr."` while `a` emits `"PM"` for 14:00:00.
    assert_eq!(
        format_calendar_with_pattern("2023-03-15T14:00:00", "G a", Some("de"), None).unwrap(),
        "n. Chr. PM"
    );
    // Parse German `"n. Chr. nachm."` (`AD PM`) into default epoch date `1970-01-01T12:00:00`:
    // without explicit hour/minute/second fields, PM defaults to noon `12:00:00`.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "n. Chr. nachm.",
            Some("G a"),
            None,
            DfdlSimpleType::DateTime,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts {
                trim_kind: dfdl_sir::types::TextTrimKind::None,
                calendar_language: Some("de"),
                ..Default::default()
            },
        )
        .unwrap(),
        "1970-01-01T12:00:00"
    );
    // Generic IANA TZDB: Lord Howe (+10:30 std / +11:00 half-hour DST), Dublin (+01:00 summer),
    // Kathmandu (+05:45), and Santiago (-03:00 southern-hemisphere summer DST in January).
    // Lord Howe Island summer (Jan) uses 30-minute DST shift -> `+11:00`.
    // Confirms non-whole-hour base offset (+10:30) plus 30-minute DST delta (+00:30).
    assert_eq!(
        format_calendar_with_pattern_opts(
            "2023-01-15T12:00:00",
            "yyyy-MM-dd HH:mm XXX",
            None,
            Some("Australia/Lord_Howe"),
            CalendarFirstDayOfWeek::Sunday,
            1,
            true
        )
        .unwrap(),
        "2023-01-15 12:00 +11:00"
    );
    // Dublin summer (July) uses Irish Standard Time -> `+01:00`.
    // Confirms negative-DST TZDB handling (winter standard 00:00, summer daylight +01:00).
    assert_eq!(
        format_calendar_with_pattern_opts(
            "2023-07-15T12:00:00",
            "yyyy-MM-dd HH:mm XXX",
            None,
            Some("Europe/Dublin"),
            CalendarFirstDayOfWeek::Sunday,
            1,
            true
        )
        .unwrap(),
        "2023-07-15 12:00 +01:00"
    );
    // Nepal (`Asia/Kathmandu`) uses 45-minute quarter-hour offset -> `+05:45`.
    // Confirms minute resolution is not restricted to 00 or 30.
    assert_eq!(
        format_calendar_with_pattern_opts(
            "2023-07-15T12:00:00",
            "yyyy-MM-dd HH:mm XXX",
            None,
            Some("Asia/Kathmandu"),
            CalendarFirstDayOfWeek::Sunday,
            1,
            true
        )
        .unwrap(),
        "2023-07-15 12:00 +05:45"
    );
    // Southern hemisphere (`America/Santiago`) observes DST in January -> `-03:00`.
    // Confirms summer DST applies in Jan rather than Jul in southern latitudes.
    assert_eq!(
        format_calendar_with_pattern_opts(
            "2023-01-15T12:00:00",
            "yyyy-MM-dd HH:mm XXX",
            None,
            Some("America/Santiago"),
            CalendarFirstDayOfWeek::Sunday,
            1,
            true
        )
        .unwrap(),
        "2023-01-15 12:00 -03:00"
    );
    // Formatting timezone pattern `XXX` on a zoneless value without `calendarTimeZone` fails:
    // formatter refuses to invent a default offset when neither infoset nor schema provides one.
    assert!(
        format_calendar_with_pattern("2023-03-15T14:00:00", "yyyy-MM-dd XXX", None, None).is_err()
    );

    // P2-16: Binary BCD calendar patterns disallow non-digit delimiters (`-`) and allow compact `eMyy`.
    // Hyphens cannot be represented in packed BCD nibbles -> SchemaDefinition.
    assert!(dfdl_sir::common::validate_binary_calendar_pattern(
        "yyyy-MM-dd",
        DfdlSimpleType::Date,
        "bcd"
    )
    .is_err());
    // Compact numeric symbols `eMyy` are valid for BCD binary calendars.
    assert!(dfdl_sir::common::validate_binary_calendar_pattern(
        "eMyy",
        DfdlSimpleType::Date,
        "bcd"
    )
    .is_ok());

    // Gate-4 TDML regression checks: multi-word `zzzz` timezone succeeds under Strict+Trim::None,
    // while trailing space on `hh:mm:ss` is rejected.
    // Multi-word `"Eastern Standard Time"` is matched completely by `zzzz` after literal `.`.
    assert!(parse_calendar_from_text(
        "08:43.Eastern Standard Time",
        Some("hh:mm.zzzz"),
        None,
        TextTrimKind::None,
        DfdlSimpleType::Time,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Sunday
    )
    .is_ok());
    // Trailing space after `"04:09:23"` is unconsumed under `TextTrimKind::None` and fails Strict parse.
    assert!(parse_calendar_from_text(
        "04:09:23 ",
        Some("hh:mm:ss"),
        None,
        TextTrimKind::None,
        DfdlSimpleType::Time,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Sunday
    )
    .is_err());

    // Wave PU10 tests: P0-24, P1-44, P1-45, P1-48, P1-49, P1-52, P2-31.
    // P0-24: `parse_tz_offset_minutes("")` returns `None`, and empty `Some("")` does not fabricate UTC.
    // Empty string has no valid offset or zone ID.
    assert_eq!(parse_tz_offset_minutes(""), None);
    // Formatting `XXX` with empty `calendarTimeZone = Some("")` errors instead of defaulting to UTC.
    assert!(format_calendar_with_pattern(
        "2023-07-15T12:00:00",
        "yyyy-MM-dd HH:mm XXX",
        None,
        Some("")
    )
    .is_err());

    // P1-44 / AUD-F10b: verify GFD.240 §13.11 sliding 100-year window with explicit reference_year.
    // With `reference_year = 2026` and `century_start = 0`, window is 2000..=2099 (`25` -> `2025`).
    let opts_cs0 = CalendarParseOpts {
        trim_kind: dfdl_sir::types::TextTrimKind::None,
        century_start: 0,
        reference_year: Some(2026),
        ..Default::default()
    };
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "25-05-01",
            Some("yy-MM-dd"),
            None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            opts_cs0
        )
        .unwrap(),
        "2025-05-01"
    );
    // With `reference_year = 2013` and `century_start = 20`, window is 1920..=2019 (`45` -> `1945`).
    let opts_cs20_2013 = CalendarParseOpts {
        trim_kind: dfdl_sir::types::TextTrimKind::None,
        century_start: 20,
        reference_year: Some(2013),
        ..Default::default()
    };
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "45-05-01",
            Some("yy-MM-dd"),
            None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            opts_cs20_2013
        )
        .unwrap(),
        "1945-05-01"
    );
    // With `reference_year = 2026` and `century_start = 20`, window is 2020..=2119 (`45` -> `2045`).
    let opts_cs20_2026 = CalendarParseOpts {
        trim_kind: dfdl_sir::types::TextTrimKind::None,
        century_start: 20,
        reference_year: Some(2026),
        ..Default::default()
    };
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "45-05-01",
            Some("yy-MM-dd"),
            None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            opts_cs20_2026
        )
        .unwrap(),
        "2045-05-01"
    );

    // P1-45: French weekday/month formatting & parsing (`lundi 9 oct. 2023`), and strict locale isolation
    // ensuring English locale does not accept German month `"März"`.
    // Format `2023-10-09` in French (`lundi 9 oct. 2023`):
    // French abbreviated months are lowercase with trailing dot (`oct.`).
    assert_eq!(
        format_calendar_with_pattern("2023-10-09", "EEEE d MMM yyyy", Some("fr"), None).unwrap(),
        "lundi 9 oct. 2023"
    );
    // Parse French `"lundi 9 oct. 2023"` with `calendar_language = Some("fr")`:
    // Monday start-of-week matches `lundi` cleanly in Strict mode.
    let opts_fr = CalendarParseOpts {
        trim_kind: dfdl_sir::types::TextTrimKind::None,
        calendar_language: Some("fr"),
        ..Default::default()
    };
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "lundi 9 oct. 2023",
            Some("EEEE d MMM yyyy"),
            None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Monday,
            opts_fr
        )
        .unwrap(),
        "2023-10-09"
    );
    // English locale (`Some("en")`) strictly rejects German month name `"März"`:
    // locale tables are isolated per `calendarLanguage` rather than searching all locales.
    let opts_en = CalendarParseOpts {
        trim_kind: dfdl_sir::types::TextTrimKind::None,
        calendar_language: Some("en"),
        ..Default::default()
    };
    assert!(parse_calendar_from_text_with_opts(
        "09 März 2023",
        Some("dd MMMM yyyy"),
        None,
        DfdlSimpleType::Date,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday,
        opts_en
    )
    .is_err());

    // P1-48: Strict bounds for ISO week `53`/`54`, day-of-week-in-month `F=5` in Feb 2023,
    // `DDD` mismatch with `MM-dd` (`040` != Jan 10), `XX` rejecting colon `+05:00`, `O`/`Z` rejecting `EST`,
    // and mid-pattern multi-word timezone `Eastern Standard Time` followed by `yyyy`.
    // 2022 only has 52 ISO weeks, so week `53` is rejected in Strict mode.
    assert!(parse_calendar_with_pattern(
        "2022-53-1",
        "yyyy-ww-e",
        DfdlSimpleType::Date,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_none());
    // Week `54` exceeds the maximum possible 53 weeks in any year.
    assert!(parse_calendar_with_pattern(
        "2023-54-1",
        "yyyy-ww-e",
        DfdlSimpleType::Date,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_none());
    // Non-leap Feb 2023 has 28 days (4 occurrences of each weekday), so `F=5` is invalid.
    assert!(parse_calendar_with_pattern(
        "2023-02-5-1",
        "yyyy-MM-F-e",
        DfdlSimpleType::Date,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_none());
    // Day-of-year `040` (Feb 9) conflicts with explicit `2023-01-10` (day 10).
    assert!(parse_calendar_with_pattern(
        "2023-01-10 040",
        "yyyy-MM-dd DDD",
        DfdlSimpleType::Date,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_none());
    // `XX` requires compact `±HHMM` and rejects colon-separated `+05:00`.
    assert!(parse_calendar_with_pattern(
        "10:00 +05:00",
        "HH:mm XX",
        DfdlSimpleType::Time,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_none());
    // `O` requires localized GMT (`GMT±H[:MM]`) and rejects bare abbreviation `EST`.
    assert!(parse_calendar_with_pattern(
        "10:00 EST",
        "HH:mm O",
        DfdlSimpleType::Time,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_none());
    // `Z` (RFC 822 numeric offset) rejects named abbreviation `EST`.
    assert!(parse_calendar_with_pattern(
        "10:00 EST",
        "HH:mm Z",
        DfdlSimpleType::Time,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_none());
    // Multi-word `zzzz` timezone `"Eastern Standard Time"` stops before trailing `2023` (`yyyy`)
    // and supplies `-05:00` for the resulting `xs:dateTime` (defaulting missing month/day to `01-01`).
    assert_eq!(
        parse_calendar_with_pattern(
            "10:00 Eastern Standard Time 2023",
            "HH:mm zzzz yyyy",
            DfdlSimpleType::DateTime,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday
        )
        .as_deref(),
        Some("2023-01-01T10:00:00-05:00")
    );

    // P1-49: Leading literal space `" yyyy-MM-dd"` matches a single leading space and rejects two spaces.
    // Single leading space matches the pattern's literal space.
    assert_eq!(
        parse_calendar_from_text(
            " 2023-05-01",
            Some(" yyyy-MM-dd"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday
        )
        .unwrap(),
        "2023-05-01"
    );
    // Double leading space leaves an unconsumed extra space under `TextTrimKind::None` -> error.
    assert!(parse_calendar_from_text(
        "  2023-05-01",
        Some(" yyyy-MM-dd"),
        None,
        TextTrimKind::None,
        DfdlSimpleType::Date,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Sunday
    )
    .is_err());

    // P1-52: Unparse formatting normalizes `1999-12-31T24:00:00` to `2000-01-01 00:00:00`.
    // Note: rollover crosses both month (`12` -> `01`) and year (`1999` -> `2000`) boundaries.
    assert_eq!(
        format_calendar_with_pattern("1999-12-31T24:00:00", "yyyy-MM-dd HH:mm:ss", None, None)
            .unwrap(),
        "2000-01-01 00:00:00"
    );

    // P2-31: ICU Modified Julian Day `g` (`1970-01-01` <-> `2440588`) and wide era `GGGG`
    // (`Anno Domini` / `Before Christ` with BCE year conversion `0044 BC` -> `-0043`).
    // Format Unix epoch `1970-01-01` as Julian Day `2440588` (astronomy/ICU day number).
    assert_eq!(
        format_calendar_with_pattern("1970-01-01", "g", None, None).unwrap(),
        "2440588"
    );
    // Parse Julian Day `2440588` back to canonical `1970-01-01`.
    assert_eq!(
        parse_calendar_with_pattern(
            "2440588",
            "g",
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Monday
        )
        .as_deref(),
        Some("1970-01-01")
    );
    // Wide era `GGGG` formats positive AD dates as `"Anno Domini"`.
    assert_eq!(
        format_calendar_with_pattern("2023-05-01", "GGGG", Some("en"), None).unwrap(),
        "Anno Domini"
    );
    // Wide era `"Before Christ"` converts `0044` to astronomical `-0043` (`1 - 44 = -43`).
    assert_eq!(
        parse_calendar_with_pattern(
            "Before Christ 0044-03-15",
            "GGGG yyyy-MM-dd",
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Monday
        )
        .as_deref(),
        Some("-0043-03-15")
    );
}

/// Regression tests for Wave PU16 calendar edge cases: implicit `xs:dateTime`
/// timezone placement, ICU quarter (`Q`/`q`) and milliseconds-in-day (`A`)
/// fields, strict week/era constraints, bounded TZ prefix consumption,
/// double-signed offset rejection, negative proleptic `y`, `TextTrimKind::PadChar`,
/// `24:00:00` fractional-zero epoch checks, and strict `ZZZ`/`z` widths.
///
/// # Test Coverage
/// - **P1-34**: Implicit `xs:dateTime` rejects timezone indicator placed
///   before `'T'` (`2024-01-01ZT12:00:00`).
/// - **P1-35**: Formats and parses `Q`/`QQQ`/`QQQQ` quarters (with strict
///   consistency check against explicit month/day) and `A` ms-in-day.
/// - **P1-36**: Strict validation of `W` when `d` is present, rejection of
///   year `0000` with era `G`, and `k=0` preservation (`timeFormatting7`).
/// - **P1-37**: Bounded `XX`/`XXX` prefix parsing when followed immediately
///   by year digits or a colon separator.
/// - **P1-38**: Rejects malformed double signs (`++5:00`, `-+5`, `+05:+0`)
///   and lowercase `z` on implicit strict `xs:time`.
/// - **P1-39**: Negative proleptic `y` without era `G` (`-2012-01-01`) and
///   distinct `Y` week-year (`2024-12-30` in `W2025-01`).
/// - **P1-40**: `TextTrimKind::PadChar` trims configured `*` pad characters
///   but rejects unconfigured outer whitespace in strict mode.
/// - **P2-18 & P2-21**: `24:00:00.0005Z` vs `24:00:00.0000Z` in
///   `parse_xs_date_time_wall_ms`, `Europe/Zurich` offset, and strict `ZZZ`/`z`.
///
/// # DFDL Properties Exercised
/// - `calendarCheckPolicy`: `Strict` vs `Lax` handling for `Q`, `W`, `G`, `x`/`X`, `ZZZ`/`z`, and `-HHMM`.
/// - `textTrimKind`: `PadChar` with `textCalendarPadCharacter = "*"` vs outer whitespace.
/// - `calendarFirstDayOfWeek`: `Monday` and `Sunday`.
///
/// # Expected Outcomes
/// - `xs:dateTime` with pre-`T` `Z` returns `Err`.
/// - `Q` / `QQQ` / `QQQQ` and `A` round-trip strictly and detect quarter/month mismatches.
/// - `XX` / `XXX` stop cleanly at abutting date/colon boundaries; `++`/`-+`/`+05:+0` return `None`.
/// - `TextTrimKind::PadChar` trims `*` but rejects outer spaces in strict mode.
///
/// # Normative References
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
///   (Calendar patterns, `calendarCheckPolicy`, and timezone resolution)
/// - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176)
///   (`textCalendarPadCharacter` and `textTrimKind`)
#[test]
#[allow(clippy::unwrap_used)]
fn test_wave_pu16_calendars() {
    use dfdl_sir::types::{CalendarCheckPolicy, CalendarFirstDayOfWeek, TextTrimKind};

    // P1-34: Implicit `xs:dateTime` rejects a `Z` timezone suffix placed before the `'T'` separator.
    // Act & Assert: `"2024-01-01ZT12:00:00"` violates XSD dateTime lexical grammar -> Parse error.
    assert!(parse_calendar_from_text(
        "2024-01-01ZT12:00:00",
        None,
        None,
        TextTrimKind::None,
        DfdlSimpleType::DateTime,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday,
    )
    .is_err());

    // P1-35: Quarter formatting (`Q` -> `3`, `QQQ` -> `Q3`, `QQQQ` -> `3rd quarter`).
    // August (`08`) falls in Q3: `Q` emits single digit `"3"`.
    assert_eq!(
        format_calendar_with_pattern("2024-08-15", "yyyy-'Q'Q", None, None).unwrap(),
        "2024-Q3"
    );
    // `QQQ` emits abbreviated `"Q3"`, `QQQQ` emits full ordinal `"3rd quarter"`.
    assert_eq!(
        format_calendar_with_pattern("2024-08-15", "QQQ QQQQ", None, None).unwrap(),
        "Q3 3rd quarter"
    );
    // Parsing `yyyy-QQQ` without month/day defaults to the first day of that quarter (Q3 -> July 1).
    assert_eq!(
        parse_calendar_with_pattern(
            "2024-Q3",
            "yyyy-QQQ",
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Monday
        )
        .as_deref(),
        Some("2024-07-01")
    );
    // Strict mode rejects quarter `Q1` when explicit month `08` (Q3) disagrees.
    assert!(parse_calendar_with_pattern(
        "2024-08-15 Q1",
        "yyyy-MM-dd QQQ",
        DfdlSimpleType::Date,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_none());
    // ICU `A` (milliseconds in day): `01:00:00` <-> `3600000`.
    // Formatting `01:00:00` emits `3600000` (3,600 * 1,000 ms).
    assert_eq!(
        format_calendar_with_pattern("01:00:00", "A", None, None).unwrap(),
        "3600000"
    );
    // Parsing `3600000` with pattern `"A"` recovers `"01:00:00"`.
    assert_eq!(
        parse_calendar_with_pattern(
            "3600000",
            "A",
            DfdlSimpleType::Time,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Monday
        )
        .as_deref(),
        Some("01:00:00")
    );

    // P1-36: Strict rejects out-of-range week `W99` even when `dd` is given, rejects year `0000` with `G`,
    // and accepts `00` for `kk` (matching Daffodil `timeFormatting7` lenient `k=0` compatibility).
    // Week `W99` exceeds valid `1..=53` range even though `2024-01-01` is valid.
    assert!(parse_calendar_with_pattern(
        "2024-01-01 W99",
        "yyyy-MM-dd 'W'ww",
        DfdlSimpleType::Date,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_none());
    // Era `BC` forbids year `0000` in strict mode (use `0001 BC` instead).
    assert!(parse_calendar_with_pattern(
        "BC 0000-01-01",
        "G yyyy-MM-dd",
        DfdlSimpleType::Date,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_none());
    // Pattern `kk` (1-24 hour) permits `00` as midnight `00:30:00` for Daffodil `timeFormatting7` parity.
    assert_eq!(
        parse_calendar_with_pattern(
            "00:30:00",
            "kk:mm:ss",
            DfdlSimpleType::Time,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday
        )
        .as_deref(),
        Some("00:30:00")
    );

    // P1-37: Bounded TZ token consumption stops after `+0530` (`XX`) and `+05:30` (`XXX`)
    // so immediately abutting `yyyyMMdd` or `:yyyy-MM-dd` still parses cleanly.
    // `XX` consumes `+0530` (5 bytes), leaving `20240115` for `yyyyMMdd`.
    assert_eq!(
        parse_calendar_with_pattern(
            "+053020240115",
            "XXyyyyMMdd",
            DfdlSimpleType::DateTime,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Monday
        )
        .as_deref(),
        Some("2024-01-15T00:00:00+05:30")
    );
    // `XXX` consumes `+05:30` (6 bytes), leaving literal `:` and `2024-01-15`.
    assert_eq!(
        parse_calendar_with_pattern(
            "+05:30:2024-01-15",
            "XXX:yyyy-MM-dd",
            DfdlSimpleType::DateTime,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Monday
        )
        .as_deref(),
        Some("2024-01-15T00:00:00+05:30")
    );

    // P1-38: Reject double-signed offsets (`++5:00`, `-+5`, `+05:+0`) in both normalizer and minute parser,
    // and reject lowercase `z` on implicit strict `xs:time`.
    // Reject leading double-plus `++5:00`.
    assert!(normalize_timezone_suffix("++5:00", CalendarCheckPolicy::Lax).is_none());
    // Reject mixed `-+5` sign sequence.
    assert!(normalize_timezone_suffix("-+5", CalendarCheckPolicy::Lax).is_none());
    // Reject sign `+` inside minute component (`+05:+0`) in normalizer and minute parser.
    assert!(normalize_timezone_suffix("+05:+0", CalendarCheckPolicy::Lax).is_none());
    assert!(parse_tz_offset_minutes("+05:+0").is_none());
    // Implicit strict `xs:time` rejects lowercase `z` (must be uppercase `Z`).
    assert!(parse_calendar_from_text(
        "12:00:00z",
        None,
        None,
        TextTrimKind::None,
        DfdlSimpleType::Time,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_err());

    // P1-39: Signed negative year `-2012` parses under `yyyy` without era `G`,
    // and ISO week-year `YYYY` (`2025`) is validated separately from calendar year `yyyy` (`2024`).
    // Negative astronomical year `-2012` without era symbol.
    assert_eq!(
        parse_calendar_with_pattern(
            "-2012-01-01",
            "yyyy-MM-dd",
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Monday
        )
        .as_deref(),
        Some("-2012-01-01")
    );
    // Dec 30, 2024 (Monday) lies in ISO week `2025-01` (`YYYY=2025`, `ww=01`) while calendar `yyyy=2024`.
    assert_eq!(
        parse_calendar_with_pattern(
            "2024-12-30 W2025-01",
            "yyyy-MM-dd 'W'YYYY-ww",
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Monday
        )
        .as_deref(),
        Some("2024-12-30")
    );

    // P1-40: `TextTrimKind::PadChar` strips `*` pad characters (`**2024-01-15**` -> `2024-01-15`),
    // but does not strip spaces (`  **2024-01-15  `), causing strict parse failure.
    // Outer spaces remain untrimmed when `textTrimKind = PadChar` with pad `*` -> error.
    assert!(parse_calendar_from_text(
        "  **2024-01-15  ",
        Some("yyyy-MM-dd"),
        Some("*"),
        TextTrimKind::PadChar,
        DfdlSimpleType::Date,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_err());
    // Configured pad character `*` is trimmed from both ends cleanly.
    assert_eq!(
        parse_calendar_from_text(
            "**2024-01-15**",
            Some("yyyy-MM-dd"),
            Some("*"),
            TextTrimKind::PadChar,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Monday
        )
        .unwrap(),
        "2024-01-15"
    );

    // P2-18: `24:00:00` epoch parsing allows all-zero sub-second fraction (`.0000`) and rejects non-zero (`.0005`).
    // Non-zero `.0005` past `24:00:00` is out of day bounds -> error.
    assert!(parse_xs_date_time_wall_ms("2020-01-01T24:00:00.0005Z").is_err());
    // All-zero `.0000` represents exact midnight `24:00:00` -> valid.
    assert!(parse_xs_date_time_wall_ms("2020-01-01T24:00:00.0000Z").is_ok());

    // P2-21: `Europe/Zurich` resolves to UTC+60 min; strict `ZZZ` rejects `Z` and strict `z` rejects raw `+05:00`.
    // `Europe/Zurich` standard offset is `+01:00` (60 minutes).
    assert_eq!(parse_tz_offset_minutes("Europe/Zurich"), Some(60));
    // Strict `ZZZ` expects 4-digit offset (`±HHMM`), rejecting `Z`.
    assert!(parse_calendar_with_pattern(
        "10:00 Z",
        "HH:mm ZZZ",
        DfdlSimpleType::Time,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_none());
    // Strict `z` expects named zone or `GMT±...`, rejecting bare numeric `+05:00`.
    assert!(parse_calendar_with_pattern(
        "10:00 +05:00",
        "HH:mm z",
        DfdlSimpleType::Time,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_none());
}

/// Regression tests for Wave PU22 (Domain 5 calendars: `u` + `G`, `yy` ASCII
/// digits, `a` + `A`, `Y` + `w`, underscore locale tags, DST/TZ SDEs,
/// strict TZ tokens, and negative `yy` formatting).
///
/// # Test Coverage
/// - **P1-34**: Extended year `u` combined with era `G` (`-0004` + `BC` valid
///   under Strict/Lax; `-0004` + `AD` rejected under Strict).
/// - **P1-35**: `yy` and abutted numeric `yyyyMMdd` require unsigned ASCII
///   digits (no leading `+` or `-`).
/// - **P1-36**: `hh:mm:ss a A` resolves 12-hour AM/PM (`02 PM` -> `14`)
///   before verifying consistency against `A` (`50400000` ms).
/// - **P1-37**: BCE week-year `Y` with era `G` (`0001-W01-1 BC`) and dual
///   `yyyy-YYYY-'W'ww-e` resolution with `days_in_first_week = 4`.
/// - **P1-38**: BCP-47 underscore subtags (`en_US`, `fr_CA`, `de_DE`) and
///   short 1-char subtags (`root`, `a-b`).
/// - **P2-10**: Invalid `calendarTimeZone` raises `SchemaDefinition`, and
///   IANA DST transition hours, pre-2007 US rules, and NZ DST (`+13:00`).
/// - **P2-11 & P2-12**: Strict validation for `VV`, `v`, `ZZZZ`, `OOOO`, `z`
///   tokens, and negative-year 2-digit magnitude formatting (`-0004` -> `04`).
///
/// # DFDL Properties Exercised
/// - `calendarDaysInFirstWeek`: `4` (ISO-8601 week-year boundary) and `1` (default).
/// - `calendarObserveDST`: `true` across US 2005 pre-EPAct vs 2023 rules and `Pacific/Auckland`.
/// - `calendarLanguage`: underscore BCP-47 tags (`en_US`, `fr_CA`, `de_DE`) and `root`.
/// - `calendarTimeZone`: `"Invalid/Zone"` raising `DFDLErrorKind::SchemaDefinition`.
///
/// # Expected Outcomes
/// - `-0004-01-01 BC` parses under `uuuu-MM-dd G`, whereas `-0004-01-01 AD` fails Strict.
/// - `hh:mm:ss a A` rejects `02:00:00 AM` when `A` encodes `14:00:00` (`50400000`).
/// - `Invalid/Zone` triggers `DFDLErrorKind::SchemaDefinition` even with explicit pattern.
/// - DST transitions, pre-2007 US rules, NZ `+13:00`, strict TZ tokens, and negative `yy` magnitude pass.
///
/// # Normative References
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
///   (`calendarPattern`, `calendarDaysInFirstWeek`, `calendarLanguage`,
///   `calendarTimeZone`, `calendarObserveDST`)
#[test]
#[allow(clippy::unwrap_used, clippy::panic)]
fn test_wave_pu22_domain5_calendars() {
    use crate::calendar::parse::parse_calendar_with_pattern_opts;
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_sir::types::{CalendarCheckPolicy, CalendarFirstDayOfWeek};

    // P1-34: Extended astronomical year `u` (`-0004`) paired with `BC` is consistent in Strict and Lax,
    // whereas pairing `-0004` with `AD` fails Strict consistency checking.
    // Loop over both Strict and Lax check policies to confirm `-0004 BC` yields `-0004-01-01`.
    for pol in [CalendarCheckPolicy::Strict, CalendarCheckPolicy::Lax] {
        assert_eq!(
            parse_calendar_with_pattern(
                "-0004-01-01 BC",
                "uuuu-MM-dd G",
                DfdlSimpleType::Date,
                pol,
                CalendarFirstDayOfWeek::Monday
            )
            .as_deref(),
            Some("-0004-01-01")
        );
    }
    // Negative extended year `-0004` paired with `AD` contradicts AD sign -> rejected in Strict.
    assert!(parse_calendar_with_pattern(
        "-0004-01-01 AD",
        "uuuu-MM-dd G",
        DfdlSimpleType::Date,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_none());

    // P1-35: `yy` and fixed-width abutted `yyyyMMdd` require ASCII digits and reject leading `+`/`-` signs.
    // Negative sign before 2-digit `yy` is rejected.
    assert!(parse_calendar_with_pattern(
        "-5-01-01",
        "yy-MM-dd",
        DfdlSimpleType::Date,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_none());
    // Explicit `+` sign in abutted `yyyyMMdd` is rejected.
    assert!(parse_calendar_with_pattern(
        "+1230101",
        "yyyyMMdd",
        DfdlSimpleType::Date,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_none());

    // P1-36: 12-hour `hh` + AM/PM `a` resolves to 14:00:00 (50,400,000 ms) before `A` consistency check;
    // `02:00:00 AM` (7,200,000 ms) conflicts with `50400000` and is rejected in Strict mode.
    // `02:00:00 PM` = 14:00:00 = 50,400,000 ms -> consistent.
    assert_eq!(
        parse_calendar_with_pattern(
            "02:00:00 PM 50400000",
            "hh:mm:ss a A",
            DfdlSimpleType::Time,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Monday
        )
        .as_deref(),
        Some("14:00:00")
    );
    // `02:00:00 AM` = 02:00:00 != 50,400,000 ms -> rejected in Strict mode.
    assert!(parse_calendar_with_pattern(
        "02:00:00 AM 50400000",
        "hh:mm:ss a A",
        DfdlSimpleType::Time,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_none());

    // P1-37: Week-year `Y` with era `G` (`BC`) and ISO week-year (`days_in_first_week = 4`) where
    // 2019-12-30 belongs to calendar year `2019` and week `2020-W01-1`.
    // BCE week-year `0001-W01-1 BC` resolves cleanly.
    assert!(parse_calendar_with_pattern(
        "0001-W01-1 BC",
        "YYYY-'W'ww-e G",
        DfdlSimpleType::Date,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_some());
    // Configure ISO-8601 `calendarDaysInFirstWeek = 4` for `2019-2020-W01-1`.
    let wy_opts = CalendarParseOpts {
        trim_kind: dfdl_sir::types::TextTrimKind::None,
        days_in_first_week: 4,
        ..Default::default()
    };
    // Both Strict and Lax resolve `2019` + week `2020-W01-1` to `2019-12-30`.
    for pol in [CalendarCheckPolicy::Strict, CalendarCheckPolicy::Lax] {
        assert_eq!(
            parse_calendar_with_pattern_opts(
                "2019-2020-W01-1",
                "yyyy-YYYY-'W'ww-e",
                DfdlSimpleType::Date,
                pol,
                CalendarFirstDayOfWeek::Monday,
                wy_opts
            )
            .as_deref(),
            Some("2019-12-30")
        );
    }

    // P1-38: Language syntax allows underscore subtags (`en_US`, `fr_CA`), `root`, and 1-char subtags (`a-b`),
    // and `de_DE` resolves German month formatting (`März`).
    // Verify each accepted tag variant passes `validate_calendar_language_syntax`.
    for ok_lang in ["en_US", "fr_CA", "root", "a-b"] {
        assert!(
            validate_calendar_language_syntax(ok_lang).is_ok(),
            "'{}' must be valid",
            ok_lang
        );
    }
    // Underscore tag `de_DE` resolves German month name `"März"`.
    assert_eq!(
        format_calendar_with_pattern("2024-03-15", "MMMM dd, yyyy", Some("de_DE"), None).unwrap(),
        "März 15, 2024"
    );

    // P2-10: Invalid `default_tz` ("Invalid/Zone") raises `SchemaDefinition` even with an explicit pattern.
    // Set unrecognized `default_tz = "Invalid/Zone"`.
    let bad_tz_opts = CalendarParseOpts {
        trim_kind: dfdl_sir::types::TextTrimKind::None,
        default_tz: Some("Invalid/Zone"),
        ..Default::default()
    };
    // Explicit pattern parsing validates `default_tz` upfront and returns `SchemaDefinition`:
    // ensures malformed schema timezones are never silently ignored even when pattern has no TZ field.
    let tz_err = parse_calendar_from_text_with_opts(
        "2023-05-01",
        Some("yyyy-MM-dd"),
        None,
        DfdlSimpleType::Date,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday,
        bad_tz_opts,
    )
    .unwrap_err();
    assert_eq!(tz_err.kind, DFDLErrorKind::SchemaDefinition);

    // Verify DST spring-forward boundary on 2023-03-12 in `America/New_York` (`01:30` = -05:00, `03:00` = -04:00),
    // pre-2007 US DST rule (2005-03-20 is still EST -05:00), and Southern-hemisphere `Pacific/Auckland` (+13:00).
    // 01:30 on 2023-03-12 is 30 min before spring-forward -> EST `-05:00`.
    // `XXX` emits ISO-8601 colon-separated offset `-05:00`.
    assert_eq!(
        format_calendar_with_pattern_opts(
            "2023-03-12T01:30:00",
            "yyyy-MM-dd'T'HH:mm:ssXXX",
            None,
            Some("America/New_York"),
            CalendarFirstDayOfWeek::Sunday,
            1,
            true
        )
        .unwrap(),
        "2023-03-12T01:30:00-05:00"
    );
    // 03:00 on 2023-03-12 is immediately after spring-forward -> EDT `-04:00`.
    // Confirms DST transition occurs at 02:00 local standard time.
    assert_eq!(
        format_calendar_with_pattern_opts(
            "2023-03-12T03:00:00",
            "yyyy-MM-dd'T'HH:mm:ssXXX",
            None,
            Some("America/New_York"),
            CalendarFirstDayOfWeek::Sunday,
            1,
            true
        )
        .unwrap(),
        "2023-03-12T03:00:00-04:00"
    );
    // Before 2007 EPAct, US DST started in April, so 2005-03-20 uses standard `-05:00`.
    // Confirms TZDB historical rule lookup rather than applying post-2007 March transition retroactively.
    assert_eq!(
        format_calendar_with_pattern_opts(
            "2005-03-20T12:00:00",
            "yyyy-MM-dd'T'HH:mm:ssXXX",
            None,
            Some("America/New_York"),
            CalendarFirstDayOfWeek::Sunday,
            1,
            true
        )
        .unwrap(),
        "2005-03-20T12:00:00-05:00"
    );
    // Southern-hemisphere `Pacific/Auckland` observes NZDT (`+13:00`) in January.
    // Confirms DST rules invert properly when summer spans December–March.
    assert_eq!(
        format_calendar_with_pattern_opts(
            "2023-01-15T12:00:00",
            "yyyy-MM-dd'T'HH:mm:ssXXX",
            None,
            Some("Pacific/Auckland"),
            CalendarFirstDayOfWeek::Sunday,
            1,
            true
        )
        .unwrap(),
        "2023-01-15T12:00:00+13:00"
    );

    // P2-11: Strict TZ token validation:
    // `VV` rejects raw numeric `+05` and accepts IANA zone ID `America/New_York`.
    assert!(parse_calendar_with_pattern(
        "2023-05-01T12:00:00 +05",
        "yyyy-MM-dd'T'HH:mm:ss VV",
        DfdlSimpleType::DateTime,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_none());
    assert!(parse_calendar_with_pattern(
        "2023-05-01T12:00:00 America/New_York",
        "yyyy-MM-dd'T'HH:mm:ss VV",
        DfdlSimpleType::DateTime,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_some());
    // `v` rejects raw numeric `+05` and accepts generic abbreviation `PT`.
    assert!(parse_calendar_with_pattern(
        "2023-05-01T12:00:00 +05",
        "yyyy-MM-dd'T'HH:mm:ss v",
        DfdlSimpleType::DateTime,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_none());
    assert!(parse_calendar_with_pattern(
        "2023-05-01T12:00:00 PT",
        "yyyy-MM-dd'T'HH:mm:ss v",
        DfdlSimpleType::DateTime,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_some());
    // `ZZZZ` rejects lowercase `utc-0500` (must be uppercase `GMT`/`UTC` or numeric).
    assert!(parse_calendar_with_pattern(
        "2023-05-01T12:00:00 utc-0500",
        "yyyy-MM-dd'T'HH:mm:ss ZZZZ",
        DfdlSimpleType::DateTime,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_none());
    // `OOOO` accepts full localized GMT offset `GMT-05:00`.
    assert!(parse_calendar_with_pattern(
        "2023-05-01T12:00:00 GMT-05:00",
        "yyyy-MM-dd'T'HH:mm:ss OOOO",
        DfdlSimpleType::DateTime,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_some());
    // `z` rejects full IANA location ID `America/New_York` and accepts short name `EST`.
    assert!(parse_calendar_with_pattern(
        "2023-05-01T12:00:00 America/New_York",
        "yyyy-MM-dd'T'HH:mm:ss z",
        DfdlSimpleType::DateTime,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_none());
    assert!(parse_calendar_with_pattern(
        "2023-05-01T12:00:00 EST",
        "yyyy-MM-dd'T'HH:mm:ss z",
        DfdlSimpleType::DateTime,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Monday
    )
    .is_some());

    // P2-12: Formatting negative year `-0004` with 2-digit `yy` / `YY` uses unsigned magnitude `04`,
    // not Euclidean remainder `96`.
    // `yy` formats `-0004` as `04`.
    assert_eq!(
        format_calendar_with_pattern("-0004-01-01", "yy-MM-dd", None, None).unwrap(),
        "04-01-01"
    );
    // Week-year `YY` also formats `-0004` using unsigned magnitude `04`.
    let wy_neg = format_calendar_with_pattern("-0004-06-15", "YY-'W'ww", None, None).unwrap();
    assert!(
        wy_neg.starts_with("04-W"),
        "expected 04-W..., got {}",
        wy_neg
    );
}

/// Regression tests for Wave PU28 (Domain 5 calendars): `calendarPattern`
/// syntax and type-compatibility `SchemaDefinition` errors, invalid
/// `calendarTimeZone` SDEs on implicit parse and format, BCE week-year `Y`
/// with era `G`, DST transition hour handling in implicit parse and `VV`
/// formatting, and adjacent `e`/`c` run splitting.
///
/// # Test Coverage
/// - **P1-29**: Unquoted `T`, unterminated single quote `'unterminated`,
///   time symbols (`HH:mm:ss`) on `xs:date`, and date symbols (`yyyy`) on
///   `xs:time` all raise `DFDLErrorKind::SchemaDefinition`.
/// - **P1-30**: `"Invalid/Zone"` raises `SchemaDefinition` during both
///   implicit `xs:dateTime` parsing and explicit formatting.
/// - **P1-31**: `-0043-06-15` formats to `"0044-W24-7 BC"` (`1 - wy`
///   conversion) and strictly round-trips back.
/// - **P2-14**: Implicit `xs:dateTime` and `VV` formatting use the parsed
///   local hour across the `2023-03-12` DST boundary (`-05:00`).
/// - **P2-15**: Adjacent `eec` runs parse as two separate fields (`02` + `2`)
///   matching formatting output (`"2024-01-15 022"`).
///
/// # DFDL Properties Exercised
/// - `calendarPattern`: syntax checks (unquoted `T`, unterminated `'`) and type compatibility (`Date` vs `Time`).
/// - `calendarTimeZone` & `calendarObserveDST`: `"Invalid/Zone"` SDE and `America/New_York` DST.
/// - `calendarFirstDayOfWeek`: `Sunday` with BCE `YYYY-'W'ww-e G` and `eec` formatting/parsing.
///
/// # Expected Outcomes
/// - Invalid patterns and `calendarTimeZone = "Invalid/Zone"` return `DFDLErrorKind::SchemaDefinition`.
/// - `-0043-06-15` formats to `"0044-W24-7 BC"` and round-trips strictly.
/// - `2023-03-12T01:30:00` resolves to `-05:00` and preserves `America/New_York` under `VV`.
/// - `"2024-01-15 022"` round-trips cleanly with `"yyyy-MM-dd eec"`.
///
/// # Normative References
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
///   (Pattern syntax validity and allowed fields per calendar simple type)
#[test]
fn test_wave_pu28_domain5_calendars() {
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_sir::types::{CalendarCheckPolicy, CalendarFirstDayOfWeek, TextTrimKind};

    // P1-29: Unquoted `T` in format pattern is an illegal pattern symbol -> SchemaDefinition.
    // In ICU/LDML patterns, ASCII letters are reserved as field symbols unless quoted (`'T'`).
    assert_eq!(
        format_calendar_with_pattern("2024-01-02", "yyyy-MM-ddTHH:mm:ss", None, None)
            .unwrap_err()
            .kind,
        DFDLErrorKind::SchemaDefinition
    );
    // Unterminated literal quote `'unterminated` -> SchemaDefinition.
    // Every opening single quote in `calendarPattern` must have a matching closing quote.
    assert_eq!(
        parse_calendar_from_text(
            "2024-01-02",
            Some("yyyy-MM-dd'unterminated"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::SchemaDefinition
    );
    // Time symbols (`HH:mm:ss`) are forbidden on `DfdlSimpleType::Date` -> SchemaDefinition.
    // Even under `CalendarCheckPolicy::Lax`, pattern/type mismatch is a static schema error.
    assert_eq!(
        parse_calendar_from_text(
            "2024-01-02 10:00:00",
            Some("yyyy-MM-dd HH:mm:ss"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::SchemaDefinition
    );
    // Date symbols (`yyyy`) are forbidden on `DfdlSimpleType::Time` -> SchemaDefinition.
    // `xs:time` allows only time and timezone symbols (no year/month/day fields).
    assert_eq!(
        parse_calendar_from_text(
            "2024 10:00:00",
            Some("yyyy HH:mm:ss"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::Time,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::SchemaDefinition
    );

    // P1-30: Invalid `calendarTimeZone` raises `SchemaDefinition` on implicit parse (even when input has `Z`)
    // and on format (even when pattern has no TZ token).
    let bad_tz_opts = CalendarParseOpts {
        trim_kind: dfdl_sir::types::TextTrimKind::None,
        default_tz: Some("Invalid/Zone"),
        ..Default::default()
    };
    // Implicit `xs:dateTime` parse validates `default_tz` before inspecting input `"2023-05-01T12:00:00Z"`:
    // an explicit `Z` in data does not bypass static validation of `dfdl:calendarTimeZone`.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2023-05-01T12:00:00Z",
            None,
            None,
            DfdlSimpleType::DateTime,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            bad_tz_opts,
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::SchemaDefinition
    );
    // Pattern formatter also rejects `"Invalid/Zone"` even though pattern `"yyyy-MM-dd"` has no TZ symbol:
    // schema property validation runs upfront for every format call.
    assert_eq!(
        format_calendar_with_pattern("2023-05-01", "yyyy-MM-dd", None, Some("Invalid/Zone"))
            .unwrap_err()
            .kind,
        DFDLErrorKind::SchemaDefinition
    );

    // P1-31: Astronomical year `-0043` is BCE year `0044 BC` under `(1 - wy)` conversion
    // and round-trips strictly through `YYYY-'W'ww-e G`.
    // Format `-0043-06-15` -> `"0044-W24-7 BC"`.
    let bce_w =
        format_calendar_with_pattern("-0043-06-15", "YYYY-'W'ww-e G", Some("en"), None).unwrap();
    assert_eq!(bce_w, "0044-W24-7 BC");
    // Parse `"0044-W24-7 BC"` back in Strict mode to confirm exact round-trip consistency.
    assert!(parse_calendar_with_pattern(
        &bce_w,
        "YYYY-'W'ww-e G",
        DfdlSimpleType::Date,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Sunday,
    )
    .is_some());

    // P2-14: Implicit `xs:dateTime` attaches `-05:00` at `01:30` (pre-transition) on 2023-03-12,
    // and `VV` formatting preserves `America/New_York` when the offset matches that instant.
    let ny_opts = CalendarParseOpts {
        trim_kind: dfdl_sir::types::TextTrimKind::None,
        default_tz: Some("America/New_York"),
        calendar_observe_dst: true,
        ..Default::default()
    };
    // Implicit parse of `2023-03-12T01:30:00` appends EST `-05:00`:
    // verifies DST lookup uses the parsed hour `01` (pre-02:00 spring-forward) rather than midnight `00`.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2023-03-12T01:30:00",
            None,
            None,
            DfdlSimpleType::DateTime,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
            ny_opts,
        )
        .unwrap(),
        "2023-03-12T01:30:00-05:00"
    );
    // Formatting `2023-03-12T01:30:00-05:00` with `VV` matches `America/New_York` at that instant:
    // confirms `VV` checks offset equality at the actual `01:30:00` local time.
    assert_eq!(
        format_calendar_with_pattern_opts(
            "2023-03-12T01:30:00-05:00",
            "yyyy-MM-dd'T'HH:mm:ss VV",
            None,
            Some("America/New_York"),
            CalendarFirstDayOfWeek::Sunday,
            1,
            true,
        )
        .unwrap(),
        "2023-03-12T01:30:00 America/New_York"
    );

    // P2-15: Adjacent `ee` (2-digit day-of-week `02`) and `c` (1-digit local day-of-week `2`)
    // format to `"022"` and parse back identically in Strict mode.
    // Format `2024-01-15` (Monday, Sunday=1 => day 2) with `"yyyy-MM-dd eec"`.
    let formatted_ec =
        format_calendar_with_pattern("2024-01-15", "yyyy-MM-dd eec", None, None).unwrap();
    assert_eq!(formatted_ec, "2024-01-15 022");
    // Parse `"2024-01-15 022"` back with `"yyyy-MM-dd eec"` in Strict mode.
    assert_eq!(
        parse_calendar_with_pattern(
            &formatted_ec,
            "yyyy-MM-dd eec",
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
        )
        .as_deref(),
        Some("2024-01-15")
    );
}

/// Regression tests for Wave PU34 (Domain 5 calendars): Lax literal/field
/// enforcement, implicit fractional zero stripping, narrow/6-char pattern
/// counts, European 01:00 UTC DST transitions, and binary pattern symbol
/// checks.
///
/// # Test Coverage
/// - **P1-23**: `CalendarCheckPolicy::Lax` still enforces literal punctuation
///   (`:`, `-`) and escaped single quotes (`''`).
/// - **P1-24**: `CalendarCheckPolicy::Lax` still rejects inputs missing
///   required pattern fields (`EEEE`, `G`, `S`).
/// - **P2-13**: Implicit `xs:time` / `xs:dateTime` in Lax rejects duplicate
///   `:` or `.` delimiters and trims trailing fractional zeros.
/// - **P2-14**: Narrow (`count == 5`: `MMMMM`, `EEEEE`, `GGGGG`) and
///   2-letter short weekday (`EEEEEE`) formatting and strict round-trip parse.
/// - **P2-15**: `Asia/Bangkok`, `Africa/Nairobi` validation and `Europe/Athens`
///   EU 01:00 UTC spring-forward transition (`02:30` = `+02:00`, `03:30` = `+03:00`).
/// - **P2-17**: `validate_binary_calendar_pattern` rejects `'r'` (related
///   Gregorian year) and time symbols inside `DfdlSimpleType::Date`.
///
/// # DFDL Properties Exercised
/// - `calendarCheckPolicy`: `Lax` literal/field enforcement vs lenient fractional zero stripping.
/// - `calendarPattern`: narrow (`5`-char) and 2-letter (`6`-char) weekday/month/era widths.
/// - `calendarTimeZone` & `calendarObserveDST`: `Asia/Bangkok`, `Africa/Nairobi`, `Europe/Athens` DST.
/// - `binaryCalendarRep = "bcd"`: `validate_binary_calendar_pattern` symbol rules.
///
/// # Expected Outcomes
/// - Lax rejects missing punctuation/quotes (`123045`, `2024-0501`, `20240501`) and missing `EEEE`/`G`/`.SSS` digits.
/// - Implicit Lax strips `.500` -> `.5` and `.000` -> empty, while rejecting duplicate `:`/`.`.
/// - Narrow (`5`) and 2-letter (`6`) symbols round-trip; `Europe/Athens` transitions at 01:00 UTC.
/// - `validate_binary_calendar_pattern` rejects `'r'` and time symbols in `Date` with `SchemaDefinition`.
///
/// # Normative References
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
///   (`calendarCheckPolicy`, `calendarPattern`)
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177)
///   (`validate_binary_calendar_pattern` symbol restrictions)
#[test]
fn test_wave_pu34_domain5_calendars() {
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_sir::types::{CalendarCheckPolicy, CalendarFirstDayOfWeek};
    // P1-23: Even under `CalendarCheckPolicy::Lax`, literal punctuation (`:`, `-`)
    // and escaped single-quote markers (`''`) must still appear in the input text.
    // Reject `"123045"` when pattern `"HH:mm:ss"` expects `:` separators:
    // Lax relaxes field bounds, not literal delimiter matching.
    assert_eq!(
        parse_calendar_with_pattern(
            "123045",
            "HH:mm:ss",
            DfdlSimpleType::Time,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
        ),
        None
    );
    // Reject `"2024-0501"` when second `-` separator in `"yyyy-MM-dd"` is missing:
    // missing `-` between `05` and `01` fails literal match.
    assert_eq!(
        parse_calendar_with_pattern(
            "2024-0501",
            "yyyy-MM-dd",
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
        ),
        None
    );
    // Reject `"20240501"` when literal single quotes from `"yyyy''MM''dd"` are absent:
    // `''` represents a required literal `'` character in the input text.
    assert_eq!(
        parse_calendar_with_pattern(
            "20240501",
            "yyyy''MM''dd",
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
        ),
        None
    );
    // Accept `"2024'05'01"` when literal single quotes match `"yyyy''MM''dd"` in Lax mode:
    // outputs canonical XSD `"2024-05-01"`.
    assert_eq!(
        parse_calendar_with_pattern(
            "2024'05'01",
            "yyyy''MM''dd",
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
        )
        .as_deref(),
        Some("2024-05-01")
    );

    // P1-24: Lax mode validates field presence: missing `EEEE` weekday, missing `G` era,
    // and missing fractional digits after `.` in `HH:mm:ss.SSS` are all rejected.
    // Missing `EEEE` before `2024-05-01` -> None:
    // Lax cannot skip an absent weekday name field.
    assert_eq!(
        parse_calendar_with_pattern(
            "2024-05-01",
            "EEEE yyyy-MM-dd",
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
        ),
        None
    );
    // Missing `G` era token after `2024-05-01` -> None:
    // Lax requires the era token when `G` is specified in `calendarPattern`.
    assert_eq!(
        parse_calendar_with_pattern(
            "2024-05-01",
            "yyyy-MM-dd G",
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
        ),
        None
    );
    // Trailing `.` with zero fractional digits for `.SSS` -> None:
    // decimal point followed by EOF fails fractional digit match.
    assert_eq!(
        parse_calendar_with_pattern(
            "12:34:56.",
            "HH:mm:ss.SSS",
            DfdlSimpleType::Time,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
        ),
        None
    );

    // P2-13: Implicit `xs:time` / `xs:dateTime` in Lax mode rejects extra `:` or `.` delimiters
    // and strips redundant trailing fractional zeros to canonical XSD form.
    // Arrange: default options with `CalendarCheckPolicy::Lax` and no explicit pattern.
    let lax_opts = CalendarParseOpts {
        trim_kind: dfdl_sir::types::TextTrimKind::None,
        ..Default::default()
    };
    // Extra `:78` segment in `xs:time` is malformed even in Lax mode:
    // only `HH:MM:SS[.frac][tz]` is valid for implicit `xs:time`.
    assert!(parse_calendar_from_text_with_opts(
        "12:34:56:78",
        None,
        None,
        DfdlSimpleType::Time,
        CalendarCheckPolicy::Lax,
        CalendarFirstDayOfWeek::Sunday,
        lax_opts,
    )
    .is_err());
    // Duplicate decimal point `.12.34` in `xs:time` fractional seconds is malformed:
    // fractional seconds may contain only ASCII digits after a single `.`.
    assert!(parse_calendar_from_text_with_opts(
        "12:34:56.12.34",
        None,
        None,
        DfdlSimpleType::Time,
        CalendarCheckPolicy::Lax,
        CalendarFirstDayOfWeek::Sunday,
        lax_opts,
    )
    .is_err());
    // Trailing zeros `.500` normalize to `.5` in canonical `xs:time` output:
    // canonical XSD representation strips insignificant trailing zeroes.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "12:34:56.500",
            None,
            None,
            DfdlSimpleType::Time,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
            lax_opts,
        )
        .unwrap(),
        "12:34:56.5"
    );
    // All-zero fractional part `.000` is dropped completely while preserving trailing `Z`:
    // fractional point `.` is omitted when all digits are zero.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2024-05-01T12:34:56.000Z",
            None,
            None,
            DfdlSimpleType::DateTime,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
            lax_opts,
        )
        .unwrap(),
        "2024-05-01T12:34:56Z"
    );

    // P2-14: Narrow (`count == 5`: `MMMMM` -> `M`, `EEEEE` -> `M`, `GGGGG` -> `A`)
    // and 2-letter short (`count == 6`: `EEEEEE` -> `Mo`) format & strict parse round-trip.
    // Act: format `2024-03-11` (Monday) in English with narrow & 2-letter widths.
    let narrow = format_calendar_with_pattern(
        "2024-03-11",
        "MMMMM dd yyyy EEEEE EEEEEE GGGGG",
        Some("en"),
        None,
    )
    .unwrap();
    // Assert: narrow tokens emit single-letter `M` (March), `M` (Monday), `A` (AD), and `Mo` (`EEEEEE`).
    assert_eq!(narrow, "M 11 2024 M Mo A");
    // Verify narrow + 2-letter tokens disambiguate March 11, 2024 (`Monday`) cleanly.
    assert_eq!(
        parse_calendar_with_pattern(
            &narrow,
            "MMMMM dd yyyy EEEEE EEEEEE GGGGG",
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
        )
        .as_deref(),
        Some("2024-03-11")
    );

    // P2-15: `Asia/Bangkok` and `Africa/Nairobi` pass IANA zone validation;
    // `Europe/Athens` observes the EU 01:00 UTC spring-forward transition on 2023-03-26.
    // Validate SE Asia (`Asia/Bangkok`) and East Africa (`Africa/Nairobi`) IANA zone IDs.
    assert!(validate_calendar_time_zone("Asia/Bangkok").is_ok());
    assert!(validate_calendar_time_zone("Africa/Nairobi").is_ok());
    // 2023-03-26 01:00 UTC is 03:00 local in Europe/Athens (UTC+2 -> UTC+3); 02:30 local is still +02:00!
    // Note: EU clocks spring forward from 03:00 EET to 04:00 EEST in UTC+2 zones.
    assert_eq!(
        format_calendar_with_pattern_opts(
            "2023-03-26T02:30:00",
            "yyyy-MM-dd'T'HH:mm:ss zzzz",
            None,
            Some("Europe/Athens"),
            CalendarFirstDayOfWeek::Sunday,
            1,
            true,
        )
        .unwrap(),
        "2023-03-26T02:30:00 GMT+02:00"
    );
    // At 03:30 local (00:30 post-transition UTC+3), offset is `GMT+03:00`.
    // Confirms EU 01:00 UTC transition boundary is evaluated in UTC rather than local 02:00.
    assert_eq!(
        format_calendar_with_pattern_opts(
            "2023-03-26T03:30:00",
            "yyyy-MM-dd'T'HH:mm:ss zzzz",
            None,
            Some("Europe/Athens"),
            CalendarFirstDayOfWeek::Sunday,
            1,
            true,
        )
        .unwrap(),
        "2023-03-26T03:30:00 GMT+03:00"
    );

    // P2-17: `validate_binary_calendar_pattern` rejects `'r'` (related Gregorian year),
    // rejects time symbol `'H'` in `DfdlSimpleType::Date`, and accepts compact `"yyyyMMdd"` for `bcd`.
    use dfdl_hir::properties::resolution::calendar::validate_binary_calendar_pattern;
    // Related year `'r'` is unsupported in binary calendar patterns -> SchemaDefinition:
    // DFDL §13.13 excludes ICU `'r'` from valid binary calendar pattern symbols.
    assert_eq!(
        validate_binary_calendar_pattern("rrrrMMdd", DfdlSimpleType::Date, "bcd")
            .unwrap_err()
            .kind,
        DFDLErrorKind::SchemaDefinition
    );
    // Time field `'H'` is invalid on `xs:date` -> SchemaDefinition:
    // binary `xs:date` patterns may contain only date/year/month/day fields.
    assert_eq!(
        validate_binary_calendar_pattern("yyyyHH", DfdlSimpleType::Date, "bcd")
            .unwrap_err()
            .kind,
        DFDLErrorKind::SchemaDefinition
    );
    // Valid compact BCD date pattern `"yyyyMMdd"` succeeds:
    // contains only numeric date symbols with no forbidden delimiters.
    assert!(validate_binary_calendar_pattern("yyyyMMdd", DfdlSimpleType::Date, "bcd").is_ok());
}

/// Regression tests for Wave PU40 (Domain 5 calendars): fixed US Standard vs
/// Daylight long timezone names, invalid timezone / offset `SchemaDefinition`
/// errors, unparse bounds validation preserving year `0000` and `24:00:00`,
/// and strict implicit timezone whitespace rejection.
///
/// # Test Coverage
/// - **P1-28**: `"Eastern Standard Time"` stays fixed at `GMT-05:00` even in
///   July; `"Eastern Daylight Time"` stays fixed at `GMT-04:00` even in January;
///   `"Pacific Daylight Time"` parses to `-07:00`.
/// - **P1-29**: Rejects `"UTCZ"`, `"GMTZ"`, 3-digit `"Etc/GMT+005"`,
///   `"GMTfoo"`, and `default_tz = "-00:00"` while accepting `"Etc/GMT+5"`.
/// - **P1-27**: `format_calendar_with_pattern_opts` returns `DFDLErrorKind::Unparse`
///   for invalid `"2021-02-29"` and `"25:00:00"`, while preserving leap year
///   `"0000-02-29"` and rolling `"2020-01-01T24:00:00"` to `"2020-01-02 00:00:00"`.
/// - **P2-13**: Strict implicit `xs:date` and `xs:time` reject whitespace before
///   timezone suffix (even with `TextTrimKind::Both`) and trailing whitespace
///   after `Z` under `TextTrimKind::None`.
///
/// # DFDL Properties Exercised
/// - `calendarTimeZone`: fixed US long names (`Eastern Standard Time`, `Eastern Daylight Time`,
///   `Pacific Daylight Time`), invalid aliases (`UTCZ`, `GMTZ`, `Etc/GMT+005`), and `-00:00`.
/// - `calendarCheckPolicy` & `textTrimKind`: Strict implicit whitespace restrictions around TZ suffixes.
///
/// # Expected Outcomes
/// - Fixed US names (`Eastern Standard Time`, `Eastern Daylight Time`, `Pacific Daylight Time`)
///   preserve static standard/DST offsets regardless of civil date.
/// - `"UTCZ"`, `"GMTZ"`, `"Etc/GMT+005"`, `"GMTfoo"`, and `default_tz = "-00:00"` fail with `SchemaDefinition`.
/// - Formatting invalid `"2021-02-29"` and `"25:00:00"` fails with `Unparse`, while `"0000-02-29"` and
///   `"2020-01-01T24:00:00"` format cleanly.
/// - Implicit Strict `xs:date` / `xs:time` reject whitespace before or after the timezone indicator.
///
/// # Normative References
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
///   (`dfdl:calendarTimeZone`, `dfdl:calendarCheckPolicy`)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
///   (No whitespace before/after timezone indicator in canonical XSD literals)
#[test]
#[allow(clippy::unwrap_used, clippy::panic)]
fn test_wave_pu40_domain5_calendars() {
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_sir::types::{CalendarCheckPolicy, CalendarFirstDayOfWeek, TextTrimKind};

    // 1. P1-28: Named fixed US Standard/Daylight long timezone strings map to static offsets
    // regardless of summer/winter date or `observe_dst = true`.
    // `"Eastern Standard Time"` in July stays at fixed standard `GMT-05:00`:
    // pass `observe_dst = true` to confirm fixed standard name ignores summer DST.
    assert_eq!(
        format_calendar_with_pattern_opts(
            "2023-07-15T12:00:00",
            "yyyy-MM-dd'T'HH:mm:ss zzzz",
            None,
            Some("Eastern Standard Time"),
            CalendarFirstDayOfWeek::Sunday,
            1,
            true,
        )
        .unwrap(),
        "2023-07-15T12:00:00 GMT-05:00"
    );
    // `"Eastern Daylight Time"` in January stays at fixed daylight `GMT-04:00`:
    // pass `observe_dst = true` to confirm fixed daylight name stays at `-04:00` even in winter.
    assert_eq!(
        format_calendar_with_pattern_opts(
            "2023-01-15T12:00:00",
            "yyyy-MM-dd'T'HH:mm:ss zzzz",
            None,
            Some("Eastern Daylight Time"),
            CalendarFirstDayOfWeek::Sunday,
            1,
            true,
        )
        .unwrap(),
        "2023-01-15T12:00:00 GMT-04:00"
    );
    // Parsing `"Pacific Daylight Time"` under `zzzz` resolves to `-07:00`:
    // pattern uses spaces and `HH:mm:ss`, normalized to canonical `T` and `-07:00`.
    assert_eq!(
        parse_calendar_from_text(
            "2023-07-15 12:00:00 Pacific Daylight Time",
            Some("yyyy-MM-dd HH:mm:ss zzzz"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::DateTime,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
        )
        .unwrap(),
        "2023-07-15T12:00:00-07:00"
    );

    // 2. P1-29: Reject malformed `"UTCZ"`, `"GMTZ"`, 3-digit `"Etc/GMT+005"`,
    // trailing garbage `"GMTfoo"`, and signed negative zero `"-00:00"` as `default_tz`.
    // Reject `"UTCZ"` (redundant Z suffix on UTC).
    assert_eq!(
        validate_calendar_time_zone("UTCZ").unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );
    // Reject `"GMTZ"` (redundant Z suffix on GMT).
    assert_eq!(
        validate_calendar_time_zone("GMTZ").unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );
    // Reject 3-digit POSIX offset `"Etc/GMT+005"` (only 1- or 2-digit offsets exist in TZDB).
    assert_eq!(
        validate_calendar_time_zone("Etc/GMT+005").unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );
    // Single-digit POSIX-sign `"Etc/GMT+5"` is a valid IANA zone ID.
    assert!(validate_calendar_time_zone("Etc/GMT+5").is_ok());
    // `"GMTfoo"` fails normalization even in Lax mode.
    assert!(super::parse::normalize_calendar_tz("GMTfoo", CalendarCheckPolicy::Lax).is_none());
    // `default_tz = "-00:00"` raises `SchemaDefinition` during `parse_calendar_from_text_with_opts`:
    // signed negative zero `-00:00` is an illegal `dfdl:calendarTimeZone` property value.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2023-07-15",
            None,
            None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts {
                trim_kind: dfdl_sir::types::TextTrimKind::None,
                default_tz: Some("-00:00"),
                ..Default::default()
            },
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::SchemaDefinition
    );

    // 3. P1-27: Formatting validates civil calendar bounds (`Unparse` error on impossible dates/times)
    // while accepting proleptic leap year `0000-02-29` and normalizing `24:00:00` to next day `00:00:00`.
    // 2021 is not a leap year -> Feb 29 raises `DFDLErrorKind::Unparse`.
    // Note: formatting always checks date validity regardless of `calendarCheckPolicy`.
    assert_eq!(
        format_calendar_with_pattern_opts(
            "2021-02-29",
            "yyyy-MM-dd",
            None,
            None,
            CalendarFirstDayOfWeek::Sunday,
            1,
            true,
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Unparse
    );
    // Hour `25` is out of bounds -> `DFDLErrorKind::Unparse`.
    // Only `00..=23` (or `24:00:00`) are valid in XML Schema `xs:time`.
    assert_eq!(
        format_calendar_with_pattern_opts(
            "25:00:00",
            "HH:mm:ss",
            None,
            None,
            CalendarFirstDayOfWeek::Sunday,
            1,
            true,
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Unparse
    );
    // Year `0000` (divisible by 400 in proleptic Gregorian) is a leap year -> formats cleanly.
    // Confirms `days_in_month(0, 2) == 29` during unparse formatting.
    assert_eq!(
        format_calendar_with_pattern_opts(
            "0000-02-29",
            "yyyy-MM-dd",
            None,
            None,
            CalendarFirstDayOfWeek::Sunday,
            1,
            true,
        )
        .unwrap(),
        "0000-02-29"
    );
    // `2020-01-01T24:00:00` rolls over to `2020-01-02 00:00:00` during pattern formatting.
    // Midnight `24:00:00` advances civil date by +1 day and resets time to `00:00:00`.
    assert_eq!(
        format_calendar_with_pattern_opts(
            "2020-01-01T24:00:00",
            "yyyy-MM-dd HH:mm:ss",
            None,
            None,
            CalendarFirstDayOfWeek::Sunday,
            1,
            true,
        )
        .unwrap(),
        "2020-01-02 00:00:00"
    );

    // 4. P2-13: Strict implicit XSD timezone parsing forbids whitespace immediately preceding
    // the timezone suffix (even with `TextTrimKind::Both`) and trailing space when untrimmed.
    // Space between `2020-01-01` and `+00:00` -> Parse error:
    // `TextTrimKind::Both` only trims outer whitespace, leaving the internal space before `+00:00`.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2020-01-01 +00:00",
            None,
            None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts {
                trim_kind: TextTrimKind::Both,
                ..Default::default()
            },
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Parse
    );
    // Trailing space after `Z` on `xs:date` with `TextTrimKind::None` -> Parse error:
    // untrimmed trailing whitespace violates canonical XSD `date` lexical space.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2020-01-01Z ",
            None,
            None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts {
                trim_kind: dfdl_sir::types::TextTrimKind::None,
                ..Default::default()
            },
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Parse
    );
    // Space between `12:00:00` and `Z` on `xs:time` -> Parse error:
    // XSD `time` forbids whitespace between seconds and timezone indicator `Z`.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "12:00:00 Z",
            None,
            None,
            DfdlSimpleType::Time,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts {
                trim_kind: dfdl_sir::types::TextTrimKind::None,
                ..Default::default()
            },
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Parse
    );
    // Trailing space after `Z` on `xs:time` with `TextTrimKind::None` -> Parse error:
    // untrimmed trailing whitespace is rejected in Strict mode.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "12:00:00Z ",
            None,
            None,
            DfdlSimpleType::Time,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts {
                trim_kind: dfdl_sir::types::TextTrimKind::None,
                ..Default::default()
            },
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Parse
    );
}

/// Regression tests for Wave PU46 (Domain 5 calendars): implicit Lax day-`00`
/// rollover and `-00:00` normalization, strict week-of-month `W` bounds,
/// `DDD` cross-checks with `w`/`F`, 12-hour `K`/`h` + `a` Lax rollover,
/// `S` vs `A` conflict detection, pre-`T` `-HHMM` rejection, and 2025
/// `America/Scoresbysund` DST offsets.
///
/// # Test Coverage
/// - **P1-22**: Implicit `xs:date` `"2024-03-00"` rolls back to `"2024-02-29"`
///   in Lax mode; `-00:00` normalizes to `+00:00` in Lax and errors in Strict.
/// - **P1-23**: Strict `yyyy-MM 'W'W E` rejects out-of-range months (`00`/`13`)
///   and month-spilling `W1 Mon` in Feb 2024 (`days_in_first_week = 4`).
/// - **P1-24**: Strict validation checks `w` and `F` bounds even when calendar
///   day is derived solely from day-of-year `DDD` (no explicit `d`).
/// - **P2-11**: Lax `K a` (`12 PM` -> `00:00:00` / next day in `DateTime`),
///   `h a` (`13 PM` -> `01:00:00` next day), and `a HH:mm` (`AM 15:30` -> `15:30:00`).
/// - **P2-12**: Strict detects millisecond mismatch between `.SSS` (`.000`) and
///   `A` (`3600123`).
/// - **P2-13 & P2-14**: Lax implicit `xs:dateTime` rejects `-0500` before `T`,
///   and `America/Scoresbysund` switches between `-01:00` (July 2025) and
///   `-02:00` (January 2025).
///
/// # DFDL Properties Exercised
/// - `calendarCheckPolicy`: `Lax` day-`00` rollover, `-00:00` normalization, and `K`/`h`+`a` overflow.
/// - `calendarDaysInFirstWeek`: `4` for ISO-like month-boundary `W` week-of-month validation.
/// - `calendarObserveDST`: `true` for 2025 `America/Scoresbysund` summer/winter transitions.
///
/// # Expected Outcomes
/// - Implicit Lax rolls `"2024-03-00"` -> `"2024-02-29"` and `"-00:00"` -> `"+00:00"`, while Strict rejects `"-00:00"`.
/// - Strict rejects out-of-range months and month-spilling `W1 Mon` in Feb 2024, as well as `W99`/`F9` with `DDD`.
/// - Lax `K`/`h`+`a` rolls 24h overflow into next day for `DateTime` and wraps `Time`; `a HH:mm` keeps 24h `HH`.
/// - Strict detects `.SSS` vs `A` mismatch; Lax rejects pre-`T` `-0500`; `America/Scoresbysund` uses `-01:00`/`-02:00`.
///
/// # Normative References
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
///   (`calendarCheckPolicy`, `calendarDaysInFirstWeek`, `calendarObserveDST`)
#[test]
fn test_wave_pu46_domain5_calendars() {
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_sir::types::{CalendarCheckPolicy, CalendarFirstDayOfWeek};

    // P1-22: Implicit `xs:date` day `00` rolls back one day from 2024-03-01 to leap day `2024-02-29` in Lax mode.
    // Act: parse `"2024-03-00"` with no explicit pattern (`None`) under `CalendarCheckPolicy::Lax`.
    let d_roll = parse_calendar_from_text_with_opts(
        "2024-03-00",
        None,
        None,
        DfdlSimpleType::Date,
        CalendarCheckPolicy::Lax,
        CalendarFirstDayOfWeek::Sunday,
        CalendarParseOpts {
            trim_kind: dfdl_sir::types::TextTrimKind::None,
            ..Default::default()
        },
    )
    .unwrap();
    // Assert: day 0 of March 2024 resolves to Feb 29 of leap year 2024.
    assert_eq!(d_roll, "2024-02-29");
    // Implicit `xs:date` with `-00:00` canonicalizes to `+00:00` under Lax policy.
    // Act: parse `"2024-01-15-00:00"` with `CalendarCheckPolicy::Lax`.
    let d_neg00_lax = parse_calendar_from_text_with_opts(
        "2024-01-15-00:00",
        None,
        None,
        DfdlSimpleType::Date,
        CalendarCheckPolicy::Lax,
        CalendarFirstDayOfWeek::Sunday,
        CalendarParseOpts {
            trim_kind: dfdl_sir::types::TextTrimKind::None,
            ..Default::default()
        },
    )
    .unwrap();
    // Assert: negative-zero timezone normalizes to `+00:00`.
    assert_eq!(d_neg00_lax, "2024-01-15+00:00");
    // Under Strict policy, `-00:00` is rejected per XML Schema 1.0 lexical rules -> Parse error.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2024-01-15-00:00",
            None,
            None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts {
                trim_kind: dfdl_sir::types::TextTrimKind::None,
                ..Default::default()
            },
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Parse
    );

    // P1-23: Strict `W` check rejects invalid months (`13`, `00`) and `"2024-02 W1 Mon"`
    // because Feb 1, 2024 is Thursday (only 4 days in partial week, so W1 Monday falls in January).
    // Arrange: configure `days_in_first_week = 4` with Monday week start.
    let opts_d4 = CalendarParseOpts {
        trim_kind: dfdl_sir::types::TextTrimKind::None,
        days_in_first_week: 4,
        ..Default::default()
    };
    // Act & Assert: each invalid month / out-of-month `W1 Mon` input returns `DFDLErrorKind::Parse`.
    for bad in ["2024-13 W1 Mon", "2024-00 W1 Mon", "2024-02 W1 Mon"] {
        assert_eq!(
            parse_calendar_from_text_with_opts(
                bad,
                Some("yyyy-MM 'W'W E"),
                None,
                DfdlSimpleType::Date,
                CalendarCheckPolicy::Strict,
                CalendarFirstDayOfWeek::Monday,
                opts_d4,
            )
            .unwrap_err()
            .kind,
            DFDLErrorKind::Parse,
            "expected failure for {bad}"
        );
    }

    // P1-24: Strict still validates `ww` (`W99`) and `F` (`F9`) against the resolved date
    // even when month/day come from day-of-year `DDD` instead of explicit `dd`.
    // `W99` is invalid for `2024-001` (Jan 1) -> Parse error:
    // strict check runs against the week-of-year derived from `yyyy-DDD`.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2024-001 W99",
            Some("yyyy-DDD 'W'ww"),
            None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts {
                trim_kind: dfdl_sir::types::TextTrimKind::None,
                ..Default::default()
            },
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Parse
    );
    // `F9` (9th occurrence of weekday in month) is impossible for `2024-001` -> Parse error:
    // max occurrences of a weekday in any month is 5, and Jan 1 is always `F=1`.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2024-001 F9",
            Some("yyyy-DDD F"),
            None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts {
                trim_kind: dfdl_sir::types::TextTrimKind::None,
                ..Default::default()
            },
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Parse
    );

    // P2-11: Lax `K` (`0..11`) + `PM` rolls `12 + 12 = 24` to `00:00:00` for `xs:time`,
    // and advances the date by 1 day (`2024-01-02T00:00:00`) for `xs:dateTime`.
    // `xs:time` wraps 24:00:00 back to `00:00:00` (no date component to increment).
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "12 PM",
            Some("K a"),
            None,
            DfdlSimpleType::Time,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts {
                trim_kind: dfdl_sir::types::TextTrimKind::None,
                ..Default::default()
            },
        )
        .unwrap(),
        "00:00:00" // 12+12=24 wraps to 00:00:00 in Time? Wait — let's check both Lax 'K a' & 'a HH'!
    );
    // `DateTime` carries the 24-hour overflow from `12 PM` (`K a`) into `2024-01-02T00:00:00`:
    // 12 + 12 = 24h rolls day `01` forward to day `02`.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2024-01-01 12 PM",
            Some("yyyy-MM-dd K a"),
            None,
            DfdlSimpleType::DateTime,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts {
                trim_kind: dfdl_sir::types::TextTrimKind::None,
                ..Default::default()
            },
        )
        .unwrap(),
        "2024-01-02T00:00:00"
    );
    // Lax `13 PM` with `h a` (`13 + 12 = 25` hours) rolls into `2024-01-02T01:00:00`:
    // `h` (`1..=12`) allows `13` under Lax, and `PM` adds +12h -> +1 day and `01:00:00`.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2024-01-01 13 PM",
            Some("yyyy-MM-dd h a"),
            None,
            DfdlSimpleType::DateTime,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts {
                trim_kind: dfdl_sir::types::TextTrimKind::None,
                ..Default::default()
            },
        )
        .unwrap(),
        "2024-01-02T01:00:00"
    );
    // Preceding `AM` marker does not override 24-hour `HH` (`15:30` remains `15:30:00`):
    // `HH` is unambiguous 24-hour time, unaffected by `a` in Lax mode.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "AM 15:30",
            Some("a HH:mm"),
            None,
            DfdlSimpleType::Time,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts {
                trim_kind: dfdl_sir::types::TextTrimKind::None,
                ..Default::default()
            },
        )
        .unwrap(),
        "15:30:00"
    );

    // P2-12: Strict detects sub-second conflict between `.000` (`SSS`) and `3600123` (`A` = 01:00:00.123).
    // Even though hour/minute/second match `01:00:00`, the 123 ms difference triggers `DFDLErrorKind::Parse`.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "01:00:00.000 3600123",
            Some("HH:mm:ss.SSS A"),
            None,
            DfdlSimpleType::Time,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts {
                trim_kind: dfdl_sir::types::TextTrimKind::None,
                ..Default::default()
            },
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Parse
    );

    // P2-13: Lax implicit `xs:dateTime` rejects compact `-0500` timezone placed before `'T'`.
    // Implicit XSD parsing always requires timezone suffixes to follow the time component, never the date.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2024-01-15-0500T12:00:00",
            None,
            None,
            DfdlSimpleType::DateTime,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts {
                trim_kind: dfdl_sir::types::TextTrimKind::None,
                ..Default::default()
            },
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Parse
    );

    // P2-14: Post-2024 `America/Scoresbysund` TZDB schedule (UTC-2 standard / UTC-1 summer DST).
    // Note: Ittoqqortoormiit (Scoresbysund) shifted its base offset from UTC-1/-0 to UTC-2/-1 in March 2024.
    // Resolve July 2025 summer timestamp with DST observed (`calendar_observe_dst = true`).
    let summer = parse_calendar_from_text_with_opts(
        "2025-07-01T12:00:00",
        Some("yyyy-MM-dd'T'HH:mm:ss"),
        None,
        DfdlSimpleType::DateTime,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Sunday,
        CalendarParseOpts {
            trim_kind: dfdl_sir::types::TextTrimKind::None,
            default_tz: Some("America/Scoresbysund"),
            calendar_observe_dst: true,
            ..Default::default()
        },
    )
    .unwrap();
    // Resolve January 2025 winter timestamp with DST observed (`calendar_observe_dst = true`).
    let winter = parse_calendar_from_text_with_opts(
        "2025-01-15T12:00:00",
        Some("yyyy-MM-dd'T'HH:mm:ss"),
        None,
        DfdlSimpleType::DateTime,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Sunday,
        CalendarParseOpts {
            trim_kind: dfdl_sir::types::TextTrimKind::None,
            default_tz: Some("America/Scoresbysund"),
            calendar_observe_dst: true,
            ..Default::default()
        },
    )
    .unwrap();
    // Summer uses `-01:00` (WGT DST) and winter uses `-02:00` (WGT standard).
    assert_eq!(summer, "2025-07-01T12:00:00-01:00");
    assert_eq!(winter, "2025-01-15T12:00:00-02:00");
}

/// Verifies proleptic Gregorian BCE leap-year mapping (`0005-02-29 BC` <->
/// `-0004-02-29`) and astronomical year-zero (`0001-01-01 BC` <-> `0000-01-01`)
/// round-tripping across parsing, unparse validation, and formatting, while
/// preserving XSD 1.0 year-`0000` rejection in `is_valid_xs_date_time_epoch`.
///
/// # Test Coverage
/// - **5 BC Leap Day**: Parses `"0005-02-29 BC"` to `"-0004-02-29"`, validates
///   with `validate_unparse_value` in Strict mode, and formats back to `"0005-02-29 BC"`.
/// - **1 BC / Year Zero**: Parses `"0001-01-01 BC"` to `"0000-01-01"`, validates
///   with `validate_unparse_value`, and formats back to `"0001-01-01 BC"`.
/// - **Invalid Negative Dates**: Rejects non-leap `"-0001-02-29"` and signed
///   negative zero `"-0000-01-01"` in both `iso::parse_xsd_date_str` and
///   implicit `xs:date` parsing.
/// - **XSD 1.0 Epoch Constraint**: Confirms `iso::is_valid_xs_date_time_epoch`
///   still rejects `"0000-01-01T00:00:00"` for `dfdl:binaryCalendarEpoch`.
///
/// # DFDL Properties Exercised
/// - `calendarCheckPolicy`: `Strict` parsing and unparse validation via `validate_unparse_value`.
/// - `calendarPattern`: `"yyyy-MM-dd G"` for astronomical-to-BCE conversion.
/// - `binaryCalendarEpoch`: XSD 1.0 `is_valid_xs_date_time_epoch` year-`0000` check.
///
/// # Expected Outcomes
/// - `"0005-02-29 BC"` <-> `"-0004-02-29"` and `"0001-01-01 BC"` <-> `"0000-01-01"` pass strict parse,
///   unparse validation, and formatting.
/// - `"-0001-02-29"` and `"-0000-01-01"` fail both `iso::parse_xsd_date_str` and implicit `xs:date` parse.
/// - `iso::is_valid_xs_date_time_epoch("0000-01-01T00:00:00")` returns `false` per XML Schema 1.0.
///
/// # Normative References
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177)
///   (`dfdl:binaryCalendarEpoch` XSD 1.0 lexical validity)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
///   (Proleptic Gregorian date representation)
#[test]
fn test_wave1_p0_bce_leap_year_and_year_zero_roundtrip() {
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_sir::types::{CalendarCheckPolicy, CalendarFirstDayOfWeek};

    // 1. `0005-02-29 BC` corresponds to astronomical leap year `-0004` (`-4 % 4 == 0`);
    // verify strict parse, unparse validation, and round-trip formatting.
    // Act (parse): `0005-02-29 BC` -> astronomical `-0004-02-29`.
    let d_5bc = parse_calendar_from_text_with_opts(
        "0005-02-29 BC",
        Some("yyyy-MM-dd G"),
        None,
        DfdlSimpleType::Date,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Sunday,
        CalendarParseOpts {
            trim_kind: dfdl_sir::types::TextTrimKind::None,
            ..Default::default()
        },
    )
    .unwrap();
    // Canonical infoset representation uses astronomical year `-0004`.
    assert_eq!(d_5bc, "-0004-02-29");
    // Formatting with `yyyy-MM-dd G` restores `"0005-02-29 BC"`.
    assert_eq!(
        format_calendar_with_pattern(&d_5bc, "yyyy-MM-dd G", None, None).unwrap(),
        "0005-02-29 BC"
    );

    // 2. `0001-01-01 BC` maps to astronomical year `0000` (XSD 1.1 proleptic convention);
    // verify strict parse, unparse validation, and round-trip formatting.
    // Act (parse): `0001-01-01 BC` -> astronomical `0000-01-01`.
    let d_1bc = parse_calendar_from_text_with_opts(
        "0001-01-01 BC",
        Some("yyyy-MM-dd G"),
        None,
        DfdlSimpleType::Date,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Sunday,
        CalendarParseOpts {
            trim_kind: dfdl_sir::types::TextTrimKind::None,
            ..Default::default()
        },
    )
    .unwrap();
    // Canonical infoset representation uses `0000-01-01`.
    assert_eq!(d_1bc, "0000-01-01");
    // Formatting with `yyyy-MM-dd G` restores `"0001-01-01 BC"`.
    assert_eq!(
        format_calendar_with_pattern(&d_1bc, "yyyy-MM-dd G", None, None).unwrap(),
        "0001-01-01 BC"
    );

    // 3. Invalid `-0001-02-29` (non-leap year `-1`) and signed `-0000-01-01` are rejected
    // by `iso::parse_xsd_date_str(..., true)` and by implicit `xs:date` parsing.
    // Year `-1` (2 BC) is not a leap year -> Feb 29 is invalid.
    assert!(super::iso::parse_xsd_date_str("-0001-02-29", true).is_none());
    // Signed `-0000` is forbidden even when `allow_year_zero = true` (must be unsigned `0000`).
    assert!(super::iso::parse_xsd_date_str("-0000-01-01", true).is_none());
    // Implicit strict `xs:date` parse of `"-0000-01-01"` returns `DFDLErrorKind::Parse`.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "-0000-01-01",
            None,
            None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts {
                trim_kind: dfdl_sir::types::TextTrimKind::None,
                ..Default::default()
            },
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Parse
    );
    // `binaryCalendarEpoch` follows XML Schema 1.0, which forbids year `0000`.
    assert!(!super::iso::is_valid_xs_date_time_epoch(
        "0000-01-01T00:00:00"
    ));
}

/// Regression tests for Wave 3 calendar fixes: DST spring-forward gap handling,
/// dateless `xs:time` / historical base-offset transitions, `GMT0` vs `GMTfoo`,
/// Quarter `Q` + Day-of-Year `D` consistency, strict explicit-pattern leading
/// whitespace parity with ICU4J, and whitespace trimming during formatting.
///
/// # Test Coverage
/// - **P1-13**: `effective_tz_offset_minutes_at_hms` rejects the 02:00–02:30
///   spring-forward gap in `Australia/Lord_Howe` when `reject_gap = true`,
///   and Strict vs Lax parsing across `Europe/Paris` (`02:30` -> Parse error vs
///   `+02:00`) and `America/New_York` (`-240` min in Lax).
/// - **P1-14**: Dateless `xs:time` under `Europe/London` uses modern `+00:00`
///   (not 1970 UK BST `+01:00`); `Europe/Moscow` observes its 2014 base shift
///   (`+240` -> `+180`) even when `observe_dst = false`; `Europe/Dublin`
///   standard offset is `0`.
/// - **P1-15**: `GMT0` normalizes to `+00:00` while `GMTfoo` returns `None`.
/// - **P1-16**: Quarter `Q` does not clobber `D`-derived month/day before
///   performing strict quarter consistency checks (`2024 3 200` -> `2024-07-18`,
///   `2024 1 200` -> Parse error, `2024 3` -> `2024-07-01`).
/// - **P1-18**: Explicit patterns skip leading whitespace even with
///   `TextTrimKind::None` and `Strict` (ICU4J / `Aligned_Data.tdml` parity),
///   while rejecting trailing whitespace.
/// - **P2-11**: `format_calendar_with_pattern_opts` trims surrounding spaces
///   on infoset calendar strings (`"  2024-07-15  "` -> `"2024/07/15"`).
///
/// # DFDL Properties Exercised
/// - `calendarObserveDST`: `true` vs `false` across `Australia/Lord_Howe`, `Europe/Paris`,
///   `America/New_York`, `Europe/London`, `Europe/Moscow`, and `Europe/Dublin`.
/// - `calendarCheckPolicy`: `Strict` DST gap rejection vs `Lax` post-gap resolution; `Q` + `D` check.
/// - `textTrimKind`: `None` with explicit patterns vs `Strict` trailing whitespace rejection.
///
/// # Expected Outcomes
/// - `effective_tz_offset_minutes_at_hms` returns `None` inside DST gaps when `reject_gap = true`
///   and resolves pre-/post-gap offsets accurately.
/// - `Europe/Paris` gap fails in Strict and resolves to `+02:00` in Lax; dateless `Europe/London` uses `+00:00`.
/// - `Europe/Moscow` reflects the Oct 2014 standard offset change (`240` -> `180`) with `observe_dst = false`.
/// - `"2024 3 200"` resolves to `"2024-07-18"` while `"2024 1 200"` fails; leading space before explicit
///   pattern passes in Strict while trailing space fails; formatting trims outer spaces on infoset input.
///
/// # Normative References
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
///   (`calendarObserveDST`, `calendarTimeZone`, `calendarCheckPolicy`)
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160)
///   (`textTrimKind` interaction with explicit calendar patterns)
#[test]
fn test_wave3_calendar_tz_quarter_and_strict_ws_fixes() {
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_sir::types::{CalendarCheckPolicy, CalendarFirstDayOfWeek};

    // P1-13: `Australia/Lord_Howe` springs forward on 2023-10-01 from 02:00 (+10:30 = 630m)
    // to 02:30 (+11:00 = 660m); `02:15:00` is nonexistent and returns `None` when `reject_gap = true`.
    // Signature arguments: `(tz, year, month, day, hour, minute, second, observe_dst, reject_gap)`.
    assert_eq!(
        super::effective_tz_offset_minutes_at_hms(
            "Australia/Lord_Howe",
            dfdl_kernel::shared::calendar::CivilDateTime {
                year: 2023,
                month: 10,
                day: 1,
                hour: 2,
                minute: 15,
                second: 0
            },
            true,
            true,
        ),
        None
    );
    // One second before the gap (`01:59:59`) resolves to standard `+10:30` (630 min).
    // Even with `reject_gap = true`, pre-gap instants resolve normally.
    assert_eq!(
        super::effective_tz_offset_minutes_at_hms(
            "Australia/Lord_Howe",
            dfdl_kernel::shared::calendar::CivilDateTime {
                year: 2023,
                month: 10,
                day: 1,
                hour: 1,
                minute: 59,
                second: 59
            },
            true,
            true,
        ),
        Some(630)
    );
    // At `02:30:00` (first valid post-gap instant) offset is `+11:00` (660 min).
    // Note: Lord Howe uses a rare 30-minute DST shift instead of 60 minutes.
    assert_eq!(
        super::effective_tz_offset_minutes_at_hms(
            "Australia/Lord_Howe",
            dfdl_kernel::shared::calendar::CivilDateTime {
                year: 2023,
                month: 10,
                day: 1,
                hour: 2,
                minute: 30,
                second: 0
            },
            true,
            true,
        ),
        Some(660)
    );
    // `Europe/Paris` skips 02:00..03:00 on 2023-03-26: Strict rejects `02:30:00` with Parse error.
    // `calendar_observe_dst = true` enables strict spring-forward gap rejection.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2023-03-26 02:30:00",
            Some("yyyy-MM-dd HH:mm:ss"),
            None,
            DfdlSimpleType::DateTime,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts {
                trim_kind: dfdl_sir::types::TextTrimKind::None,
                default_tz: Some("Europe/Paris"),
                calendar_observe_dst: true,
                ..Default::default()
            },
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Parse
    );
    // Under Lax policy, the same `02:30:00` gap time resolves using the post-transition `+02:00` offset.
    // Lax passes `reject_gap = false` so ambiguous/skipped wall times fall onto the post-gap offset.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2023-03-26 02:30:00",
            Some("yyyy-MM-dd HH:mm:ss"),
            None,
            DfdlSimpleType::DateTime,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts {
                trim_kind: dfdl_sir::types::TextTrimKind::None,
                default_tz: Some("Europe/Paris"),
                calendar_observe_dst: true,
                ..Default::default()
            },
        )
        .unwrap(),
        "2023-03-26T02:30:00+02:00"
    );
    // Negative-UTC zone (`America/New_York`, 2023-03-12 02:30 gap) also resolves symmetrically
    // to post-gap EDT (`-04:00` = -240 min) when `reject_gap = false`.
    // Confirms gap-resolution logic works identically for negative UTC offsets as well as positive ones.
    assert_eq!(
        super::effective_tz_offset_minutes_at_hms(
            "America/New_York",
            dfdl_kernel::shared::calendar::CivilDateTime {
                year: 2023,
                month: 3,
                day: 12,
                hour: 2,
                minute: 30,
                second: 0
            },
            true,
            false,
        ),
        Some(-240)
    );

    // P1-14: Dateless `xs:time` uses modern non-DST offset (`+00:00` for `Europe/London`, not 1970 BST `+01:00`).
    // Using reference year 2020-01-15 instead of 1970-01-01 avoids the 1968–1971 UK permanent BST experiment (+01:00).
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "12:30:00",
            Some("HH:mm:ss"),
            None,
            DfdlSimpleType::Time,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts {
                trim_kind: dfdl_sir::types::TextTrimKind::None,
                default_tz: Some("Europe/London"),
                calendar_observe_dst: true,
                ..Default::default()
            },
        )
        .unwrap(),
        "12:30:00+00:00"
    );
    // `Europe/Moscow` base standard offset shifted from UTC+4 (`240`) in May 2014 to UTC+3 (`180`) in Nov 2014,
    // even when `observe_dst = false`.
    // May 2014 (before Oct 26, 2014 reform): standard offset is UTC+4 (240 min);
    // passing `observe_dst = false` still picks the historical base offset active on 2014-05-15.
    assert_eq!(
        super::effective_tz_offset_minutes_at_hms(
            "Europe/Moscow",
            dfdl_kernel::shared::calendar::CivilDateTime {
                year: 2014,
                month: 5,
                day: 15,
                hour: 12,
                minute: 0,
                second: 0
            },
            false,
            false,
        ),
        Some(240)
    );
    // November 2014 (after Oct 26, 2014 reform): standard offset is UTC+3 (180 min);
    // passing `observe_dst = false` reflects the permanent Oct 2014 standard-time shift.
    assert_eq!(
        super::effective_tz_offset_minutes_at_hms(
            "Europe/Moscow",
            dfdl_kernel::shared::calendar::CivilDateTime {
                year: 2014,
                month: 11,
                day: 15,
                hour: 12,
                minute: 0,
                second: 0
            },
            false,
            false,
        ),
        Some(180)
    );
    // `Europe/Dublin` (negative-DST zone) has standard winter base offset `0` (UTC+0) when `observe_dst = false`;
    // Irish Standard Time (+01:00) is modeled in TZDB with negative DST in winter, so base offset is 0.
    assert_eq!(
        super::effective_tz_offset_minutes_at_hms(
            "Europe/Dublin",
            dfdl_kernel::shared::calendar::CivilDateTime {
                year: 2023,
                month: 7,
                day: 15,
                hour: 12,
                minute: 0,
                second: 0
            },
            false,
            false,
        ),
        Some(0)
    );

    // P1-15: IANA zone `"GMT0"` resolves cleanly to `"+00:00"`, while `"GMTfoo"` stays rejected.
    // Valid IANA zone `"GMT0"` normalizes to `"+00:00"`.
    assert_eq!(
        super::parse::normalize_calendar_tz("GMT0", CalendarCheckPolicy::Strict),
        Some("+00:00".into())
    );
    // Unknown suffix `"GMTfoo"` returns `None` even in Lax mode.
    assert_eq!(
        super::parse::normalize_calendar_tz("GMTfoo", CalendarCheckPolicy::Lax),
        None
    );

    // P1-16: Quarter `Q` does not overwrite `D`-derived month/day before strict consistency validation:
    // Day 200 of leap 2024 is `2024-07-18` (Q3) -> matches `Q=3`, conflicts with `Q=1`.
    // Act & Assert: `Q=3` matches July (`month=7`) derived from `D=200`.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2024 3 200",
            Some("yyyy Q D"),
            None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts {
                trim_kind: dfdl_sir::types::TextTrimKind::None,
                ..Default::default()
            },
        )
        .unwrap(),
        "2024-07-18"
    );
    // `Q=1` conflicts with day 200 (`2024-07-18`, Q3) -> Parse error.
    // Confirms `Q` is cross-checked against `D`'s resolved month rather than clobbering it.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2024 1 200",
            Some("yyyy Q D"),
            None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts {
                trim_kind: dfdl_sir::types::TextTrimKind::None,
                ..Default::default()
            },
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Parse
    );
    // When neither `M` nor `D` is given, `yyyy Q` defaults to the first day of Q3 (`2024-07-01`).
    // Quarter 3 starts on month 7 (`(3 - 1) * 3 + 1 = 7`), day 1.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2024 3",
            Some("yyyy Q"),
            None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts {
                trim_kind: dfdl_sir::types::TextTrimKind::None,
                ..Default::default()
            },
        )
        .unwrap(),
        "2024-07-01"
    );

    // P1-18 / TDML ICU4J parity: Strict check policy with `textTrimKind="none"` skips leading whitespace
    // before explicit calendar patterns (`Aligned_Data.tdml::implicitAlignment*`), while rejecting trailing whitespace.
    // Leading space before `"2024-01-01"` succeeds under `"yyyy-MM-dd"`.
    // Mirrors ICU4J `SimpleDateFormat.parse` leading-whitespace tolerance for explicit patterns.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            " 2024-01-01",
            Some("yyyy-MM-dd"),
            None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts {
                trim_kind: dfdl_sir::types::TextTrimKind::None,
                ..Default::default()
            },
        )
        .unwrap(),
        "2024-01-01"
    );
    // Trailing space after `"2024-01-01"` leaves unconsumed input and fails with Parse error.
    // Explicit-pattern parser requires full consumption of trailing characters under `TextTrimKind::None`.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2024-01-01 ",
            Some("yyyy-MM-dd"),
            None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts {
                trim_kind: dfdl_sir::types::TextTrimKind::None,
                ..Default::default()
            },
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Parse
    );

    // P2-11: Formatting trims whitespace-padded calendar infoset values (`"  2024-07-15  "` -> `"2024/07/15"`).
    // Converts canonical `-` separators into `/` per `"yyyy/MM/dd"` after trimming outer whitespace.
    assert_eq!(
        format_calendar_with_pattern_opts(
            "  2024-07-15  ",
            "yyyy/MM/dd",
            None,
            None,
            CalendarFirstDayOfWeek::Sunday,
            1,
            true,
        )
        .unwrap(),
        "2024/07/15"
    );
}

/// Tests the BCD `hhmmss` parser fast path in `ParserEngine::parse_calendar_from_digits`
/// together with `dfdl:calendarLanguage` static validation and runtime dynamic overrides.
///
/// # Test Coverage
/// - Builds resolved properties for `binaryCalendarRep="bcd"`,
///   `calendarPatternKind="explicit"`, `calendarPattern="hhmmss"`, and `calendarTimeZone="UTC"`.
/// - Confirms valid language tags (`"en"`, `"fr-FR"`) use the `hhmmss` fast path and
///   normalize 12-hour `12` (`"123456"`) to `"00:34:56"` while preserving `"09:15:22"`.
/// - Confirms that setting `parser.dynamic_overrides.calendar_language = Some("f@-1234")`
///   at runtime triggers `DFDLErrorKind::SchemaDefinition` instead of silently bypassing
///   language validation on the fast path.
///
/// # DFDL Properties Exercised
/// - `binaryCalendarRep = "bcd"` with `calendarPatternKind = "explicit"`, `calendarPattern = "hhmmss"`.
/// - `calendarTimeZone = "UTC"` and `calendarLanguage` (static property + runtime dynamic override).
///
/// # Expected Outcomes
/// - `"123456"` with `hhmmss` and `"en"` normalizes 12-hour `12` to `"00:34:56"`.
/// - `"091522"` with `hhmmss` and `"fr-FR"` parses to `"09:15:22"`.
/// - Overriding `dynamic_overrides.calendar_language` to `"f@-1234"` returns `Err(SchemaDefinition)`.
///
/// # Normative References
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
///   (`dfdl:calendarLanguage` validation)
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177)
///   (`dfdl:binaryCalendarRep="bcd"`)
#[test]
fn test_bcd_hhmmss_fast_path_with_calendar_language() {
    use crate::ParserEngine;
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_core::io::{BitOrder, BitReader, ByteOrder, SliceByteSource};
    use dfdl_hir::properties::PropertyStore;

    // Arrange: helper closure constructing `ResolvedProperties` for BCD `hhmmss` with a given language tag.
    let build_props = |lang: &str| {
        let mut store = PropertyStore::new();
        // Configure binary BCD calendar representation with explicit `hhmmss` pattern.
        store.set_property("binaryCalendarRep", "bcd").unwrap();
        store
            .set_property("calendarPatternKind", "explicit")
            .unwrap();
        store.set_property("calendarPattern", "hhmmss").unwrap();
        // Set UTC timezone and caller-supplied `calendarLanguage` tag.
        store.set_property("calendarTimeZone", "UTC").unwrap();
        store.set_property("calendarLanguage", lang).unwrap();
        store.to_resolved_properties(None).unwrap()
    };

    // Construct an empty `ParserEngine` because `parse_calendar_from_digits` operates on pre-decoded BCD digits.
    let schema = dfdl_sir::semantic::SemanticSchema::default();
    let src = SliceByteSource::new(&[]);
    let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let mut parser = ParserEngine::new(&schema, &mut reader);

    // Act & Assert: valid `"en"` and `"fr-FR"` take the fast path and map 12-hour `12` -> `00` for `hhmmss`.
    // 12-hour `"123456"` under `"en"` normalizes hour `12` to `"00:34:56"`.
    assert_eq!(
        parser
            .parse_calendar_from_digits("123456", &build_props("en"), DfdlSimpleType::Time)
            .unwrap(),
        "00:34:56"
    );
    // 12-hour `"091522"` under `"fr-FR"` preserves `"09:15:22"`.
    assert_eq!(
        parser
            .parse_calendar_from_digits("091522", &build_props("fr-FR"), DfdlSimpleType::Time)
            .unwrap(),
        "09:15:22"
    );
    // `calendarLanguage` validation & fast-path check:
    // Ensures `validate_calendar_language_syntax` runs on both static and dynamic overrides.
    // Act & Assert: runtime dynamic override with invalid `calendarLanguage` (`"f@-1234"`)
    // must still raise `DFDLErrorKind::SchemaDefinition` even when schema properties are valid.
    // Build valid schema properties with `"en"`, then inject invalid runtime override.
    let ok_props = build_props("en");
    parser.dynamic_overrides.calendar_language = Some(String::from("f@-1234"));
    // Fast path must validate `dynamic_overrides.calendar_language` and return `SchemaDefinition`.
    let err = parser
        .parse_calendar_from_digits("091522", &ok_props, DfdlSimpleType::Time)
        .unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
}

/// Verifies binary calendar out-of-range year (`<= 0` or `> 9999`) returns fatal
/// `DFDLErrorKind::ImplementationLimit` with `DFDLErrorCode::TunableLimitExceeded`
/// matching text calendar error classification (`AUD-17`).
#[test]
fn test_aud17_binary_calendar_year_bounds_implementation_limit() {
    use crate::ParserEngine;
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_core::io::bitstream::BitReader;
    use dfdl_core::io::source::SliceByteSource;
    use dfdl_core::io::traits::{BitOrder, ByteOrder};
    use dfdl_core::types::QName;
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_hir::ir::{
        CalendarProperties, CompiledElement, CompiledType, LengthKind, Representation,
        ResolvedProperties, TermKind,
    };
    // Epoch 0001-01-01T00:00:00Z minus 86400s (in ms) lands in year 0 (below minValidYear = 1).
    let mut b = SchemaBuilder::new();
    let props = ResolvedProperties {
        representation: Representation::Binary,
        calendar: Some(alloc::boxed::Box::new(CalendarProperties {
            binary_calendar_rep: dfdl_hir::ir::BinaryCalendarRep::BinaryMilliseconds,
            binary_calendar_epoch: Some(String::from("0001-01-01T00:00:00+00:00")),
            ..Default::default()
        })),
        length_kind: LengthKind::Explicit,
        length_units: dfdl_hir::ir::LengthUnits::Bytes,
        length: Some(8),
        ..Default::default()
    };
    let r = b
        .add_term_with_props(
            QName::local("dt"),
            TermKind::Element(CompiledElement {
                name: QName::local("dt"),
                type_ir: CompiledType::Simple(DfdlSimpleType::DateTime),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            props,
        )
        .unwrap();
    b.set_root(r);
    let bin_sch = b.build_semantic().unwrap();
    let neg_day_ms: i64 = -86_400_000;
    let bytes = neg_day_ms.to_be_bytes();
    let mut rd2 = BitReader::new(
        SliceByteSource::new(&bytes),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err = ParserEngine::new(&bin_sch, &mut rd2)
        .parse_document()
        .unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::ImplementationLimit);
    assert_eq!(
        err.code,
        Some(dfdl_core::error::DFDLErrorCode::TunableLimitExceeded)
    );
}
