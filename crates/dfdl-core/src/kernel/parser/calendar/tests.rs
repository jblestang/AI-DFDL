//! Unit tests for calendar parsing, formatting, and language tag validation.

use super::*;
use crate::infoset::DfdlSimpleType;

    #[test]
    fn test_validate_calendar_language_syntax() {
        assert!(validate_calendar_language_syntax("en").is_ok());
        assert!(validate_calendar_language_syntax("en-US").is_ok());
        assert!(validate_calendar_language_syntax("de-1996").is_ok());
        assert!(validate_calendar_language_syntax("zh-Hans-CN").is_ok());

        assert!(validate_calendar_language_syntax("").is_err());
        assert!(validate_calendar_language_syntax("f@-1234").is_err());
        assert!(validate_calendar_language_syntax("toolongprimarylanguage").is_err());
        assert!(validate_calendar_language_syntax("en_US").is_ok());
    }

    #[test]
    fn test_format_calendar_with_pattern_timezones_and_locales() {
        // time04: hh:mm.zzz with 08:43:00-05:00 -> 08:43.GMT-5
        let res = format_calendar_with_pattern("08:43:00-05:00", "hh:mm.zzz", None, None).unwrap();
        assert_eq!(res, "08:43.GMT-5");

        // time04b: hh:mm.zzzz with 08:43:00-05:00 -> 08:43.GMT-05:00
        let res = format_calendar_with_pattern("08:43:00-05:00", "hh:mm.zzzz", None, None).unwrap();
        assert_eq!(res, "08:43.GMT-05:00");

        // time05: hh:mm.v with 08:43:00-08:00 -> 08:43.GMT-8
        let res = format_calendar_with_pattern("08:43:00-08:00", "hh:mm.v", None, None).unwrap();
        assert_eq!(res, "08:43.GMT-8");

        // time07: hh:mm.V with 08:43:00-08:00 -> 08:43.unk
        let res = format_calendar_with_pattern("08:43:00-08:00", "hh:mm.V", None, None).unwrap();
        assert_eq!(res, "08:43.unk");

        // time07: hh:mm.V with 08:43:00+00:00 -> 08:43.gmt
        let res = format_calendar_with_pattern("08:43:00+00:00", "hh:mm.V", None, None).unwrap();
        assert_eq!(res, "08:43.gmt");

        // time27: hh:mm.Z with 08:43:00+00:00 -> 08:43.+0000
        let res = format_calendar_with_pattern("08:43:00+00:00", "hh:mm.Z", None, None).unwrap();
        assert_eq!(res, "08:43.+0000");

        // German date: 2013-03-01 with EEEE MMMM yyyy -> Freitag März 2013
        let res = format_calendar_with_pattern("2013-03-01", "EEEE MMMM yyyy", Some("de"), None).unwrap();
        assert_eq!(res, "Freitag März 2013");

        // English date: 2013-03-01 with EEEE MMMM yyyy -> Friday March 2013
        let res = format_calendar_with_pattern("2013-03-01", "EEEE MMMM yyyy", Some("en"), None).unwrap();
        assert_eq!(res, "Friday March 2013");

        // Short month names (MMM) in German, Spanish, Russian, and additional CLDR locales
        assert_eq!(format_calendar_with_pattern("2026-10-08", "MMM yyyy", Some("de"), None).unwrap(), "Okt. 2026");
        assert_eq!(format_calendar_with_pattern("2026-10-08", "MMM yyyy", Some("es"), None).unwrap(), "oct 2026");
        assert_eq!(format_calendar_with_pattern("2026-10-08", "MMM yyyy", Some("ru"), None).unwrap(), "окт. 2026");
        assert_eq!(format_calendar_with_pattern("2026-10-08", "EEEE MMMM yyyy", Some("it-IT"), None).unwrap(), "giovedì ottobre 2026");
        assert_eq!(format_calendar_with_pattern("2026-10-08", "MMMM", Some("ja"), None).unwrap(), "10月");
        assert_eq!(format_calendar_with_pattern("2026-10-08", "MMMM", Some("zh-Hans"), None).unwrap(), "十月");
        assert_eq!(format_calendar_with_pattern("2026-10-08", "EEEE MMMM", Some("pt-BR"), None).unwrap(), "quinta-feira outubro");
        assert_eq!(format_calendar_with_pattern("2026-03-08", "EEEE MMMM", Some("nl"), None).unwrap(), "zondag maart");

        // Quoted literals and escaped quotes in calendar pattern
        assert_eq!(format_calendar_with_pattern("2026-10-08T12:30:45", "yyyy-MM-dd'T'HH:mm:ss", None, None).unwrap(), "2026-10-08T12:30:45");
        assert_eq!(format_calendar_with_pattern("2026-10-08T12:30:45", "yyyy-MM-dd'at''noon'HH:mm:ss", None, None).unwrap(), "2026-10-08at'noon12:30:45");

        // Strict XSD timezone normalization enforces Z or ±HH:MM (P1-38); lax allows shorthand +05 / +0530 / z.
        assert_eq!(normalize_timezone_suffix("+05:30", crate::schema::ir::CalendarCheckPolicy::Strict), Some("+05:30".into()));
        assert_eq!(normalize_timezone_suffix("-08:00", crate::schema::ir::CalendarCheckPolicy::Strict), Some("-08:00".into()));
        assert_eq!(normalize_timezone_suffix("Z", crate::schema::ir::CalendarCheckPolicy::Strict), Some("Z".into()));
        assert_eq!(normalize_timezone_suffix("+05", crate::schema::ir::CalendarCheckPolicy::Strict), None);
        assert_eq!(normalize_timezone_suffix("+0530", crate::schema::ir::CalendarCheckPolicy::Strict), None);
        assert_eq!(normalize_timezone_suffix("+05", crate::schema::ir::CalendarCheckPolicy::Lax), Some("+05:00".into()));
        assert_eq!(normalize_timezone_suffix("+0530", crate::schema::ir::CalendarCheckPolicy::Lax), Some("+05:30".into()));
        assert_eq!(normalize_timezone_suffix("-08", crate::schema::ir::CalendarCheckPolicy::Lax), Some("-08:00".into()));
        assert_eq!(normalize_timezone_suffix("-0800", crate::schema::ir::CalendarCheckPolicy::Lax), Some("-08:00".into()));

        // parse_xs_date_time_wall_ms valid and error branches (lines 74-121)
        assert!(parse_xs_date_time_wall_ms("2026-10-08T12:00:00Z").is_ok());
        assert!(parse_xs_date_time_wall_ms("2026-10-08T12:00:00.5Z").is_ok());
        assert!(parse_xs_date_time_wall_ms("-0044-03-15T00:00:00Z").is_ok());
        assert!(parse_xs_date_time_wall_ms("bad_epoch").is_err());
        assert!(parse_xs_date_time_wall_ms("2026-10T12:00:00").is_err());
        assert!(parse_xs_date_time_wall_ms("ABCD-10-08T12:00:00").is_err());
        assert!(parse_xs_date_time_wall_ms("2026-XX-08T12:00:00").is_err());
        assert!(parse_xs_date_time_wall_ms("2026-10-YYT12:00:00").is_err());

        // Day of week first_day_of_week variations in calendar pattern parsing (lines 268-298)
        let test_pat = |text: &str, pat: &str, fdw: crate::schema::ir::CalendarFirstDayOfWeek| {
            parse_calendar_from_text(
                text,
                Some(pat),
                None,
                crate::schema::ir::TextTrimKind::None,
                DfdlSimpleType::Date,
                crate::schema::ir::CalendarCheckPolicy::Lax,
                fdw,
            )
        };
        assert!(test_pat("3 2026-10-08", "e yyyy-MM-dd", crate::schema::ir::CalendarFirstDayOfWeek::Tuesday).is_ok());
        assert!(test_pat("3 2026-10-08", "e yyyy-MM-dd", crate::schema::ir::CalendarFirstDayOfWeek::Wednesday).is_ok());
        assert!(test_pat("3 2026-10-08", "e yyyy-MM-dd", crate::schema::ir::CalendarFirstDayOfWeek::Thursday).is_ok());
        assert!(test_pat("3 2026-10-08", "e yyyy-MM-dd", crate::schema::ir::CalendarFirstDayOfWeek::Friday).is_ok());
        assert!(test_pat("3 2026-10-08", "e yyyy-MM-dd", crate::schema::ir::CalendarFirstDayOfWeek::Saturday).is_ok());
        assert!(test_pat("Thu 2026-10-08", "eee yyyy-MM-dd", crate::schema::ir::CalendarFirstDayOfWeek::Sunday).is_ok());
    }

    /// Tests additional calendar parser branches including day name length resolution,
    /// escaped quotes in pattern strings, week/julian field parsing, lax month rolling, and timezone aliases.
    ///
    /// Verifies that:
    /// 1. Day of week matching prefers the longest matching name (e.g. "Thursday" over "Thu").
    /// 2. Escaped quotes (`''`) inside pattern literals match single quotes in input text.
    /// 3. Week and day-of-week-in-month fields (`w`, `W`, `F`, `g`) are consumed without error.
    /// 4. Lax calendar checking normalizes months greater than 12 by rolling over to the next year.
    /// 5. Timezone normalizer maps `-00:00` to `+00:00` under Lax policy and rejects it under Strict policy.
    /// 6. Named UTC/GMT timezone prefixes are recognized and normalized under Lax policy.
    #[test]
    fn test_calendar_parser_extended_coverage() {
        // 1. Longest day of week matching ("Thursday" vs "Thu", line 188)
        let (dow_full, len_full) = match_day_of_week("Thursday").unwrap();
        assert_eq!(dow_full, 4);
        assert_eq!(len_full, 8);

        // 2. Escaped quotes in pattern string (lines 224-228)
        let res_quotes = parse_calendar_with_pattern(
            "2026'10'08",
            "yyyy''MM''dd",
            DfdlSimpleType::Date,
            crate::schema::ir::CalendarCheckPolicy::Strict,
            crate::schema::ir::CalendarFirstDayOfWeek::Monday,
        );
        assert_eq!(res_quotes, Some("2026-10-08".into()));

        // 3. Week field (lines 248-260)
        let res_week = parse_calendar_with_pattern(
            "2026-10-08 w41",
            "yyyy-MM-dd 'w'ww",
            DfdlSimpleType::Date,
            crate::schema::ir::CalendarCheckPolicy::Strict,
            crate::schema::ir::CalendarFirstDayOfWeek::Monday,
        );
        assert_eq!(res_week, Some("2026-10-08".into()));

        // 4. Month > 12 lax normalization (lines 636-642)
        let res_lax_month = parse_calendar_with_pattern(
            "2026-14-08",
            "yyyy-MM-dd",
            DfdlSimpleType::Date,
            crate::schema::ir::CalendarCheckPolicy::Lax,
            crate::schema::ir::CalendarFirstDayOfWeek::Monday,
        );
        assert_eq!(res_lax_month, Some("2027-02-08".into()));

        // 5. Strict rejection of out-of-range month and hours (lines 648-653)
        assert!(parse_calendar_with_pattern(
            "2026-13-08",
            "yyyy-MM-dd",
            DfdlSimpleType::Date,
            crate::schema::ir::CalendarCheckPolicy::Strict,
            crate::schema::ir::CalendarFirstDayOfWeek::Monday,
        ).is_none());

        assert!(parse_calendar_with_pattern(
            "25:00:00",
            "HH:mm:ss",
            DfdlSimpleType::Time,
            crate::schema::ir::CalendarCheckPolicy::Strict,
            crate::schema::ir::CalendarFirstDayOfWeek::Monday,
        ).is_none());

        // 6. Timezone normalization with -00:00 and GMT/UTC prefixes (lines 676-691)
        assert_eq!(
            normalize_timezone_suffix("-00:00", crate::schema::ir::CalendarCheckPolicy::Strict),
            None
        );
        assert_eq!(
            normalize_timezone_suffix("-00:00", crate::schema::ir::CalendarCheckPolicy::Lax),
            Some("+00:00".into())
        );
        assert_eq!(
            normalize_timezone_suffix("GMT+05:00", crate::schema::ir::CalendarCheckPolicy::Lax),
            Some("+05:00".into())
        );
        assert_eq!(
            normalize_timezone_suffix("UTC-03:00", crate::schema::ir::CalendarCheckPolicy::Lax),
            Some("-03:00".into())
        );

        // 7. Day of week mapping with CalendarFirstDayOfWeek variants (lines 280-298)
        let dow_tue = parse_calendar_with_pattern(
            "2026-10-08 e3",
            "yyyy-MM-dd 'e'e",
            DfdlSimpleType::Date,
            crate::schema::ir::CalendarCheckPolicy::Lax,
            crate::schema::ir::CalendarFirstDayOfWeek::Tuesday,
        );
        assert_eq!(dow_tue, Some("2026-10-08".into()));

        let dow_fri = parse_calendar_with_pattern(
            "2026-10-08 e7",
            "yyyy-MM-dd 'e'e",
            DfdlSimpleType::Date,
            crate::schema::ir::CalendarCheckPolicy::Lax,
            crate::schema::ir::CalendarFirstDayOfWeek::Friday,
        );
        assert_eq!(dow_fri, Some("2026-10-08".into()));

        // 8. Day of year field 'D' (lines 332-353)
        let res_doy = parse_calendar_with_pattern(
            "2026-281",
            "yyyy-DDD",
            DfdlSimpleType::Date,
            crate::schema::ir::CalendarCheckPolicy::Lax,
            crate::schema::ir::CalendarFirstDayOfWeek::Monday,
        );
        assert!(res_doy.is_some());

        // 9. 2-digit year >= 50 rolls into 1900s (line 328)
        let res_y50 = parse_calendar_with_pattern(
            "75-10-08",
            "yy-MM-dd",
            DfdlSimpleType::Date,
            crate::schema::ir::CalendarCheckPolicy::Strict,
            crate::schema::ir::CalendarFirstDayOfWeek::Monday,
        );
        assert_eq!(res_y50, Some("1975-10-08".into()));

        // 10. Month name matching (lines 360-364)
        let res_mname = parse_calendar_with_pattern(
            "2026-October-08",
            "yyyy-MMMM-dd",
            DfdlSimpleType::Date,
            crate::schema::ir::CalendarCheckPolicy::Strict,
            crate::schema::ir::CalendarFirstDayOfWeek::Monday,
        );
        assert_eq!(res_mname, Some("2026-10-08".into()));

        // 11. Timezone variations: Z, GMT, 2-digit, 4-digit (lines 673-720)
        assert_eq!(normalize_timezone_suffix("Z", crate::schema::ir::CalendarCheckPolicy::Strict), Some("Z".into()));
        assert_eq!(normalize_timezone_suffix("GMT", crate::schema::ir::CalendarCheckPolicy::Lax), Some("+00:00".into()));
        assert_eq!(normalize_timezone_suffix("+5", crate::schema::ir::CalendarCheckPolicy::Lax), Some("+05:00".into()));
        assert_eq!(normalize_timezone_suffix("+0530", crate::schema::ir::CalendarCheckPolicy::Lax), Some("+05:30".into()));

        // 12. days_in_month out-of-range returns 0 (line 32)
        assert_eq!(days_in_month(2024, 13), 0);
        assert_eq!(days_in_month(2024, 0), 0);

        // 13. CalendarFirstDayOfWeek for Wednesday, Thursday, Saturday (2024-01-15 is Monday)
        let res_wed = parse_calendar_with_pattern(
            "2024-01-15 6",
            "yyyy-MM-dd e",
            DfdlSimpleType::Date,
            crate::schema::ir::CalendarCheckPolicy::Strict,
            crate::schema::ir::CalendarFirstDayOfWeek::Wednesday,
        );
        assert!(res_wed.is_some());
        // Mismatched day-of-week fails in strict mode (2024-01-15 is Monday, not Wednesday's 3rd day Friday)
        assert!(parse_calendar_with_pattern(
            "2024-01-15 3",
            "yyyy-MM-dd e",
            DfdlSimpleType::Date,
            crate::schema::ir::CalendarCheckPolicy::Strict,
            crate::schema::ir::CalendarFirstDayOfWeek::Wednesday,
        ).is_none());

        let res_thu = parse_calendar_with_pattern(
            "2024-01-15 5",
            "yyyy-MM-dd e",
            DfdlSimpleType::Date,
            crate::schema::ir::CalendarCheckPolicy::Strict,
            crate::schema::ir::CalendarFirstDayOfWeek::Thursday,
        );
        assert!(res_thu.is_some());

        let res_sat = parse_calendar_with_pattern(
            "2024-01-15 3",
            "yyyy-MM-dd e",
            DfdlSimpleType::Date,
            crate::schema::ir::CalendarCheckPolicy::Strict,
            crate::schema::ir::CalendarFirstDayOfWeek::Saturday,
        );
        assert!(res_sat.is_some());

        // 14. Pattern without separators between year and month (line 317)
        let res_ymd = parse_calendar_with_pattern(
            "20240115",
            "yyyyMMdd",
            DfdlSimpleType::Date,
            crate::schema::ir::CalendarCheckPolicy::Strict,
            crate::schema::ir::CalendarFirstDayOfWeek::Monday,
        );
        assert_eq!(res_ymd, Some("2024-01-15".into()));

        // 15. Negative zero timezone offset rejection (line 554)
        let res_neg_zero = parse_calendar_with_pattern(
            "2024-01-15T12:00:00-00:00",
            "yyyy-MM-dd'T'HH:mm:ssZ",
            DfdlSimpleType::DateTime,
            crate::schema::ir::CalendarCheckPolicy::Strict,
            crate::schema::ir::CalendarFirstDayOfWeek::Monday,
        );
        assert!(res_neg_zero.is_none());

        // 16. GMT with positive offset (lines 543-547)
        let res_gmt_offset = parse_calendar_with_pattern(
            "2024-01-15T12:00:00GMT+02:00",
            "yyyy-MM-dd'T'HH:mm:ssz",
            DfdlSimpleType::DateTime,
            crate::schema::ir::CalendarCheckPolicy::Strict,
            crate::schema::ir::CalendarFirstDayOfWeek::Monday,
        );
        assert!(res_gmt_offset.is_some());

        // 17. Era G matching AD (lines 521-523)
        let res_era_ad = parse_calendar_with_pattern(
            "2024-01-15 AD",
            "yyyy-MM-dd G",
            DfdlSimpleType::Date,
            crate::schema::ir::CalendarCheckPolicy::Strict,
            crate::schema::ir::CalendarFirstDayOfWeek::Monday,
        );
        assert!(res_era_ad.is_some());

        // 18. Escaped quote in pattern: '' (lines 224-228)
        let res_quote = parse_calendar_with_pattern(
            "2024'01'15",
            "yyyy''MM''dd",
            DfdlSimpleType::Date,
            crate::schema::ir::CalendarCheckPolicy::Strict,
            crate::schema::ir::CalendarFirstDayOfWeek::Monday,
        );
        assert_eq!(res_quote, Some("2024-01-15".into()));

        // 19. Week/day patterns w, W, F, g (lines 248-260)
        let res_w = parse_calendar_with_pattern(
            "2024-03-15",
            "yyyy-ww-dd",
            DfdlSimpleType::Date,
            crate::schema::ir::CalendarCheckPolicy::Lax,
            crate::schema::ir::CalendarFirstDayOfWeek::Monday,
        );
        assert!(res_w.is_some());

        // 20. Pattern with day of week E and eee (lines 268-272, 405-414)
        let res_e = parse_calendar_with_pattern(
            "Monday, 2024-01-15",
            "eee, yyyy-MM-dd",
            DfdlSimpleType::Date,
            crate::schema::ir::CalendarCheckPolicy::Lax,
            crate::schema::ir::CalendarFirstDayOfWeek::Monday,
        );
        assert!(res_e.is_some());

        let res_e_cap = parse_calendar_with_pattern(
            "Mon, 2024-01-15",
            "EEE, yyyy-MM-dd",
            DfdlSimpleType::Date,
            crate::schema::ir::CalendarCheckPolicy::Lax,
            crate::schema::ir::CalendarFirstDayOfWeek::Monday,
        );
        assert!(res_e_cap.is_some());

        // 21. Quoted literal with 'literal' (lines 231-247)
        let res_lit = parse_calendar_with_pattern(
            "2024T12H30M00",
            "yyyy'T'HH'H'mm'M'ss",
            DfdlSimpleType::DateTime,
            crate::schema::ir::CalendarCheckPolicy::Strict,
            crate::schema::ir::CalendarFirstDayOfWeek::Monday,
        );
        assert!(res_lit.is_some());
    }

    #[test]
    fn test_calendar_bce_roundtrip_and_overflow_rejection() {
        for &year in &[0i64, -1, -4, -100, -400, 1, 2000, 2024] {
            for &(m, d) in &[(1usize, 1i64), (2, 28), (12, 31)] {
                let days = ymd_to_days(year, m, d);
                assert_eq!(days_to_ymd(days), (year, m, d), "roundtrip failed for ({}, {}, {})", year, m, d);
            }
            if is_leap_year(year) {
                let leap_day = ymd_to_days(year, 2, 29);
                assert_eq!(days_to_ymd(leap_day), (year, 2, 29), "leap roundtrip failed for {}", year);
            }
        }
        assert_eq!(days_before_year(1), 0);
        assert_eq!(days_before_year(0), -366);

        // Huge year triggers checked overflow error rather than arithmetic panic
        let overflow = parse_xs_date_time_wall_ms("9999999999999999-01-01T00:00:00Z");
        assert!(overflow.is_err());
    }

    #[test]
    fn test_submillisecond_fractional_digits_with_sss_pattern() {
        let res = parse_calendar_with_pattern(
            "2003-08-24T05:14:15.000003-07:00",
            "yyyy-MM-dd'T'HH:mm:ss.SSSXXX",
            DfdlSimpleType::DateTime,
            crate::schema::ir::CalendarCheckPolicy::Strict,
            crate::schema::ir::CalendarFirstDayOfWeek::Sunday,
        );
        assert_eq!(res.as_deref(), Some("2003-08-24T05:14:15-07:00"));
    }

    #[test]
    fn test_wave_pu4b_calendar_symbols_strict_and_properties() {
        use crate::schema::ir::{CalendarCheckPolicy, CalendarFirstDayOfWeek, TextTrimKind};

        // P1-36: L/LLLL, O/OOOO, S + adjacent digit field, Y week-year boundary, x 1-char & Z rejection, ZZZZZ, VV, negative u.
        assert_eq!(format_calendar_with_pattern("2023-03-15", "LLLL", Some("ru"), None).unwrap(), "март");
        assert_eq!(format_calendar_with_pattern("2023-03-15", "MMMM", Some("ru"), None).unwrap(), "марта");
        assert_eq!(
            parse_calendar_with_pattern("15 март 2023", "dd LLLL yyyy", DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).as_deref(),
            Some("2023-03-15")
        );
        assert_eq!(format_calendar_with_pattern("10:00:00-05:30", "HH:mm O OOOO", None, None).unwrap(), "10:00 GMT-5:30 GMT-05:30");
        assert_eq!(format_calendar_with_pattern("10:00:00+00:00", "HH:mm ZZZZZ VV", None, Some("America/New_York")).unwrap(), "10:00 Z Etc/GMT");
        assert_eq!(format_calendar_with_pattern("10:00:00-05:00", "HH:mm XXXXX VV", None, Some("America/New_York")).unwrap(), "10:00 -05:00 America/New_York");
        assert_eq!(format_calendar_with_pattern("10:00:00-05:30", "HH:mm x xxxx XXXXX", None, None).unwrap(), "10:00 -0530 -0530 -05:30");
        assert!(parse_calendar_with_pattern("10:00 Z", "HH:mm x", DfdlSimpleType::Time, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_none());
        assert_eq!(
            parse_calendar_with_pattern("08:30:15.1252024", "HH:mm:ss.SSSyyyy", DfdlSimpleType::DateTime, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).as_deref(),
            Some("2024-01-01T08:30:15.125000")
        );
        assert_eq!(format_calendar_with_pattern("2020-12-31", "YYYY-ww", None, None).unwrap(), "2021-01");
        assert_eq!(format_calendar_with_pattern("-0044-03-15", "uuuu-MM-dd", None, None).unwrap(), "-0044-03-15");
        assert_eq!(
            parse_calendar_with_pattern("-0044-03-15", "uuuu-MM-dd", DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).as_deref(),
            Some("-0044-03-15")
        );

        // P1-37: strict D=366 non-leap rejected, invalid e/c rejected, textTrimKind="none" ws rejected, implicit strict digits, 24:00:00 accepted.
        assert!(parse_calendar_with_pattern("2023-366", "yyyy-DDD", DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_none());
        assert!(parse_calendar_with_pattern("2023-01-01 8", "yyyy-MM-dd e", DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_none());
        assert!(parse_calendar_from_text(" 2023-05-15", None, None, TextTrimKind::None, DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_err());
        assert!(parse_calendar_from_text("2023-5-15", None, None, TextTrimKind::None, DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_err());
        assert!(parse_calendar_from_text("12:30", None, None, TextTrimKind::None, DfdlSimpleType::Time, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_err());
        assert_eq!(
            parse_calendar_from_text("1999-12-31T24:00:00-05:00", None, None, TextTrimKind::None, DfdlSimpleType::DateTime, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).unwrap(),
            "2000-01-01T00:00:00-05:00"
        );

        // P1-38: calendarObserveDST, localized parse + G/a format, zoneless TZ unparse error.
        assert_eq!(
            format_calendar_with_pattern_opts("2023-07-15T12:00:00", "yyyy-MM-dd HH:mm XXX", None, Some("America/New_York"), CalendarFirstDayOfWeek::Sunday, 1, true).unwrap(),
            "2023-07-15 12:00 -04:00"
        );
        assert_eq!(
            format_calendar_with_pattern_opts("2023-07-15T12:00:00", "yyyy-MM-dd HH:mm XXX", None, Some("America/New_York"), CalendarFirstDayOfWeek::Sunday, 1, false).unwrap(),
            "2023-07-15 12:00 -05:00"
        );
        assert_eq!(format_calendar_with_pattern("2023-03-15T14:00:00", "G a", Some("de"), None).unwrap(), "n. Chr. PM");
        assert_eq!(
            parse_calendar_from_text_with_opts(
                "n. Chr. nachm.",
                Some("G a"),
                None,
                TextTrimKind::None,
                DfdlSimpleType::DateTime,
                CalendarCheckPolicy::Strict,
                CalendarFirstDayOfWeek::Sunday,
                CalendarParseOpts {
                    calendar_language: Some("de"),
                    ..Default::default()
                },
            )
            .unwrap(),
            "1970-01-01T12:00:00"
        );
        // Generic IANA TZDB: half-hour DST, negative DST, 45-min offset, Southern hemisphere.
        assert_eq!(
            format_calendar_with_pattern_opts("2023-01-15T12:00:00", "yyyy-MM-dd HH:mm XXX", None, Some("Australia/Lord_Howe"), CalendarFirstDayOfWeek::Sunday, 1, true).unwrap(),
            "2023-01-15 12:00 +11:00"
        );
        assert_eq!(
            format_calendar_with_pattern_opts("2023-07-15T12:00:00", "yyyy-MM-dd HH:mm XXX", None, Some("Europe/Dublin"), CalendarFirstDayOfWeek::Sunday, 1, true).unwrap(),
            "2023-07-15 12:00 +01:00"
        );
        assert_eq!(
            format_calendar_with_pattern_opts("2023-07-15T12:00:00", "yyyy-MM-dd HH:mm XXX", None, Some("Asia/Kathmandu"), CalendarFirstDayOfWeek::Sunday, 1, true).unwrap(),
            "2023-07-15 12:00 +05:45"
        );
        assert_eq!(
            format_calendar_with_pattern_opts("2023-01-15T12:00:00", "yyyy-MM-dd HH:mm XXX", None, Some("America/Santiago"), CalendarFirstDayOfWeek::Sunday, 1, true).unwrap(),
            "2023-01-15 12:00 -03:00"
        );
        assert!(format_calendar_with_pattern("2023-03-15T14:00:00", "yyyy-MM-dd XXX", None, None).is_err());

        // P2-16: binary calendar pattern validation SDE.
        assert!(crate::expr::properties::validate_binary_calendar_pattern("yyyy-MM-dd", DfdlSimpleType::Date, "bcd").is_err());
        assert!(crate::expr::properties::validate_binary_calendar_pattern("eMyy", DfdlSimpleType::Date, "bcd").is_ok());

        // Gate-4 TDML regression checks: multi-word TZ under Strict+Trim::None & trailing ws rejection.
        assert!(parse_calendar_from_text("08:43.Eastern Standard Time", Some("hh:mm.zzzz"), None, TextTrimKind::None, DfdlSimpleType::Time, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Sunday).is_ok());
        assert!(parse_calendar_from_text("04:09:23 ", Some("hh:mm:ss"), None, TextTrimKind::None, DfdlSimpleType::Time, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Sunday).is_err());

        // Wave PU10 tests: P0-24, P1-44, P1-45, P1-48, P1-49, P1-52, P2-31
        // P0-24: parse_tz_offset_minutes("") is None; empty calendarTimeZone does not fabricate UTC on zoneless value
        assert_eq!(parse_tz_offset_minutes(""), None);
        assert!(format_calendar_with_pattern("2023-07-15T12:00:00", "yyyy-MM-dd HH:mm XXX", None, Some("")).is_err());

        // P1-44: calendarCenturyStart=0 maps "25" -> 2025 while cs=20 maps "45" -> 1945
        let opts_cs0 = CalendarParseOpts {
            century_start: 0,
            ..Default::default()
        };
        assert_eq!(
            parse_calendar_from_text_with_opts("25-05-01", Some("yy-MM-dd"), None, TextTrimKind::None, DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Sunday, opts_cs0).unwrap(),
            "2025-05-01"
        );
        let opts_cs20 = CalendarParseOpts {
            century_start: 20,
            ..Default::default()
        };
        assert_eq!(
            parse_calendar_from_text_with_opts("45-05-01", Some("yy-MM-dd"), None, TextTrimKind::None, DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Sunday, opts_cs20).unwrap(),
            "1945-05-01"
        );

        // P1-45: locale isolation & French weekdays/months
        assert_eq!(format_calendar_with_pattern("2023-10-09", "EEEE d MMM yyyy", Some("fr"), None).unwrap(), "lundi 9 oct. 2023");
        let opts_fr = CalendarParseOpts {
            calendar_language: Some("fr"),
            ..Default::default()
        };
        assert_eq!(
            parse_calendar_from_text_with_opts("lundi 9 oct. 2023", Some("EEEE d MMM yyyy"), None, TextTrimKind::None, DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday, opts_fr).unwrap(),
            "2023-10-09"
        );
        let opts_en = CalendarParseOpts {
            calendar_language: Some("en"),
            ..Default::default()
        };
        assert!(parse_calendar_from_text_with_opts("09 März 2023", Some("dd MMMM yyyy"), None, TextTrimKind::None, DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday, opts_en).is_err());

        // P1-48: strict bounds for w/W/F, D vs M/d, X/x/O/Z TZ formats, and mid-pattern multi-word TZ
        assert!(parse_calendar_with_pattern("2022-53-1", "yyyy-ww-e", DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_none());
        assert!(parse_calendar_with_pattern("2023-54-1", "yyyy-ww-e", DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_none());
        assert!(parse_calendar_with_pattern("2023-02-5-1", "yyyy-MM-F-e", DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_none());
        assert!(parse_calendar_with_pattern("2023-01-10 040", "yyyy-MM-dd DDD", DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_none());
        assert!(parse_calendar_with_pattern("10:00 +05:00", "HH:mm XX", DfdlSimpleType::Time, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_none());
        assert!(parse_calendar_with_pattern("10:00 EST", "HH:mm O", DfdlSimpleType::Time, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_none());
        assert!(parse_calendar_with_pattern("10:00 EST", "HH:mm Z", DfdlSimpleType::Time, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_none());
        assert_eq!(
            parse_calendar_with_pattern("10:00 Eastern Standard Time 2023", "HH:mm zzzz yyyy", DfdlSimpleType::DateTime, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Sunday).as_deref(),
            Some("2023-01-01T10:00:00-05:00")
        );

        // P1-49: literal leading whitespace pattern respects extra spaces
        assert_eq!(
            parse_calendar_from_text(" 2023-05-01", Some(" yyyy-MM-dd"), None, TextTrimKind::None, DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Sunday).unwrap(),
            "2023-05-01"
        );
        assert!(parse_calendar_from_text("  2023-05-01", Some(" yyyy-MM-dd"), None, TextTrimKind::None, DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Sunday).is_err());

        // P1-52: 24:00:00 normalization on format
        assert_eq!(
            format_calendar_with_pattern("1999-12-31T24:00:00", "yyyy-MM-dd HH:mm:ss", None, None).unwrap(),
            "2000-01-01 00:00:00"
        );

        // P2-31: ICU Julian Day 'g' and wide era 'GGGG'
        assert_eq!(format_calendar_with_pattern("1970-01-01", "g", None, None).unwrap(), "2440588");
        assert_eq!(
            parse_calendar_with_pattern("2440588", "g", DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).as_deref(),
            Some("1970-01-01")
        );
        assert_eq!(format_calendar_with_pattern("2023-05-01", "GGGG", Some("en"), None).unwrap(), "Anno Domini");
        assert_eq!(
            parse_calendar_with_pattern("Before Christ 0044-03-15", "GGGG yyyy-MM-dd", DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).as_deref(),
            Some("-0043-03-15")
        );
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn test_wave_pu16_calendars() {
        use crate::schema::ir::{CalendarCheckPolicy, CalendarFirstDayOfWeek, TextTrimKind};

        // P1-34: implicit xs:dateTime rejects timezone before 'T'.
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

        // P1-35: ICU quarter Q/q and milliseconds-in-day A (format & parse).
        assert_eq!(format_calendar_with_pattern("2024-08-15", "yyyy-'Q'Q", None, None).unwrap(), "2024-Q3");
        assert_eq!(format_calendar_with_pattern("2024-08-15", "QQQ QQQQ", None, None).unwrap(), "Q3 3rd quarter");
        assert_eq!(
            parse_calendar_with_pattern("2024-Q3", "yyyy-QQQ", DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).as_deref(),
            Some("2024-07-01")
        );
        assert!(parse_calendar_with_pattern("2024-08-15 Q1", "yyyy-MM-dd QQQ", DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_none());
        assert_eq!(format_calendar_with_pattern("01:00:00", "A", None, None).unwrap(), "3600000");
        assert_eq!(
            parse_calendar_with_pattern("3600000", "A", DfdlSimpleType::Time, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).as_deref(),
            Some("01:00:00")
        );

        // P1-36: strict w/W/F with d present & year 0 with Era G (while preserving k=0 for timeFormatting7).
        assert!(parse_calendar_with_pattern("2024-01-01 W99", "yyyy-MM-dd 'W'ww", DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_none());
        assert!(parse_calendar_with_pattern("BC 0000-01-01", "G yyyy-MM-dd", DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_none());
        assert_eq!(
            parse_calendar_with_pattern("00:30:00", "kk:mm:ss", DfdlSimpleType::Time, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Sunday).as_deref(),
            Some("00:30:00")
        );

        // P1-37: bounded TZ prefix consumption for adjacent digits/colons.
        assert_eq!(
            parse_calendar_with_pattern("+053020240115", "XXyyyyMMdd", DfdlSimpleType::DateTime, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).as_deref(),
            Some("2024-01-15T00:00:00+05:30")
        );
        assert_eq!(
            parse_calendar_with_pattern("+05:30:2024-01-15", "XXX:yyyy-MM-dd", DfdlSimpleType::DateTime, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).as_deref(),
            Some("2024-01-15T00:00:00+05:30")
        );

        // P1-38: reject double-signed offsets & non-XSD strict implicit offsets.
        assert!(normalize_timezone_suffix("++5:00", CalendarCheckPolicy::Lax).is_none());
        assert!(normalize_timezone_suffix("-+5", CalendarCheckPolicy::Lax).is_none());
        assert!(normalize_timezone_suffix("+05:+0", CalendarCheckPolicy::Lax).is_none());
        assert!(parse_tz_offset_minutes("+05:+0").is_none());
        assert!(parse_calendar_from_text("12:00:00z", None, None, TextTrimKind::None, DfdlSimpleType::Time, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_err());

        // P1-39: negative proleptic 'y' without G & separate 'Y' week-year.
        assert_eq!(
            parse_calendar_with_pattern("-2012-01-01", "yyyy-MM-dd", DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).as_deref(),
            Some("-2012-01-01")
        );
        assert_eq!(
            parse_calendar_with_pattern("2024-12-30 W2025-01", "yyyy-MM-dd 'W'YYYY-ww", DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).as_deref(),
            Some("2024-12-30")
        );

        // P1-40: trim configured pad char before whitespace, reject outer ws in strict padChar.
        assert!(parse_calendar_from_text("  **2024-01-15  ", Some("yyyy-MM-dd"), Some("*"), TextTrimKind::PadChar, DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_err());
        assert_eq!(
            parse_calendar_from_text("**2024-01-15**", Some("yyyy-MM-dd"), Some("*"), TextTrimKind::PadChar, DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).unwrap(),
            "2024-01-15"
        );

        // P2-18: frac_all_zero check in epoch 24:00:00.
        assert!(parse_xs_date_time_wall_ms("2020-01-01T24:00:00.0005Z").is_err());
        assert!(parse_xs_date_time_wall_ms("2020-01-01T24:00:00.0000Z").is_ok());

        // P2-21: Europe/Zurich supported; strict Z/ZZZ/z rejected for invalid widths.
        assert_eq!(parse_tz_offset_minutes("Europe/Zurich"), Some(60));
        assert!(parse_calendar_with_pattern("10:00 Z", "HH:mm ZZZ", DfdlSimpleType::Time, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_none());
        assert!(parse_calendar_with_pattern("10:00 +05:00", "HH:mm z", DfdlSimpleType::Time, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_none());
    }

    /// Regression tests for Wave PU22 (Domain 5 calendars: u+G, yy ASCII digits, a+A, Y+w, underscore locale, DST/TZ SDE, strict TZ tokens, negative yy).
    #[test]
    #[allow(clippy::unwrap_used, clippy::panic)]
    fn test_wave_pu22_domain5_calendars() {
        use crate::error::DFDLErrorKind;
        use crate::kernel::parser::calendar::parse::parse_calendar_with_pattern_opts;
        use crate::schema::ir::{CalendarCheckPolicy, CalendarFirstDayOfWeek, TextTrimKind};

        // P1-34: Extended year 'u' combined with era 'G' in strict and lax modes.
        for pol in [CalendarCheckPolicy::Strict, CalendarCheckPolicy::Lax] {
            assert_eq!(
                parse_calendar_with_pattern("-0004-01-01 BC", "uuuu-MM-dd G", DfdlSimpleType::Date, pol, CalendarFirstDayOfWeek::Monday).as_deref(),
                Some("-0004-01-01")
            );
        }
        assert!(parse_calendar_with_pattern("-0004-01-01 AD", "uuuu-MM-dd G", DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_none());

        // P1-35: yy and abutting numeric year fields require ASCII digits (no leading +/-).
        assert!(parse_calendar_with_pattern("-5-01-01", "yy-MM-dd", DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_none());
        assert!(parse_calendar_with_pattern("+1230101", "yyyyMMdd", DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_none());

        // P1-36: 12-hour AM/PM resolves before strict 'A' ms-in-day check.
        assert_eq!(
            parse_calendar_with_pattern("02:00:00 PM 50400000", "hh:mm:ss a A", DfdlSimpleType::Time, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).as_deref(),
            Some("14:00:00")
        );
        assert!(parse_calendar_with_pattern("02:00:00 AM 50400000", "hh:mm:ss a A", DfdlSimpleType::Time, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_none());

        // P1-37: Week-year 'Y' with 'G' BC and dual yyyy+YYYY+w resolution.
        assert!(
            parse_calendar_with_pattern("0001-W01-1 BC", "YYYY-'W'ww-e G", DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday)
                .is_some()
        );
        let wy_opts = CalendarParseOpts {
            days_in_first_week: 4,
            ..Default::default()
        };
        for pol in [CalendarCheckPolicy::Strict, CalendarCheckPolicy::Lax] {
            assert_eq!(
                parse_calendar_with_pattern_opts("2019-2020-W01-1", "yyyy-YYYY-'W'ww-e", DfdlSimpleType::Date, pol, CalendarFirstDayOfWeek::Monday, wy_opts).as_deref(),
                Some("2019-12-30")
            );
        }

        // P1-38: calendarLanguage underscore separator and 1/4-8 letter subtags.
        for ok_lang in ["en_US", "fr_CA", "root", "a-b"] {
            assert!(validate_calendar_language_syntax(ok_lang).is_ok(), "'{}' must be valid", ok_lang);
        }
        assert_eq!(
            format_calendar_with_pattern("2024-03-15", "MMMM dd, yyyy", Some("de_DE"), None).unwrap(),
            "März 15, 2024"
        );

        // P2-10: Invalid calendarTimeZone raises SchemaDefinition under explicit pattern + DST hour/pre-2007/NZ rules.
        let bad_tz_opts = CalendarParseOpts {
            default_tz: Some("Invalid/Zone"),
            ..Default::default()
        };
        let tz_err = parse_calendar_from_text_with_opts(
            "2023-05-01",
            Some("yyyy-MM-dd"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Monday,
            bad_tz_opts,
        )
        .unwrap_err();
        assert_eq!(tz_err.kind, DFDLErrorKind::SchemaDefinition);

        assert_eq!(
            format_calendar_with_pattern_opts("2023-03-12T01:30:00", "yyyy-MM-dd'T'HH:mm:ssXXX", None, Some("America/New_York"), CalendarFirstDayOfWeek::Sunday, 1, true).unwrap(),
            "2023-03-12T01:30:00-05:00"
        );
        assert_eq!(
            format_calendar_with_pattern_opts("2023-03-12T03:00:00", "yyyy-MM-dd'T'HH:mm:ssXXX", None, Some("America/New_York"), CalendarFirstDayOfWeek::Sunday, 1, true).unwrap(),
            "2023-03-12T03:00:00-04:00"
        );
        assert_eq!(
            format_calendar_with_pattern_opts("2005-03-20T12:00:00", "yyyy-MM-dd'T'HH:mm:ssXXX", None, Some("America/New_York"), CalendarFirstDayOfWeek::Sunday, 1, true).unwrap(),
            "2005-03-20T12:00:00-05:00"
        );
        assert_eq!(
            format_calendar_with_pattern_opts("2023-01-15T12:00:00", "yyyy-MM-dd'T'HH:mm:ssXXX", None, Some("Pacific/Auckland"), CalendarFirstDayOfWeek::Sunday, 1, true).unwrap(),
            "2023-01-15T12:00:00+13:00"
        );

        // P2-11: Strict TZ token validation for VV, v, OOOO, ZZZZ, z.
        assert!(parse_calendar_with_pattern("2023-05-01T12:00:00 +05", "yyyy-MM-dd'T'HH:mm:ss VV", DfdlSimpleType::DateTime, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_none());
        assert!(parse_calendar_with_pattern("2023-05-01T12:00:00 America/New_York", "yyyy-MM-dd'T'HH:mm:ss VV", DfdlSimpleType::DateTime, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_some());
        assert!(parse_calendar_with_pattern("2023-05-01T12:00:00 +05", "yyyy-MM-dd'T'HH:mm:ss v", DfdlSimpleType::DateTime, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_none());
        assert!(parse_calendar_with_pattern("2023-05-01T12:00:00 PT", "yyyy-MM-dd'T'HH:mm:ss v", DfdlSimpleType::DateTime, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_some());
        assert!(parse_calendar_with_pattern("2023-05-01T12:00:00 utc-0500", "yyyy-MM-dd'T'HH:mm:ss ZZZZ", DfdlSimpleType::DateTime, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_none());
        assert!(parse_calendar_with_pattern("2023-05-01T12:00:00 GMT-05:00", "yyyy-MM-dd'T'HH:mm:ss OOOO", DfdlSimpleType::DateTime, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_some());
        assert!(parse_calendar_with_pattern("2023-05-01T12:00:00 America/New_York", "yyyy-MM-dd'T'HH:mm:ss z", DfdlSimpleType::DateTime, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_none());
        assert!(parse_calendar_with_pattern("2023-05-01T12:00:00 EST", "yyyy-MM-dd'T'HH:mm:ss z", DfdlSimpleType::DateTime, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_some());

        // P2-12: Negative year formatting with 2-digit 'yy'/'YY' uses magnitude (not rem_euclid(100)).
        assert_eq!(format_calendar_with_pattern("-0004-01-01", "yy-MM-dd", None, None).unwrap(), "04-01-01");
        let wy_neg = format_calendar_with_pattern("-0004-06-15", "YY-'W'ww", None, None).unwrap();
        assert!(wy_neg.starts_with("04-W"), "expected 04-W..., got {}", wy_neg);
    }

    #[test]
    fn test_wave_pu28_domain5_calendars() {
        use crate::error::DFDLErrorKind;
        use crate::schema::ir::{CalendarCheckPolicy, CalendarFirstDayOfWeek, TextTrimKind};

        // P1-29: Syntax and simple-type compatibility validation for calendarPattern.
        assert_eq!(
            format_calendar_with_pattern("2024-01-02", "yyyy-MM-ddTHH:mm:ss", None, None)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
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

        // P1-30: Invalid calendarTimeZone raises SDE on both implicit parse and format.
        let bad_tz_opts = CalendarParseOpts {
            default_tz: Some("Invalid/Zone"),
            ..Default::default()
        };
        assert_eq!(
            parse_calendar_from_text_with_opts(
                "2023-05-01T12:00:00Z",
                None,
                None,
                TextTrimKind::None,
                DfdlSimpleType::DateTime,
                CalendarCheckPolicy::Strict,
                CalendarFirstDayOfWeek::Sunday,
                bad_tz_opts,
            )
            .unwrap_err()
            .kind,
            DFDLErrorKind::SchemaDefinition
        );
        assert_eq!(
            format_calendar_with_pattern("2023-05-01", "yyyy-MM-dd", None, Some("Invalid/Zone"))
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );

        // P1-31: BCE week-year 'Y' with era 'G' uses (1 - wy) conversion and round-trips strictly.
        let bce_w = format_calendar_with_pattern("-0043-06-15", "YYYY-'W'ww-e G", Some("en"), None).unwrap();
        assert_eq!(bce_w, "0044-W24-7 BC");
        assert!(parse_calendar_with_pattern(
            &bce_w,
            "YYYY-'W'ww-e G",
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
        )
        .is_some());

        // P2-14: Implicit xs:dateTime parse and 'VV' formatting use parsed hour across DST transition.
        let ny_opts = CalendarParseOpts {
            default_tz: Some("America/New_York"),
            calendar_observe_dst: true,
            ..Default::default()
        };
        assert_eq!(
            parse_calendar_from_text_with_opts(
                "2023-03-12T01:30:00",
                None,
                None,
                TextTrimKind::None,
                DfdlSimpleType::DateTime,
                CalendarCheckPolicy::Lax,
                CalendarFirstDayOfWeek::Sunday,
                ny_opts,
            )
            .unwrap(),
            "2023-03-12T01:30:00-05:00"
        );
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

        // P2-15: Adjacent 'e' and 'c' runs are parsed separately matching formatting.
        let formatted_ec = format_calendar_with_pattern("2024-01-15", "yyyy-MM-dd eec", None, None).unwrap();
        assert_eq!(formatted_ec, "2024-01-15 022");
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

    #[test]
    fn test_wave_pu34_domain5_calendars() {
        use crate::error::DFDLErrorKind;
        use crate::schema::ir::{CalendarCheckPolicy, CalendarFirstDayOfWeek, TextTrimKind};
        // P1-23: calendarCheckPolicy="lax" must still match literal punctuation & escaped quotes ''.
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

        // P1-24: calendarCheckPolicy="lax" rejects missing E/e/c/G/S pattern fields.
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

        // P2-13: Implicit xs:time / xs:dateTime in lax rejects extra ':' / '.' and strips trailing fractional zeros.
        let lax_opts = CalendarParseOpts::default();
        assert!(parse_calendar_from_text_with_opts(
            "12:34:56:78",
            None,
            None,
            TextTrimKind::None,
            DfdlSimpleType::Time,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
            lax_opts,
        )
        .is_err());
        assert!(parse_calendar_from_text_with_opts(
            "12:34:56.12.34",
            None,
            None,
            TextTrimKind::None,
            DfdlSimpleType::Time,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
            lax_opts,
        )
        .is_err());
        assert_eq!(
            parse_calendar_from_text_with_opts(
                "12:34:56.500",
                None,
                None,
                TextTrimKind::None,
                DfdlSimpleType::Time,
                CalendarCheckPolicy::Lax,
                CalendarFirstDayOfWeek::Sunday,
                lax_opts,
            )
            .unwrap(),
            "12:34:56.5"
        );
        assert_eq!(
            parse_calendar_from_text_with_opts(
                "2024-05-01T12:34:56.000Z",
                None,
                None,
                TextTrimKind::None,
                DfdlSimpleType::DateTime,
                CalendarCheckPolicy::Lax,
                CalendarFirstDayOfWeek::Sunday,
                lax_opts,
            )
            .unwrap(),
            "2024-05-01T12:34:56Z"
        );

        // P2-14: Narrow (count==5) and 2-letter short weekday (count==6) format & parse.
        let narrow = format_calendar_with_pattern(
            "2024-03-11",
            "MMMMM dd yyyy EEEEE EEEEEE GGGGG",
            Some("en"),
            None,
        )
        .unwrap();
        assert_eq!(narrow, "M 11 2024 M Mo A");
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

        // P2-15: Expanded IANA timezone validation and 01:00 UTC EU DST transition.
        assert!(validate_calendar_time_zone("Asia/Bangkok").is_ok());
        assert!(validate_calendar_time_zone("Africa/Nairobi").is_ok());
        // 2023-03-26 01:00 UTC is 03:00 local in Europe/Athens (UTC+2 -> UTC+3); 02:30 local is still +02:00!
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

        // P2-17: validate_binary_calendar_pattern rejects 'r' and enforces date/time symbol rules.
        use crate::expr::properties::resolution::calendar::validate_binary_calendar_pattern;
        assert_eq!(
            validate_binary_calendar_pattern("rrrrMMdd", DfdlSimpleType::Date, "bcd")
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
        assert_eq!(
            validate_binary_calendar_pattern("yyyyHH", DfdlSimpleType::Date, "bcd")
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
        assert!(validate_binary_calendar_pattern("yyyyMMdd", DfdlSimpleType::Date, "bcd").is_ok());
    }

#[test]
#[allow(clippy::unwrap_used, clippy::panic)]
fn test_wave_pu40_domain5_calendars() {
    use crate::error::DFDLErrorKind;
    use crate::schema::ir::{CalendarCheckPolicy, CalendarFirstDayOfWeek, TextTrimKind};

    // 1. P1-28: US * Standard Time is fixed standard offset; US * Daylight Time is fixed DST offset.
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

    // 2. P1-29: Reject "UTCZ"/"GMTZ", "GMTfoo", 3-digit Etc/GMT, and invalid default_tz.
    assert_eq!(validate_calendar_time_zone("UTCZ").unwrap_err().kind, DFDLErrorKind::SchemaDefinition);
    assert_eq!(validate_calendar_time_zone("GMTZ").unwrap_err().kind, DFDLErrorKind::SchemaDefinition);
    assert_eq!(validate_calendar_time_zone("Etc/GMT+005").unwrap_err().kind, DFDLErrorKind::SchemaDefinition);
    assert!(validate_calendar_time_zone("Etc/GMT+5").is_ok());
    assert!(super::parse::normalize_calendar_tz("GMTfoo", CalendarCheckPolicy::Lax).is_none());
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2023-07-15",
            None,
            None,
            TextTrimKind::None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts {
                default_tz: Some("-00:00"),
                ..Default::default()
            },
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::SchemaDefinition
    );

    // 3. P1-27: format_calendar_with_pattern_opts validates date/time bounds while preserving 0000 and 24:00:00.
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

    // 4. P2-13: Strict TZ suffix whitespace rejection (both leading before TZ and trailing under strict_no_trim).
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2020-01-01 +00:00",
            None,
            None,
            TextTrimKind::Both,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts::default(),
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Parse
    );
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2020-01-01Z ",
            None,
            None,
            TextTrimKind::None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts::default(),
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Parse
    );
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "12:00:00 Z",
            None,
            None,
            TextTrimKind::None,
            DfdlSimpleType::Time,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts::default(),
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Parse
    );
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "12:00:00Z ",
            None,
            None,
            TextTrimKind::None,
            DfdlSimpleType::Time,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts::default(),
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Parse
    );
}

#[test]
fn test_wave_pu46_domain5_calendars() {
    use crate::error::DFDLErrorKind;
    use crate::schema::ir::{CalendarCheckPolicy, CalendarFirstDayOfWeek, TextTrimKind};

    // P1-22: Implicit xs:date day 00 rollover under Lax & -00:00 Lax vs Strict.
    let d_roll = parse_calendar_from_text_with_opts(
        "2024-03-00",
        None,
        None,
        TextTrimKind::None,
        DfdlSimpleType::Date,
        CalendarCheckPolicy::Lax,
        CalendarFirstDayOfWeek::Sunday,
        CalendarParseOpts::default(),
    )
    .unwrap();
    assert_eq!(d_roll, "2024-02-29");
    let d_neg00_lax = parse_calendar_from_text_with_opts(
        "2024-01-15-00:00",
        None,
        None,
        TextTrimKind::None,
        DfdlSimpleType::Date,
        CalendarCheckPolicy::Lax,
        CalendarFirstDayOfWeek::Sunday,
        CalendarParseOpts::default(),
    )
    .unwrap();
    assert_eq!(d_neg00_lax, "2024-01-15+00:00");
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2024-01-15-00:00",
            None,
            None,
            TextTrimKind::None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts::default(),
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Parse
    );

    // P1-23: Strict W out-of-range month (00/13) and month-spilling W=1 E dates rejected.
    let opts_d4 = CalendarParseOpts {
        days_in_first_week: 4,
        ..Default::default()
    };
    for bad in ["2024-13 W1 Mon", "2024-00 W1 Mon", "2024-02 W1 Mon"] {
        assert_eq!(
            parse_calendar_from_text_with_opts(
                bad,
                Some("yyyy-MM 'W'W E"),
                None,
                TextTrimKind::None,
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

    // P1-24: Strict checks w/W/F even when day is derived from D (no explicit 'd').
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2024-001 W99",
            Some("yyyy-DDD 'W'ww"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts::default(),
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Parse
    );
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2024-001 F9",
            Some("yyyy-DDD F"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts::default(),
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Parse
    );

    // P2-11: ICU 'K'/'h' + 'a' Lax rollover & 'a' before 'H'.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "12 PM",
            Some("K a"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::Time,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts::default(),
        )
        .unwrap(),
        "00:00:00" // 12+12=24 wraps to 00:00:00 in Time? Wait — let's check both Lax 'K a' & 'a HH'!
    );
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2024-01-01 12 PM",
            Some("yyyy-MM-dd K a"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::DateTime,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts::default(),
        )
        .unwrap(),
        "2024-01-02T00:00:00"
    );
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2024-01-01 13 PM",
            Some("yyyy-MM-dd h a"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::DateTime,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts::default(),
        )
        .unwrap(),
        "2024-01-02T01:00:00"
    );
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "AM 15:30",
            Some("a HH:mm"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::Time,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts::default(),
        )
        .unwrap(),
        "15:30:00"
    );

    // P2-12: Strict 'S' (.000) vs 'A' conflict detected.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "01:00:00.000 3600123",
            Some("HH:mm:ss.SSS A"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::Time,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts::default(),
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Parse
    );

    // P2-13: Implicit xs:dateTime under Lax rejects -HHMM before 'T'.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2024-01-15-0500T12:00:00",
            None,
            None,
            TextTrimKind::None,
            DfdlSimpleType::DateTime,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts::default(),
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Parse
    );

    // P2-14: America/Scoresbysund DST observation (2025: -01:00 summer vs -02:00 winter).
    let summer = parse_calendar_from_text_with_opts(
        "2025-07-01T12:00:00",
        Some("yyyy-MM-dd'T'HH:mm:ss"),
        None,
        TextTrimKind::None,
        DfdlSimpleType::DateTime,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Sunday,
        CalendarParseOpts {
            default_tz: Some("America/Scoresbysund"),
            calendar_observe_dst: true,
            ..Default::default()
        },
    )
    .unwrap();
    let winter = parse_calendar_from_text_with_opts(
        "2025-01-15T12:00:00",
        Some("yyyy-MM-dd'T'HH:mm:ss"),
        None,
        TextTrimKind::None,
        DfdlSimpleType::DateTime,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Sunday,
        CalendarParseOpts {
            default_tz: Some("America/Scoresbysund"),
            calendar_observe_dst: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(summer, "2025-07-01T12:00:00-01:00");
    assert_eq!(winter, "2025-01-15T12:00:00-02:00");
}

#[test]
fn test_wave1_p0_bce_leap_year_and_year_zero_roundtrip() {
    use crate::error::DFDLErrorKind;
    use crate::infoset::DfdlValue;
    use crate::kernel::unparser::element::validate_unparse_value;
    use crate::schema::ir::{CalendarCheckPolicy, CalendarFirstDayOfWeek, ResolvedProperties, TextTrimKind};

    let mut strict_props = ResolvedProperties::default();
    strict_props.calendar_mut().calendar_check_policy = CalendarCheckPolicy::Strict;

    // 1. 0005-02-29 BC -> -0004-02-29 strict parse + validation + format round-trip
    let d_5bc = parse_calendar_from_text_with_opts(
        "0005-02-29 BC",
        Some("yyyy-MM-dd G"),
        None,
        TextTrimKind::None,
        DfdlSimpleType::Date,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Sunday,
        CalendarParseOpts::default(),
    )
    .unwrap();
    assert_eq!(d_5bc, "-0004-02-29");
    assert!(validate_unparse_value(&DfdlValue::Date(d_5bc.clone()), &DfdlSimpleType::Date, &strict_props, None).is_ok());
    assert_eq!(
        format_calendar_with_pattern(&d_5bc, "yyyy-MM-dd G", None, None).unwrap(),
        "0005-02-29 BC"
    );

    // 2. 0001-01-01 BC -> 0000-01-01 strict parse + validation + format round-trip
    let d_1bc = parse_calendar_from_text_with_opts(
        "0001-01-01 BC",
        Some("yyyy-MM-dd G"),
        None,
        TextTrimKind::None,
        DfdlSimpleType::Date,
        CalendarCheckPolicy::Strict,
        CalendarFirstDayOfWeek::Sunday,
        CalendarParseOpts::default(),
    )
    .unwrap();
    assert_eq!(d_1bc, "0000-01-01");
    assert!(validate_unparse_value(&DfdlValue::Date(d_1bc.clone()), &DfdlSimpleType::Date, &strict_props, None).is_ok());
    assert_eq!(
        format_calendar_with_pattern(&d_1bc, "yyyy-MM-dd G", None, None).unwrap(),
        "0001-01-01 BC"
    );

    // 3. Invalid -0001-02-29 and -0000-01-01 rejected by iso.rs (allow_year_zero=true) & implicit xs:date parse
    assert!(super::iso::parse_xsd_date_str("-0001-02-29", true).is_none());
    assert!(super::iso::parse_xsd_date_str("-0000-01-01", true).is_none());
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "-0000-01-01",
            None,
            None,
            TextTrimKind::None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts::default(),
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Parse
    );
    // binaryCalendarEpoch (XSD 1.0) still rejects year 0000
    assert!(!super::iso::is_valid_xs_date_time_epoch("0000-01-01T00:00:00"));
}

#[test]
fn test_wave3_calendar_tz_quarter_and_strict_ws_fixes() {
    use crate::error::DFDLErrorKind;
    use crate::schema::ir::{CalendarCheckPolicy, CalendarFirstDayOfWeek, TextTrimKind};

    // P1-13: DST spring-forward gap rejection in Strict and accurate pre-gap resolution in Lax.
    assert_eq!(
        super::effective_tz_offset_minutes_at_hms(
            "Australia/Lord_Howe",
            2023,
            10,
            1,
            2,
            15,
            0,
            true,
            true,
        ),
        None
    );
    assert_eq!(
        super::effective_tz_offset_minutes_at_hms(
            "Australia/Lord_Howe",
            2023,
            10,
            1,
            1,
            59,
            59,
            true,
            true,
        ),
        Some(630)
    );
    assert_eq!(
        super::effective_tz_offset_minutes_at_hms(
            "Australia/Lord_Howe",
            2023,
            10,
            1,
            2,
            30,
            0,
            true,
            true,
        ),
        Some(660)
    );
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2023-03-26 02:30:00",
            Some("yyyy-MM-dd HH:mm:ss"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::DateTime,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts {
                default_tz: Some("Europe/Paris"),
                calendar_observe_dst: true,
                ..Default::default()
            },
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Parse
    );
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2023-03-26 02:30:00",
            Some("yyyy-MM-dd HH:mm:ss"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::DateTime,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts {
                default_tz: Some("Europe/Paris"),
                calendar_observe_dst: true,
                ..Default::default()
            },
        )
        .unwrap(),
        "2023-03-26T02:30:00+02:00"
    );
    // Negative-UTC zone also resolves symmetrically to post-gap EDT (-04:00) in Lax mode.
    assert_eq!(
        super::effective_tz_offset_minutes_at_hms(
            "America/New_York",
            2023,
            3,
            12,
            2,
            30,
            0,
            true,
            false,
        ),
        Some(-240)
    );

    // P1-14: Dateless xs:time uses modern non-DST offset (not 1970 UK BST +01:00);
    // Europe/Moscow observes mid-2014 base shift even when observe_dst=false.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "12:30:00",
            Some("HH:mm:ss"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::Time,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts {
                default_tz: Some("Europe/London"),
                calendar_observe_dst: true,
                ..Default::default()
            },
        )
        .unwrap(),
        "12:30:00+00:00"
    );
    assert_eq!(
        super::effective_tz_offset_minutes_at_hms(
            "Europe/Moscow",
            2014,
            5,
            15,
            12,
            0,
            0,
            false,
            false,
        ),
        Some(240)
    );
    assert_eq!(
        super::effective_tz_offset_minutes_at_hms(
            "Europe/Moscow",
            2014,
            11,
            15,
            12,
            0,
            0,
            false,
            false,
        ),
        Some(180)
    );
    assert_eq!(
        super::effective_tz_offset_minutes_at_hms(
            "Europe/Dublin",
            2023,
            7,
            15,
            12,
            0,
            0,
            false,
            false,
        ),
        Some(0)
    );

    // P1-15: IANA zone GMT0 resolves cleanly while GMTfoo stays invalid.
    assert_eq!(
        super::parse::normalize_calendar_tz("GMT0", CalendarCheckPolicy::Strict),
        Some("+00:00".into())
    );
    assert_eq!(
        super::parse::normalize_calendar_tz("GMTfoo", CalendarCheckPolicy::Lax),
        None
    );

    // P1-16: Quarter Q/q does not override D/w before checking quarter consistency.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2024 3 200",
            Some("yyyy Q D"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts::default(),
        )
        .unwrap(),
        "2024-07-18"
    );
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2024 1 200",
            Some("yyyy Q D"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts::default(),
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Parse
    );
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2024 3",
            Some("yyyy Q"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts::default(),
        )
        .unwrap(),
        "2024-07-01"
    );

    // P1-18 / TDML ICU4J parity: Strict check policy with textTrimKind="none" skips leading whitespace
    // before explicit calendar patterns (Aligned_Data.tdml::implicitAlignment*), while rejecting trailing whitespace.
    assert_eq!(
        parse_calendar_from_text_with_opts(
            " 2024-01-01",
            Some("yyyy-MM-dd"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts::default(),
        )
        .unwrap(),
        "2024-01-01"
    );
    assert_eq!(
        parse_calendar_from_text_with_opts(
            "2024-01-01 ",
            Some("yyyy-MM-dd"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Strict,
            CalendarFirstDayOfWeek::Sunday,
            CalendarParseOpts::default(),
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Parse
    );

    // P2-11: Formatting trims whitespace-padded calendar infoset values.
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

#[test]
fn test_bcd_hhmmss_fast_path_with_calendar_language() {
    use crate::error::DFDLErrorKind;
    use crate::expr::PropertyStore;
    use crate::io::{BitOrder, BitReader, ByteOrder, SliceByteSource};
    use crate::kernel::parser::ParserEngine;

    let build_props = |lang: &str| {
        let mut store = PropertyStore::new();
        store.set_property("binaryCalendarRep", "bcd").unwrap();
        store.set_property("calendarPatternKind", "explicit").unwrap();
        store.set_property("calendarPattern", "hhmmss").unwrap();
        store.set_property("calendarTimeZone", "UTC").unwrap();
        store.set_property("calendarLanguage", lang).unwrap();
        store.to_resolved_properties(None).unwrap()
    };

    let schema = crate::schema::semantic::SemanticSchema::default();
    let src = SliceByteSource::new(&[]);
    let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let mut parser = ParserEngine::new(&schema, &mut reader);

    // Valid "en" and "fr-FR" take the fast path and normalize 12 -> 00 for hhmmss.
    assert_eq!(
        parser
            .parse_calendar_from_digits("123456", &build_props("en"), DfdlSimpleType::Time)
            .unwrap(),
        "00:34:56"
    );
    assert_eq!(
        parser
            .parse_calendar_from_digits("091522", &build_props("fr-FR"), DfdlSimpleType::Time)
            .unwrap(),
        "09:15:22"
    );
    // Runtime override with invalid calendarLanguage must still raise SchemaDefinition.
    let ok_props = build_props("en");
    parser.dynamic_overrides.calendar_language = Some(String::from("f@-1234"));
    let err = parser
        .parse_calendar_from_digits("091522", &ok_props, DfdlSimpleType::Time)
        .unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
}
