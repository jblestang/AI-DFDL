//! Parser conformance cluster tests and occurrence/loop-guard regressions.
//!
//! This test module groups targeted regression and specification-conformance suites for the
//! DFDL parser kernel (`crates/dfdl-core/src/kernel/parser`). Each test constructs minimal
//! schemas via `SchemaBuilder` or invokes parser sub-components directly to verify edge-case
//! invariants across:
//!
//! - **Error-cluster conformance**: packed decimal sign-nibble validation, strict text-number
//!   whitespace rejection, ICU negative subpattern grouping inheritance, strict calendar hour
//!   ranges (`KK` vs `hh`), and XML Schema `-00:00` timezone prohibition.
//! - **Zoned, calendar, and boolean representations**: all four ASCII/EBCDIC zoned overpunch
//!   sign styles, virtual decimal points (`V`), EBCDIC byte decoding, lax calendar rollover,
//!   locale-aware weekday/month parsing, padded numbers, and case-insensitive delimited
//!   text booleans.
//! - **Dynamic expressions and Points of Uncertainty (PoUs)**: `dfdl:setVariable` updating
//!   downstream `byteOrder` dynamically, `occursCountKind="parsed"` zero-length array
//!   termination, and nested-choice backtracking across sequential discriminators.
//! - **Occurrence and loop-termination guards**: zero-length `lengthKind="pattern"` with
//!   `stopValue`, empty-string `%ES;` separators/nils in ordered and unordered sequences,
//!   `SeparatorSuppressionPolicy::AnyEmpty` slot skipping, `dfdl:contentLength` on explicit
//!   vs prefixed ancestors, `dfdl:occursIndex()` filtering of hidden/foreign-namespace siblings,
//!   and zero-occurrence fixed `inputValueCalc` elements.
//!
//! # Test Inventory
//!
//! - `test_conformance_expected_error_clusters`: strict error conditions across packed decimal,
//!   number whitespace, negative subpattern grouping, calendar hour ranges, and `-00:00` timezones.
//! - `test_unsupported_types_and_formatters_cluster`: zoned decimal overpunch styles, virtual
//!   decimal points, EBCDIC decoding, lax calendar rollovers, weekday/first-day-of-week rules,
//!   padded numbers, and Spanish calendar names.
//! - `test_text_boolean_case_insensitivity_and_array_conformance`: multi-token delimited text
//!   booleans with `ignoreCase="yes"` and `occursCountKind="parsed"`.
//! - `test_dynamic_set_variable_and_byte_order`: runtime `byteOrder` switching via `setVariable`.
//! - `test_occurs_count_kind_parsed_zero_length`: empty `parsed` array termination on zero-length
//!   non-matching items regardless of `minOccurs="1"`.
//! - `test_nested_choice_multiple_discriminators_backtracking`: PoU unwinding across a resolved
//!   inner choice to an unresolved outer choice.
//! - `test_wave_pu13_occurs_and_loop_guards`: termination guards, empty-slot skipping,
//!   `dfdl:contentLength` enclosing restrictions, `dfdl:occursIndex()` filtering, and zero-max IVC.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) (Discriminators)
//! - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (`dfdl:setVariable`)
//! - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Points of Uncertainty)
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text Numbers)
//! - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (Text Number Patterns)
//! - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167) (Zoned Numbers)
//! - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (Packed Decimal)
//! - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Text Booleans)
//! - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (Calendars)
//! - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (Arrays and `occursCountKind`)
//! - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:contentLength`)
//! - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227) (`dfdl:occursIndex`)
//! - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Circular Expression / Enclosing Length Restrictions)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Simple Datatypes and `-00:00` Timezone Rule)
//!
//! # Test Execution Pattern
//!
//! Tests in this file exercise two complementary layers of the parser kernel:
//! - **Direct primitive checks**: calling `decode_packed_decimal`, `parse_strict_*`,
//!   `parse_zoned_number`, and `parse_calendar_from_text` directly on edge-case inputs.
//! - **End-to-end engine parses**: compiling minimal IR schemas via `SchemaBuilder::build_semantic`
//!   and driving `ParserEngine::parse_document` over a `BitReader<SliceByteSource>` to assert
//!   either exact `InfosetNode` outputs or specific `DFDLErrorKind` diagnostics.

use super::*;

    /// Verifies expected-error conformance clusters across packed decimal, text numbers, and calendars.
    ///
    /// Exercises five distinct strict validation rules where malformed or out-of-range inputs must
    /// fail rather than coerce silently:
    ///
    /// 1. **Packed decimal sign nibble**: low nibble of the final byte must be in `0x0A..=0x0F`
    ///    (`0x0C` positive, `0x0D` negative); a digit nibble (`0x04`) yields an error.
    /// 2. **Strict text-number whitespace**: with `TextTrimKind::None` and no pad character,
    ///    unsolicited leading or trailing spaces cause `parse_strict_int_i64` / `parse_strict_uint_u64`
    ///    to return `None`.
    /// 3. **Negative subpattern grouping inheritance**: in ICU `DecimalFormat` patterns such as
    ///    `"#,##0.00;(#,#,0.00)"`, the grouping interval (`3`) is inherited from the positive
    ///    subpattern, so single-digit grouping `"(4,3,0.00)"` is rejected while `"(4,300.00)"` parses
    ///    to `-4300.0`.
    /// 4. **Strict calendar hour bounds**: `KK` covers `0..=11` (so `"12:30AM"` fails) whereas `hh`
    ///    covers `1..=12` (so `"00:30AM"` fails), while `"11:30AM"` under `KK:mmaa` succeeds as
    ///    `"11:30:00"`.
    /// 5. **Forbidden `-00:00` timezone**: XML Schema prohibits `-00:00` as a timezone offset on
    ///    `xs:dateTime`.
    ///
    /// # Verification & Failure Modes
    ///
    /// - Packed decimal error message contains `"Invalid sign nibble"` when low nibble is `0x04`.
    /// - `parse_strict_int_i64` / `parse_strict_uint_u64` / `parse_strict_f64` return `None` when
    ///   whitespace or grouping violates strict policy.
    /// - `parse_calendar_from_text` returns `Err` for out-of-range `KK` / `hh` hours and `-00:00`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text Number Check Policy)
    /// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (Text Number Pattern & Grouping Inheritance)
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (Packed Decimal Sign Nibbles)
    /// - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (Calendar Pattern & Strict Checking)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Date/Time Timezone `-00:00` Prohibition)
    #[test]
    fn test_conformance_expected_error_clusters() {
        use crate::calendar::parse_calendar_from_text;
        use crate::numbers::{parse_strict_f64, parse_strict_int_i64, parse_strict_uint_u64};

        // 1. Packed decimal sign nibble validation per DFDL §13.7.1
        // Low nibble 0x04 is a digit, not a valid packed sign nibble (must be 0x0A..=0x0F).
        // Each byte holds two BCD digits in high/low nibbles except the final byte whose low nibble is the sign.
        // Byte 0x12 carries digits 1 and 2; byte 0x34 carries digit 3 and invalid sign 4.
        let invalid_sign_bytes = [0x12, 0x34];
        let res_sign = dfdl_core::util::decode_packed_decimal(&invalid_sign_bytes);
        // Reject invalid sign nibble with a descriptive diagnostic before decoding digits.
        // `decode_packed_decimal` requires low nibble in 0xA..=0xF; 0x4 is rejected.
        assert!(res_sign.is_err());
        // Verify the error message pinpoints the sign-nibble violation.
        assert!(res_sign.unwrap_err().to_string().contains("Invalid sign nibble"));

        // Valid packed decimal sign nibbles: 0x0C (positive), 0x0D (negative).
        // Note: 0x0A, 0x0C, 0x0E, 0x0F are positive/unsigned signs; 0x0B and 0x0D are negative.
        // Input 0x12 0x3C encodes digits 1, 2, 3 with positive preferred sign 0xC -> +123.
        let valid_pos = [0x12, 0x3C];
        // Preferred positive nibble 0xC yields +123.
        assert_eq!(dfdl_core::util::decode_packed_decimal(&valid_pos).unwrap(), 123);
        // Input 0x12 0x3D encodes digits 1, 2, 3 with negative preferred sign 0xD -> -123.
        let valid_neg = [0x12, 0x3D];
        // Preferred negative nibble 0xD yields -123.
        assert_eq!(dfdl_core::util::decode_packed_decimal(&valid_neg).unwrap(), -123);

        // 2. Strict number policy unsolicited whitespace rejection per DFDL §13.6
        // Leading or trailing spaces without explicit pattern padding must be rejected in strict mode.
        // Args: (text, pattern, decimal_sep, grouping_sep, pad_char, trim_kind).
        // Surrounding spaces fail even when a pattern ("##") is supplied with TextTrimKind::None.
        // `parse_strict_int_i64` returns `Option<i64>`: `None` signals lexical/pattern mismatch.
        assert_eq!(
            parse_strict_int_i64("    52    ", Some("##"), ".", ",", None, dfdl_core::schema::types::TextTrimKind::None),
            None
        );
        // Trailing space on unsigned integer fails strict parse when no pad char is configured.
        // With pattern `None`, default unsigned integer grammar still forbids trailing spaces.
        assert_eq!(
            parse_strict_uint_u64("999 ", None, ".", ",", None, dfdl_core::schema::types::TextTrimKind::None),
            None
        );
        // Leading space on unsigned integer also fails strict parse under TextTrimKind::None.
        // Ensures strict parser does not call `.trim()` unconditionally before numeric validation.
        assert_eq!(
            parse_strict_uint_u64(" 999", None, ".", ",", None, dfdl_core::schema::types::TextTrimKind::None),
            None
        );

        // Valid strict integer without whitespace:
        // Unpadded "52" matches pattern "##" cleanly (up to 2 significant digits, no grouping).
        assert_eq!(
            parse_strict_int_i64("52", Some("##"), ".", ",", None, dfdl_core::schema::types::TextTrimKind::None),
            Some(52)
        );

        // 3. Negative subpattern grouping inheritance per ICU DecimalFormat and DFDL §13.6.1
        // The negative subpattern (#,#,0.00) grouping is ignored; grouping size 3 is inherited from positive (#,##0.00).
        // Therefore, (4,3,0.00) with group size 1 must fail grouping validation.
        // Parentheses denote negative subpattern; group separator between '4' and '3' violates group size 3.
        // Pattern ";(#,#,0.00)" supplies negative prefix "(" and suffix ")" while grouping comes from positive "#,##0.00".
        // `Default::default()` selects `TextNumberCheckPolicy::Strict`, enforcing exact group widths.
        let float_fail = parse_strict_f64(
            "(4,3,0.00)",
            Some("#,##0.00;(#,#,0.00)"),
            ".",
            ",",
            Default::default(),
        );
        // Single-digit group ",3," violates inherited 3-digit grouping -> None.
        assert_eq!(float_fail, None);

        // Valid grouping following positive subpattern grouping size 3:
        // Three digits follow the comma separator ("300"), yielding negative -4300.0.
        // Note that the negative subpattern still governs the enclosing `(...)` affixes.
        let float_pass = parse_strict_f64(
            "(4,300.00)",
            Some("#,##0.00;(#,#,0.00)"),
            ".",
            ",",
            Default::default(),
        );
        // Surrounding parentheses apply negative sign after validating 3-digit grouping.
        assert_eq!(float_pass, Some(-4300.0));

        // 4. Calendar hour pattern validation (DFDL §13.12, ICU SimpleDateFormat hour symbols)
        // `KK` denotes 0-based hour in am/pm (`0..=11`); hour 12 is out of range.
        // Under CalendarCheckPolicy::Strict, hour 12 cannot roll over and must error.
        // Args: (text, pattern, tz, trim, simple_type, check_policy, first_day_of_week).
        // `KK` = 0..11, `mm` = 00..59, `aa` = AM/PM designator.
        let kk_res = parse_calendar_from_text(
            "12:30AM",
            Some("KK:mmaa"),
            None,
            dfdl_core::schema::types::TextTrimKind::None,
            DfdlSimpleType::Time,
            dfdl_core::schema::types::CalendarCheckPolicy::Strict,
            dfdl_core::schema::types::CalendarFirstDayOfWeek::Sunday,
        );
        // Hour 12 exceeds `KK` maximum (11) under Strict policy.
        assert!(kk_res.is_err());

        // `hh` denotes 1-based hour in am/pm (`1..=12`); hour 0 is out of range.
        // Under CalendarCheckPolicy::Strict, "00" is invalid for 1-based `hh` hour field.
        let hh_res = parse_calendar_from_text(
            "00:30AM",
            Some("hh:mmaa"),
            None,
            dfdl_core::schema::types::TextTrimKind::None,
            DfdlSimpleType::Time,
            dfdl_core::schema::types::CalendarCheckPolicy::Strict,
            dfdl_core::schema::types::CalendarFirstDayOfWeek::Sunday,
        );
        // Hour 0 falls below `hh` minimum (1) under Strict policy.
        assert!(hh_res.is_err());

        // Valid hours under `KK:mmaa`:
        // "11:30AM" fits within KK (`0..=11`) and formats to canonical 24-hour time "11:30:00".
        let kk_valid = parse_calendar_from_text(
            "11:30AM",
            Some("KK:mmaa"),
            None,
            dfdl_core::schema::types::TextTrimKind::None,
            DfdlSimpleType::Time,
            dfdl_core::schema::types::CalendarCheckPolicy::Strict,
            dfdl_core::schema::types::CalendarFirstDayOfWeek::Sunday,
        );
        // Output normalizes to XML Schema `xs:time` lexical format `HH:MM:SS`.
        assert_eq!(kk_valid.unwrap(), "11:30:00");

        // 5. XML Schema §3.2.7 timezone `-00:00` prohibition:
        // Negative zero offset "-00:00" is disallowed by XML Schema Part 2; only "+00:00" or "Z" is valid.
        // Passing `pattern = None` uses the default XML Schema ISO-8601 `dateTime` format.
        let tz_res = parse_calendar_from_text(
            "2013-03-24T03:45:30-00:00",
            None,
            None,
            dfdl_core::schema::types::TextTrimKind::None,
            DfdlSimpleType::DateTime,
            dfdl_core::schema::types::CalendarCheckPolicy::Strict,
            dfdl_core::schema::types::CalendarFirstDayOfWeek::Sunday,
        );
        // Confirm failure specifically cites the prohibited "-00:00" offset rather than generic syntax error.
        assert!(tz_res.is_err());
        assert!(tz_res.unwrap_err().to_string().contains("-00:00"));
    }

    /// Verifies zoned decimal styles, lax calendar rollover, weekday resolution, trimming, and locale parsing.
    ///
    /// Covers five sub-clusters of text number and calendar formatter semantics:
    ///
    /// 1. **Zoned decimals (`parse_zoned_number`)**:
    ///    - `AsciiStandard`: `'0'..'9'` (positive) and `'p'..'y'` (negative).
    ///    - `AsciiTranslatedEbcdic`: `'A'..'I'` (`+1..+9`) and `'J'..'R'` (`-1..-9`).
    ///    - `AsciiCaRealiaModified`: `' '` (`-0`) and `'!'..=')'` (`-1..-9`).
    ///    - `AsciiTandemModified`: `'\u{80}'` (`-0`) and `'\u{81}'..='\u{89}'` (`-1..-9`).
    ///    - Virtual decimal point `'V'` (`"000V00+"` inserting decimal point 2 digits from right).
    ///    - Raw EBCDIC byte decoding via `EncodingKind::Ebcdic` (`[0xF1, 0xF2, 0xD3]` -> `-123`).
    /// 2. **Lax calendar rollover**: out-of-range days (`2000-12-45`), hours (`27:30:30`), and
    ///    minutes (`04:61:44 PM`) roll into subsequent days/hours under `CalendarCheckPolicy::Lax`.
    /// 3. **Day-of-week `'e'` with `CalendarFirstDayOfWeek`**: verifies `1970-01-1` resolves to
    ///    `1970-01-04` (Sunday-first) vs `1970-01-05` (Monday-first).
    /// 4. **Number padding trim**: strips symmetric `'*'` pad characters with `TextTrimKind::Both`.
    /// 5. **Non-English calendar names**: parses Spanish weekday and month (`"Lunes Noviembre 2013"`).
    ///
    /// # Input/Output Contract
    ///
    /// - `parse_zoned_number` normalizes overpunched ASCII or decoded EBCDIC strings into canonical
    ///   signed decimal strings (`"-121"`, `"123.41"`) ready for downstream typed number conversion.
    /// - `parse_calendar_from_text` normalizes parsed date/time components to XML Schema lexical
    ///   format (`YYYY-MM-DD` for `xs:date`, `HH:MM:SS` for `xs:time`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text Numbers and Padding)
    /// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167) (Zoned Decimal Sign Styles and `V`)
    /// - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (Lax Calendar Rollover, First Day of Week, and Locale Names)
    #[test]
    fn test_unsupported_types_and_formatters_cluster() {
        use crate::calendar::parse_calendar_from_text;
        use crate::numbers::parse_zoned_number;
        use dfdl_core::schema::types::{CalendarCheckPolicy, CalendarFirstDayOfWeek, TextTrimKind, TextZonedSignStyle};

        // 1. Zoned decimal and integer tests across styles (DFDL §13.6.2.1 Table 35)
        // `parse_zoned_number` args: (text, pattern, sign_style, is_ebcdic, is_trailing_sign, check_policy).
        // Note: Overpunched zoned representations combine the sign and one digit (leading or trailing)
        // into a single character without adding a separate `+` or `-` character on the wire.
        //
        // Style 1 — `AsciiStandard`: `'0'..'9'` (+), `'p'..'y'` (-).
        // Trailing '1' with pattern "00+" and trailing sign flag `true` stays positive "121".
        // `is_ebcdic = false` selects ASCII zoned decoding; `is_trailing = true` checks final character.
        let num_str = parse_zoned_number(
            "121",
            Some("00+"),
            TextZonedSignStyle::AsciiStandard,
            false,
            true,
            dfdl_core::schema::types::TextNumberCheckPolicy::Strict,
        )
        .expect("asciiStandard trailing positive");
        // Verify un-overpunched positive output matches "121".
        assert_eq!(num_str, "121");

        // Trailing 'q' is the 2nd character in 'p'..'y' (0..9), decoding as digit 1 with '-' sign -> "-121".
        // Pattern "00+" indicates 2+ digits with trailing overpunch sign position.
        // Mapping: 'p'=-0, 'q'=-1, 'r'=-2, ..., 'y'=-9.
        let num_str = parse_zoned_number(
            "12q",
            Some("00+"),
            TextZonedSignStyle::AsciiStandard,
            false,
            true,
            dfdl_core::schema::types::TextNumberCheckPolicy::Strict,
        )
        .expect("asciiStandard trailing negative");
        // Overpunch 'q' flips sign to negative while restoring digit '1'.
        assert_eq!(num_str, "-121");

        // Style 2 — `AsciiTranslatedEbcdic`: `'A'..'I'` -> 1..9 (+), `'J'..'R'` -> 1..9 (-).
        // Trailing 'A' represents positive overpunch digit 1 -> "121".
        // ('{' and '}' represent +0 and -0 respectively in this style.)
        let num_str = parse_zoned_number(
            "12A",
            Some("00+"),
            TextZonedSignStyle::AsciiTranslatedEbcdic,
            false,
            true,
            dfdl_core::schema::types::TextNumberCheckPolicy::Strict,
        )
        .expect("asciiTranslatedEBCDIC trailing positive");
        // Positive EBCDIC-translated overpunch 'A' -> "121".
        assert_eq!(num_str, "121");

        // Trailing 'J' represents negative overpunch digit 1 -> "-121".
        // Strict check policy accepts valid overpunched digits without error.
        let num_str = parse_zoned_number(
            "12J",
            Some("00+"),
            TextZonedSignStyle::AsciiTranslatedEbcdic,
            false,
            true,
            dfdl_core::schema::types::TextNumberCheckPolicy::Strict,
        )
        .expect("asciiTranslatedEBCDIC trailing negative");
        // Negative EBCDIC-translated overpunch 'J' -> "-121".
        assert_eq!(num_str, "-121");

        // Style 3 — `AsciiCaRealiaModified`: `'0'..'9'` (+) with negative overpunch `' '` (0), `'!'..=')'` (1..9).
        // Trailing '!' (0x21) maps to negative digit 1 -> "-121".
        // Positive digits use standard ASCII '0'..'9' while negative digits shift to punctuation 0x20..0x29.
        let num_str = parse_zoned_number(
            "12!",
            Some("00+"),
            TextZonedSignStyle::AsciiCaRealiaModified,
            false,
            true,
            dfdl_core::schema::types::TextNumberCheckPolicy::Strict,
        )
        .expect("asciiCaRealiaModified trailing negative");
        // CA-Realia negative overpunch '!' -> "-121".
        assert_eq!(num_str, "-121");

        // Style 4 — `AsciiTandemModified`: negative overpunch `'\u{80}'` (0), `'\u{81}'..='\u{89}'` (1..9).
        // High-bit overpunch '\u{81}' encodes negative digit 1 -> "-121".
        // Tandem modified encoding sets bit 7 (0x80) on the zoned digit byte for negative numbers.
        let num_str = parse_zoned_number(
            "12\u{81}",
            Some("00+"),
            TextZonedSignStyle::AsciiTandemModified,
            false,
            true,
            dfdl_core::schema::types::TextNumberCheckPolicy::Strict,
        )
        .expect("asciiTandemModified trailing negative");
        // Tandem high-bit overpunch '\u{81}' -> "-121".
        assert_eq!(num_str, "-121");

        // Virtual decimal point 'V': scale calculation.
        // e.g. pattern "000V00+" -> 3 integer digits + 2 fractional digits (scale = 10^-2).
        // Overpunched "1234A" resolves to unscaled "12341", scaled by 2 places -> "123.41".
        // Notice 'V' consumes zero characters in the wire text; it only determines decimal insertion.
        let num_str = parse_zoned_number(
            "1234A",
            Some("000V00+"),
            TextZonedSignStyle::AsciiTranslatedEbcdic,
            false,
            true,
            dfdl_core::schema::types::TextNumberCheckPolicy::Strict,
        )
        .expect("zoned with virtual decimal point V");
        // Decimal point inserted before the last 2 digits yields "123.41".
        assert_eq!(num_str, "123.41");

        // EBCDIC decoding for zoned numbers:
        // Decode raw EBCDIC bytes first, then pass `is_ebcdic = true` so 'L' maps to negative digit 3.
        // In IBM037/EBCDIC, 0xF1='1', 0xF2='2', and 0xD3='L' (zone 0xD = negative, digit 3).
        let ebcdic_bytes = [0xF1, 0xF2, 0xD3]; // "12" followed by 0xD3 (L = 3 negative in EBCDIC)
        let ebcdic_str = dfdl_core::encoding::decode_text_bytes(&ebcdic_bytes, dfdl_core::encoding::EncodingKind::Ebcdic).expect("ebcdic decode");
        // With `is_ebcdic = true`, decoded EBCDIC letters 'A'..'I' (+) and 'J'..'R' (-) map per EBCDIC zone nibbles,
        // overriding `TextZonedSignStyle::AsciiStandard` which applies only to ASCII encodings.
        let num_str = parse_zoned_number(
            &ebcdic_str,
            Some("00+"),
            TextZonedSignStyle::AsciiStandard,
            true,
            true,
            dfdl_core::schema::types::TextNumberCheckPolicy::Strict,
        )
        .expect("ebcdic zoned parsing");
        // Decoded "12L" yields "-123".
        assert_eq!(num_str, "-123");

        // 2. Lax calendar rollover tests (DFDL §13.12, calendarCheckPolicy="lax")
        // Date rollover: 2000-12-45 -> rolls over 14 days into Jan 2001.
        // December has 31 days; day 45 overflows by 14 days (45 - 31 = 14) into 2001-01-14.
        // `CalendarCheckPolicy::Lax` permits calendar fields outside nominal bounds to carry into higher units.
        // Note: `DfdlSimpleType::Date` formats strictly as `YYYY-MM-DD`.
        let date_lax = parse_calendar_from_text(
            "2000-12-45",
            Some("yyyy-MM-dd"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
        )
        .expect("lax date rollover");
        // Month and year both increment on day-of-month rollover.
        assert_eq!(date_lax, "2001-01-14");

        // Time rollover: 27:30:30 -> 03:30:30 (next day, hour rolls 27 % 24 = 3).
        // `xs:time` discards the carried day component and retains wrapped wall-clock time.
        // Pattern "HH:mm:ss" parses 24-hour clock fields without rejecting hour >= 24 in Lax mode.
        let time_lax = parse_calendar_from_text(
            "27:30:30",
            Some("HH:mm:ss"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::Time,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
        )
        .expect("lax time rollover");
        // Wrapped hour 3 formats with leading zero as "03:30:30".
        assert_eq!(time_lax, "03:30:30");

        // Time minute rollover: 04:61:44 PM -> 17:01:44.
        // 04 PM = 16:00; +61 minutes carries 1 hour and 1 minute into 17:01:44.
        // Tests interaction between AM/PM marker (`aa`) and lax minute overflow carry.
        let time_min_lax = parse_calendar_from_text(
            "04:61:44 PM",
            Some("hh:mm:ss aa"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::Time,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
        )
        .expect("lax minute rollover");
        // Carry from 61 minutes increments 16:00 to 17:01:44.
        assert_eq!(time_min_lax, "17:01:44");

        // 3. Calendar day of week parsing ('e' / 'E')
        // With Sunday as day 1, '1' selects the first Sunday of Jan 1970.
        // Pattern "yyyy-MM-e" omits day-of-month, so day-of-week 'e' resolves the date in that month.
        // Calendar check: 1970-01-01 = Thu, 02 = Fri, 03 = Sat, 04 = Sun, 05 = Mon.
        let dow_sun = parse_calendar_from_text(
            "1970-01-1",
            Some("yyyy-MM-e"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
        )
        .expect("day of week with Sunday first");
        // In Jan 1970, Jan 1 was Thursday (day 5 when Sun=1). First Sunday is Jan 4.
        assert_eq!(dow_sun, "1970-01-04");

        // With Monday as day 1, '1' selects the first Monday of Jan 1970.
        // Shifting `CalendarFirstDayOfWeek` from Sunday to Monday advances day-1 resolution by 1 day.
        let dow_mon = parse_calendar_from_text(
            "1970-01-1",
            Some("yyyy-MM-e"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Monday,
        )
        .expect("day of week with Monday first");
        // First Monday of Jan 1970 is Jan 5.
        assert_eq!(dow_mon, "1970-01-05");

        // 4. Number padding character trimming (DFDL §13.6, textPadKind / textTrimKind)
        // `TextTrimKind::Both` strips leading and trailing '*' pad characters around "42".
        // Decimal separator ".", grouping ",", and pattern "##" stay active after pad trimming.
        // Contrast with test #1 where `pad_char = None` and `TextTrimKind::None` rejected whitespace.
        use crate::numbers::parse_strict_int_i64;
        let padded_int = parse_strict_int_i64(
            "**42**",
            Some("##"),
            ".",
            ",",
            Some("*"),
            TextTrimKind::Both,
        )
        .expect("padded int trimmed");
        // Symmetric '*' padding removed -> 42.
        assert_eq!(padded_int, 42);

        // 5. Calendar language test with Spanish full month name and day of week (`dateCalendarLanguage2`).
        // November 4, 2013 was a Monday ("Lunes"); Nov 1, 2013 was Friday.
        // Pattern "EEEE MMM yyyy" exercises full weekday (`EEEE`) + localized month (`Noviembre`).
        // Verifies locale-insensitive/multi-language month & weekday lookup without explicit locale flag.
        let date_es = parse_calendar_from_text(
            "Lunes Noviembre 2013",
            Some("EEEE MMM yyyy"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
        )
        .expect("Spanish month and weekday parsing");
        // First Monday ("Lunes") of November ("Noviembre") 2013 resolves to 2013-11-04.
        assert_eq!(date_es, "2013-11-04");
    }

    /// Verifies case-insensitive multi-token text booleans and parsed array occurrence conformance.
    ///
    /// Builds an end-to-end schema containing a comma-separated, semicolon-terminated sequence of
    /// unbounded `xs:boolean` elements (`x`) with `ignoreCase="yes"`, space pad character (`" "`),
    /// `textBooleanTrueRep="yes Y 1"`, and `textBooleanFalseRep="no N 0"`. Confirms that `"1,y,YES,0,NO,n;"`
    /// parses cleanly into six `ElementState::Value(DfdlValue::Boolean(...))` nodes without
    /// stripping representation characters or mis-enforcing `minOccurs` during parsed-array iteration.
    ///
    /// # Schema Structure
    ///
    /// ```text
    /// root (Complex)
    ///  └─ seq (separator=",", terminator=";", Infix, AnyEmpty)
    ///      └─ x[*] (xs:boolean, Text, Delimited, ignoreCase=true, occursCountKind="parsed")
    /// ```
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Text Boolean Representations and `ignoreCase`)
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (Sequence Separators and Suppression Policy)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (Array `occursCountKind="parsed"`)
    #[test]
    fn test_text_boolean_case_insensitivity_and_array_conformance() {
        use dfdl_core::io::{BitReader, SliceByteSource};
        use crate::ParserEngine;
        use dfdl_hir::builder::SchemaBuilder;
        use dfdl_core::schema::types::{LengthKind, OccursCountKind, Representation, SeparatorPosition};
        use dfdl_hir::ir::{CompiledElement, CompiledSequence, CompiledType, ResolvedProperties, TermKind};
        use dfdl_core::types::QName;

        // Construct schema with sequence having delimiter ',' and boolean element 'x'.
        // No schema variables or namespaces are needed; local QNames suffice.
        let mut builder = SchemaBuilder::new();

        // Configure delimited text boolean with multi-token true/false lists and space padding.
        let mut x_props = ResolvedProperties::default();
        // Text representation delimited by enclosing sequence's ',' separator and ';' terminator.
        // Because `length_kind` is `Delimited`, the parser scans until `,` or `;` rather than fixed width.
        x_props.representation = Representation::Text;
        x_props.length_kind = LengthKind::Delimited;
        // Space-separated token lists for boolean true/false representations.
        // Multiple alternatives allow `"1"`, `"y"`, `"YES"` to all normalize to `DfdlValue::Boolean(true)`.
        x_props.boolean_mut().text_boolean_true_rep_prop = Some("yes Y 1".into());
        x_props.boolean_mut().text_boolean_false_rep_prop = Some("no N 0".into());
        // Pad character ' ' must not interfere with alphabetic tokens like 'Y', 'YES', 'NO', 'n'.
        x_props.boolean_mut().text_boolean_pad_character = Some(alloc::string::ToString::to_string(" "));
        // Case-insensitive matching covers lowercase `"y"` vs `"Y"`, uppercase `"YES"` vs `"yes"`, etc.
        x_props.ignore_case = true;
        // Speculative parsed occurrences continue until the `,` separator stops appearing before `;`.
        x_props.occurs_count_kind = OccursCountKind::Parsed;

        // Unbounded array (`max_occurs: None`) with XSD default `min_occurs: 1`.
        let x_elem = CompiledElement {
            name: QName::local("x"),
            // Boolean simple type evaluates against `textBooleanTrueRep` / `textBooleanFalseRep`.
            type_ir: CompiledType::Simple(DfdlSimpleType::Boolean),
            // XSD minOccurs=1 must not prevent `occursCountKind="parsed"` from parsing cleanly.
            min_occurs: 1,
            max_occurs: None, // unbounded array
            // Non-nillable with no schema default value.
            is_nillable: false,
            default_value: None,
        };
        // Attach boolean properties to element `x`.
        let x_id = builder
            .add_term_with_props(QName::local("x"), TermKind::Element(x_elem), x_props)
            .expect("add x term");

        // Enclosing sequence uses infix ',' separator, ';' terminator, and AnyEmpty suppression.
        let mut seq_props = ResolvedProperties::default();
        // Comma separates array elements; semicolon terminates the enclosing complex element.
        seq_props.separator_prop = Some(",".into());
        seq_props.terminator_prop = Some(";".into());
        // Infix separator sits strictly between elements; AnyEmpty drops trailing/interior empties.
        seq_props.separator_position = SeparatorPosition::Infix;
        seq_props.separator_suppression_policy =
            dfdl_core::schema::types::SeparatorSuppressionPolicy::AnyEmpty;

        // Sequence owns the single repeating boolean member `x`.
        let seq = CompiledSequence {
            members: alloc::vec![x_id],
        };
        let seq_id = builder
            .add_term_with_props(QName::local("seq"), TermKind::Sequence(seq), seq_props)
            .expect("add seq term");

        // Wrap sequence in scalar `root` element and compile semantic schema.
        let root_elem = CompiledElement {
            name: QName::local("root"),
            // Complex body delegates directly to sequence `seq_id`.
            type_ir: CompiledType::Complex(seq_id),
            // Root element occurs strictly once (`[1..1]`).
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term(QName::local("root"), TermKind::Element(root_elem))
            .expect("add root term");
        builder.set_root(root_id);

        // Compile into validated SemanticSchema before constructing the parser engine.
        let schema = builder.build_semantic().expect("build schema");

        // Input data contains mixed casing: '1,y,YES,0,NO,n;' (15 ASCII bytes, terminated by ';').
        // Run ParserEngine from an MSB-first / big-endian BitReader over the byte slice.
        let input = b"1,y,YES,0,NO,n;";
        let src = SliceByteSource::new(input);
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut parser = ParserEngine::new(&schema, &mut reader);

        // Parse entire document and inspect root children.
        // Trailing `;` must be consumed by `seq`'s terminator so zero unparsed bytes remain.
        let doc = parser.parse_document().expect("parse document successful");
        let root = doc.root.expect("root element present");
        // All six delimited items must be parsed before ';' terminates the sequence.
        assert_eq!(root.children.len(), 6);

        // Verify values in wire order: `[true, true, true, false, false, false]`.
        // Compare each parsed InfosetNode's ElementState against the expected boolean value.
        let expected = [true, true, true, false, false, false];
        for (child, &exp) in root.children.iter().zip(&expected) {
            // Unwrap the element node (only element children exist in `seq`).
            let dfdl_core::infoset::InfosetNode::Element(e) = child;
            // Assert exact DfdlValue::Boolean match for each mixed-case token.
            assert_eq!(
                e.state,
                dfdl_core::infoset::ElementState::Value(DfdlValue::Boolean(exp))
            );
        }
    }

    /// Verifies dynamic `dfdl:setVariable` driving a downstream `dfdl:byteOrder` expression.
    ///
    /// Models the classic byte-order mark (BOM) pattern:
    /// 1. Variable `bom` (`xs:string`) is defined on the schema.
    /// 2. Binary `xs:unsignedShort` element `bom` reads `[0xFF, 0xFE]` (`65534` in initial
    ///    big-endian order) and executes `setVariable` to store `'littleEndian'` into `$bom`.
    /// 3. Subsequent binary `xs:int` element `num` evaluates `byteOrder="{ $bom }"` dynamically
    ///    and parses the remaining 4 bytes `[0x00, 0x01, 0x00, 0x01]`.
    ///
    /// # Schema Structure
    ///
    /// ```text
    /// e4 (Complex root)
    ///  └─ seq
    ///      ├─ bom (2B binary xs:unsignedShort; setVariable $bom)
    ///      └─ num (4B binary xs:int; byteOrder="{ $bom }")
    /// ```
    ///
    /// # Wire Layout
    ///
    /// ```text
    /// [0xFF, 0xFE]             -> bom = 65534 (BE) -> setVariable($bom = 'littleEndian')
    /// [0x00, 0x01, 0x00, 0x01] -> num (4-byte binary xs:int under dynamic $bom)
    /// ```
    ///
    /// # Assertions
    ///
    /// - Confirms `ParserEngine::parse_document` succeeds without byte-order evaluation errors.
    /// - Confirms `e4` contains exactly 2 child elements (`bom` and `num`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (`dfdl:setVariable`)
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Dynamic `byteOrder` Expression)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Integer Representations)
    #[test]
    fn test_dynamic_set_variable_and_byte_order() {
        use dfdl_hir::ir::{CompiledElement, CompiledSequence, CompiledType, TermKind};
        use dfdl_core::types::QName;

        // Declare schema variable `$bom` before adding terms that reference it.
        // Variable slots are registered globally in `SchemaBuilder` and initialized per parse.
        let mut builder = SchemaBuilder::new();
        // External/uninitialized variable of `xs:string` with no default expression (`None`).
        builder.define_variable(QName::local("bom"), DfdlSimpleType::String, None);

        // First element reads 2-byte binary `xs:unsignedShort` and sets `$bom` based on `value == 65534` (`0xFFFE`).
        // Uses binary representation with twos-complement integer encoding (`BinaryNumberRep::Binary`).
        // `LengthKind` defaults to implicit binary width for `xs:unsignedShort` (16 bits / 2 bytes).
        let mut bom_props = ResolvedProperties {
            representation: dfdl_core::schema::types::Representation::Binary,
            binary_number_rep: dfdl_core::schema::types::BinaryNumberRep::Binary,
            ..Default::default()
        };
        // Attach `dfdl:setVariable` expression evaluated after `bom`'s value is parsed;
        // 0xFFFE in big-endian equals 65534, switching `$bom` to `'littleEndian'`.
        // The `None` middle tuple field represents an optional constant override (unused here).
        bom_props.set_variables_compiled.push((
            QName::local("bom"),
            None,
            "{\n  if (xs:unsignedShort(.) eq 65534) then 'littleEndian'\n  else 'bigEndian'\n}".to_string(),
        ));

        // Scalar 16-bit unsigned integer element `bom`.
        let bom_elem = CompiledElement {
            name: QName::local("bom"),
            type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
            // Required single occurrence (`[1..1]`).
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let bom_id = builder
            .add_term_with_props(QName::local("bom"), TermKind::Element(bom_elem), bom_props)
            .unwrap();

        // Second element resolves its `byteOrder` dynamically from `{ $bom }`.
        // `DfdlProp::parse_with` recognizes `{ ... }` as a dynamic XPath expression rather than
        // calling the static fallback closure (which would only run for literal strings).
        let num_props = ResolvedProperties {
            representation: dfdl_core::schema::types::Representation::Binary,
            binary_number_rep: dfdl_core::schema::types::BinaryNumberRep::Binary,
            // Dynamic expression yields `'littleEndian'` when `bom == 65534`.
            byte_order_prop: dfdl_core::schema::types::DfdlProp::parse_with("{ $bom }", |_| {
                Ok(dfdl_core::io::ByteOrder::BigEndian)
            })
            .unwrap(),
            ..Default::default()
        };
        // Scalar 32-bit signed integer element `num` governed by `$bom` `byteOrder`.
        // Implicit binary length for `xs:int` is 32 bits (4 bytes).
        let num_elem = CompiledElement {
            name: QName::local("num"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            // Required single occurrence (`[1..1]`).
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let num_id = builder
            .add_term_with_props(QName::local("num"), TermKind::Element(num_elem), num_props)
            .unwrap();

        // Sequence ordering guarantees `bom` executes its `setVariable` before `num` evaluates `{ $bom }`.
        // DFDL §7.7 scopes variable mutations sequentially down the ordered schema tree.
        let seq = CompiledSequence {
            members: alloc::vec![bom_id, num_id],
        };
        let seq_id = builder
            .add_term(QName::local("seq"), TermKind::Sequence(seq))
            .unwrap();

        // Root complex element `e4` wraps the sequence.
        let root_elem = CompiledElement {
            name: QName::local("e4"),
            type_ir: CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        // Register root `e4` and compile semantic schema.
        let root_id = builder
            .add_term(QName::local("e4"), TermKind::Element(root_elem))
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        // Input: 0xFFFE (BOM = 65534 -> 'littleEndian') followed by 4-byte xs:int.
        // Initial BitReader starts in BigEndian so `bom` decodes [0xFF, 0xFE] as 65534.
        // Note: `[0x00, 0x01, 0x00, 0x01]` is 0x01000100 (16777472) in LE vs 0x00010001 (65537) in BE.
        let data = [0xFF, 0xFE, 0x00, 0x01, 0x00, 0x01];
        let src = SliceByteSource::new(&data);
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut parser = ParserEngine::new(&schema, &mut reader);

        // Verify both `bom` and `num` parse cleanly into the root infoset.
        // Byte layout:
        // - bytes [0..2]: `0xFF, 0xFE` -> 65534 (BE) -> `setVariable` sets `$bom = 'littleEndian'`
        // - bytes [2..6]: `0x00, 0x01, 0x00, 0x01` -> parsed as 32-bit `xs:int` under `{ $bom }`.
        let doc = parser.parse_document().unwrap();
        let root = doc.root.unwrap();
        // Expect 2 child elements (`bom` and `num`) with zero leftover bytes.
        assert_eq!(root.children.len(), 2);
    }

    /// Tests compliance with DFDL v1.0 §16.1: `dfdl:occursCountKind="parsed"`.
    ///
    /// # Specification Rationale (DFDL §16.1)
    /// Under `occursCountKind="parsed"`, the number of occurrences of an array element is
    /// established solely through speculative parsing. The parser does not enforce `minOccurs`
    /// as a parse-time stopping constraint or fatal parse error; occurrences are parsed until
    /// speculative parsing cannot match another occurrence (e.g. at EOF or on zero-length
    /// non-matching text). When zero occurrences are found, the parser successfully yields
    /// an empty parent sequence, with `minOccurs` checking reserved for validation mode.
    ///
    /// # Test Scenario
    /// A root complex element `LP_01` contains a sequence with a child `num` typed as `xs:int`,
    /// `dfdl:lengthKind="explicit"`, `dfdl:length="0"`, `dfdl:occursCountKind="parsed"`, and
    /// `maxOccurs="unbounded"`. With an empty data stream (0 bytes), the parser speculatively
    /// attempts occurrence 1, discovers EOF/empty representation, terminates the array cleanly,
    /// and constructs `<LP_01></LP_01>` with zero occurrences of `num`.
    ///
    /// # Assertions
    ///
    /// - Confirms parsing empty input (`[]`) succeeds instead of raising a `minOccurs` error.
    /// - Confirms root element `LP_01` is present and has `0` child occurrences of `num`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`lengthKind="explicit"`)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind="parsed"`)
    #[test]
    fn test_occurs_count_kind_parsed_zero_length() {
        // Step 1: Initialize schema builder for testing occursCountKind="parsed".
        // Represents the minimal complex root -> sequence -> repeating simple `xs:int` pattern.
        let mut builder = SchemaBuilder::new();

        // Step 2: Configure resolved properties for the array member `num`.
        // Explicit length 0 on a text `xs:int` yields an empty string that fails integer parsing,
        // causing the speculative PoU for occurrence 1 to cleanly roll back and end the array.
        let mut num_props = ResolvedProperties::default();
        num_props.representation = Representation::Text;
        num_props.length_kind = LengthKind::Explicit;
        num_props.length = Some(0); // Zero-length integer representation
        num_props.occurs_count_kind = OccursCountKind::Parsed;

        // Step 3: Define child element `num` with unbounded maxOccurs.
        // Even with `min_occurs: 1`, `occursCountKind="parsed"` must not fail during parsing;
        // cardinality checking is deferred to post-parse XSD/DFDL validation.
        let num_elem = CompiledElement {
            name: QName::local("num"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1, // Default minOccurs in XSD; speculative parsing must not fail on it
            max_occurs: None, // Unbounded array
            is_nillable: false,
            default_value: None,
        };
        let num_id = builder
            .add_term_with_props(QName::local("num"), TermKind::Element(num_elem), num_props)
            .expect("register num element term");

        // Step 4: Define sequence containing `num` as its sole array member.
        let seq = CompiledSequence {
            members: alloc::vec![num_id],
        };
        let seq_id = builder
            .add_term(QName::local("seq"), TermKind::Sequence(seq))
            .expect("register sequence term");

        // Step 5: Define root element `LP_01` containing the sequence (`[1..1]`).
        let root_elem = CompiledElement {
            name: QName::local("LP_01"),
            type_ir: CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term(QName::local("LP_01"), TermKind::Element(root_elem))
            .expect("register root term");
        builder.set_root(root_id);
        let schema = builder.build_semantic().expect("build schema");

        // Step 6: Execute parser on an empty byte buffer (0 bytes).
        // `LP_01` itself requires 0 framing bytes, so the parser enters `seq` at bit offset 0.
        let data = [];
        let src = SliceByteSource::new(&data);
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut parser = ParserEngine::new(&schema, &mut reader);

        // Step 7: Verify parse successfully produces empty LP_01 infoset without error.
        // Zero occurrences of `num` are appended under `LP_01` because occurrence 1 fails cleanly.
        let doc = parser.parse_document().expect("parse document with empty parsed array");
        let root = doc.root.expect("root element present");
        // Verify root local name is `LP_01` and no `num` child nodes were emitted.
        assert_eq!(root.name.local_name, "LP_01");
        assert_eq!(root.children.len(), 0);
    }

    /// Tests compliance with DFDL v1.0 §7.5 and §9.3: Nested Choice Multiple Discriminator Resolution.
    ///
    /// # Specification Rationale (DFDL §7.5, §9.3)
    /// Points of Uncertainty (PoUs) form a hierarchy corresponding to nested choices and array
    /// occurrences. A discriminator evaluates against the innermost unresolved PoU. When a
    /// sequence within an inner choice branch contains multiple sequential discriminators:
    /// - The first discriminator that evaluates to true resolves the innermost (inner choice) PoU.
    /// - If a subsequent discriminator in the same branch evaluates to false, it triggers a
    ///   processing error.
    /// - Because the inner choice PoU is already resolved (discriminated), the parser CANNOT
    ///   backtrack to alternate branches of the inner choice.
    /// - Instead, the error propagates out of the resolved inner choice up to the outer choice
    ///   PoU (which remains unresolved).
    /// - The outer choice then successfully backtracks and tries its next alternative branch.
    ///
    /// # Test Scenario
    /// Data stream: `"tfa"`.
    /// - `discrim1` reads `"t"`.
    /// - `discrim2` reads `"f"`.
    /// - Outer choice evaluates branch 1: contains inner choice.
    /// - Inner choice evaluates branch 1: sequence with two discriminators:
    ///   - Discriminator 1 checks `discrim1 eq 't'` -> evaluates to true, resolving inner choice PoU.
    ///   - Discriminator 2 checks `discrim2 eq 't'` -> evaluates to false (`"f"` != `"t"`), failing.
    /// - Backtracks out of inner choice into outer choice (skipping `innerBranch2`).
    /// - Outer choice evaluates branch 2: reads `"a"` into `outerBranch2` -> succeeds.
    ///
    /// # Schema Tree & PoU Trace
    ///
    /// ```text
    /// root
    ///  ├─ discrim1 = "t"
    ///  ├─ discrim2 = "f"
    ///  └─ outer_choice (PoU #1: unresolved)
    ///      ├─ outerBranch1
    ///      │   └─ inner_choice (PoU #2: resolved by s1)
    ///      │       ├─ innerBranch1: [s1: discrim1 eq 't' -> OK, s2: discrim2 eq 't' -> FAIL]
    ///      │       └─ innerBranch2 (skipped because PoU #2 is already resolved)
    ///      └─ outerBranch2 = "a" (selected after PoU #1 unwinds)
    /// ```
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) (Discriminator Statement Semantics)
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Points of Uncertainty and Backtracking)
    /// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Groups)
    #[test]
    fn test_nested_choice_multiple_discriminators_backtracking() {
        // Step 1: Initialize schema builder for nested choice discriminator test
        let mut builder = SchemaBuilder::new();

        // Step 2: Element discrim1 (length 1)
        // Consumes byte 0 ("t") into root/discrim1.
        // Explicit 1-byte/1-char text string so `d1` succeeds unconditionally at offset 0.
        let mut d1_props = ResolvedProperties::default();
        d1_props.representation = Representation::Text;
        d1_props.length_kind = LengthKind::Explicit;
        d1_props.length = Some(1);
        // Scalar string element `discrim1`.
        let d1_elem = CompiledElement {
            name: QName::local("discrim1"),
            type_ir: CompiledType::Simple(DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let d1_id = builder
            .add_term_with_props(QName::local("discrim1"), TermKind::Element(d1_elem), d1_props)
            .expect("add discrim1");

        // Step 3: Element discrim2 (length 1)
        // Consumes byte 1 ("f") into root/discrim2.
        // Placed before `outer_choice` so both `discrim1` and `discrim2` are already in infoset.
        let mut d2_props = ResolvedProperties::default();
        d2_props.representation = Representation::Text;
        d2_props.length_kind = LengthKind::Explicit;
        d2_props.length = Some(1);
        // Scalar string element `discrim2`.
        let d2_elem = CompiledElement {
            name: QName::local("discrim2"),
            type_ir: CompiledType::Simple(DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let d2_id = builder
            .add_term_with_props(QName::local("discrim2"), TermKind::Element(d2_elem), d2_props)
            .expect("add discrim2");

        // Step 4: Sequence 1 with Discriminator 1: { ../../discrim1 eq 't' }
        // Evaluates to true and immediately resolves the innermost PoU (`inner_choice`).
        // Relative path `../../discrim1` walks up from `inner_seq` -> `innerBranch1` -> `root`.
        // Crucially, resolving `inner_choice` does NOT resolve `outer_choice` (each discriminator
        // binds to at most one enclosing PoU).
        let mut s1_props = ResolvedProperties::default();
        s1_props.discriminator = Some(alloc::string::ToString::to_string("../../discrim1 eq 't'"));
        s1_props.discriminator_test_kind = dfdl_core::schema::types::TestKind::Expression;
        // Empty sequence acting solely as a carrier for discriminator 1.
        let s1 = CompiledSequence { members: alloc::vec![] };
        let s1_id = builder
            .add_term_with_props(QName::local("s1"), TermKind::Sequence(s1), s1_props)
            .expect("add s1");

        // Step 5: Sequence 2 with Discriminator 2: { ../../discrim2 eq 't' }
        // Evaluates to false ("f" != "t") after `inner_choice` is already discriminated,
        // forcing unwind all the way back to `outer_choice`.
        // Because `inner_choice` is already resolved by `s1`, `s2` failure cannot switch to `innerBranch2`;
        // instead the bit position rewinds to byte 2 (start of `outer_choice`).
        let mut s2_props = ResolvedProperties::default();
        s2_props.discriminator = Some(alloc::string::ToString::to_string("../../discrim2 eq 't'"));
        s2_props.discriminator_test_kind = dfdl_core::schema::types::TestKind::Expression;
        let s2 = CompiledSequence { members: alloc::vec![] };
        let s2_id = builder
            .add_term_with_props(QName::local("s2"), TermKind::Sequence(s2), s2_props)
            .expect("add s2");

        // Step 6: Element integer in innerBranch1
        // Never reached because `s2`'s discriminator fails on `"tfa"`.
        // Also byte 2 is `'a'`, which wouldn't parse as an `xs:int` even if reached.
        let mut int_props = ResolvedProperties::default();
        int_props.representation = Representation::Text;
        int_props.length_kind = LengthKind::Explicit;
        int_props.length = Some(1);
        let int_elem = CompiledElement {
            name: QName::local("integer"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let int_id = builder
            .add_term_with_props(QName::local("integer"), TermKind::Element(int_elem), int_props)
            .expect("add integer");

        // Step 7: innerBranch1 sequence: contains s1, s2, integer
        // Evaluates s1 (pass, resolves inner PoU), then s2 (fail), then aborts before `integer`.
        let inner_seq = CompiledSequence {
            members: alloc::vec![s1_id, s2_id, int_id],
        };
        let inner_seq_id = builder
            .add_term(QName::local("inner_seq"), TermKind::Sequence(inner_seq))
            .expect("add inner_seq");

        // Wrap `inner_seq` in complex element `innerBranch1`.
        let inner_b1_elem = CompiledElement {
            name: QName::local("innerBranch1"),
            type_ir: CompiledType::Complex(inner_seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let inner_b1_id = builder
            .add_term(QName::local("innerBranch1"), TermKind::Element(inner_b1_elem))
            .expect("add innerBranch1");

        // Step 8: innerBranch2 element
        // Must NOT be tried once `s1` has discriminated `inner_choice`.
        // If backtracking mistakenly stopped at `inner_choice`, `innerBranch2` would consume "a" and pass.
        let mut ib2_props = ResolvedProperties::default();
        ib2_props.representation = Representation::Text;
        ib2_props.length_kind = LengthKind::Explicit;
        ib2_props.length = Some(1);
        let inner_b2_elem = CompiledElement {
            name: QName::local("innerBranch2"),
            type_ir: CompiledType::Simple(DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let inner_b2_id = builder
            .add_term_with_props(QName::local("innerBranch2"), TermKind::Element(inner_b2_elem), ib2_props)
            .expect("add innerBranch2");

        // Step 9: innerChoice: branches [innerBranch1, innerBranch2]
        // Creates the inner Point of Uncertainty inside `outerBranch1`.
        let inner_choice = CompiledChoice {
            branches: alloc::vec![inner_b1_id, inner_b2_id],
        };
        let inner_choice_id = builder
            .add_term(QName::local("inner_choice"), TermKind::Choice(inner_choice))
            .expect("add inner_choice");

        // Step 10: outerBranch1 element containing innerChoice
        // Complex element wrapping `inner_choice` as the first branch of `outer_choice`.
        let outer_b1_elem = CompiledElement {
            name: QName::local("outerBranch1"),
            type_ir: CompiledType::Complex(inner_choice_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let outer_b1_id = builder
            .add_term(QName::local("outerBranch1"), TermKind::Element(outer_b1_elem))
            .expect("add outerBranch1");

        // Step 11: outerBranch2 element (fallback branch on outer choice)
        // Selected after `outerBranch1` unwinds; consumes byte 2 ("a").
        // Explicit 1-byte string ensures exact consumption of the remaining input byte.
        let mut ob2_props = ResolvedProperties::default();
        ob2_props.representation = Representation::Text;
        ob2_props.length_kind = LengthKind::Explicit;
        ob2_props.length = Some(1);
        let outer_b2_elem = CompiledElement {
            name: QName::local("outerBranch2"),
            type_ir: CompiledType::Simple(DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let outer_b2_id = builder
            .add_term_with_props(QName::local("outerBranch2"), TermKind::Element(outer_b2_elem), ob2_props)
            .expect("add outerBranch2");

        // Step 12: outerChoice: branches [outerBranch1, outerBranch2]
        // Remains unresolved while `inner_choice` executes, allowing fallback to `outerBranch2`.
        let outer_choice = CompiledChoice {
            branches: alloc::vec![outer_b1_id, outer_b2_id],
        };
        let outer_choice_id = builder
            .add_term(QName::local("outer_choice"), TermKind::Choice(outer_choice))
            .expect("add outer_choice");

        // Step 13: root sequence containing discrim1, discrim2, outerChoice.
        // `discrim1` and `discrim2` remain committed in the infoset during `outer_choice` backtracking.
        let root_seq = CompiledSequence {
            members: alloc::vec![d1_id, d2_id, outer_choice_id],
        };
        let root_seq_id = builder
            .add_term(QName::local("root_seq"), TermKind::Sequence(root_seq))
            .expect("add root_seq");

        // Wrap `root_seq` in `root` and compile semantic schema.
        let root_elem = CompiledElement {
            name: QName::local("root"),
            type_ir: CompiledType::Complex(root_seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term(QName::local("root"), TermKind::Element(root_elem))
            .expect("add root");
        builder.set_root(root_id);
        let schema = builder.build_semantic().expect("build schema");

        // Step 14: Parse input data "tfa" (3 bytes: 't' -> discrim1, 'f' -> discrim2, 'a' -> choice).
        let data = b"tfa";
        let src = SliceByteSource::new(data);
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut parser = ParserEngine::new(&schema, &mut reader);

        // Step 15: Verify that backtracking from inner choice to outer choice succeeded.
        // Resulting infoset must contain `discrim1`, `discrim2`, and `outerBranch2` (not `innerBranch2`
        // and no partial speculative nodes from `innerBranch1` / `outerBranch1`).
        let doc = parser.parse_document().expect("parse document with multiple discriminators");
        let root = doc.root.expect("root element");
        assert_eq!(root.name.local_name, "root");
        // Strictly 3 children confirm speculative `outerBranch1` / `innerBranch1` state was rolled back.
        assert_eq!(root.children.len(), 3);
        // Confirm child 0 is `discrim1`, child 1 is `discrim2`, and child 2 is `outerBranch2`.
        // Note: `innerBranch2` must NOT appear because `s1` resolved `inner_choice` before `s2` failed.
        assert!(matches!(root.children.first(), Some(InfosetNode::Element(e)) if e.name.local_name == "discrim1"));
        // Verify second child is `discrim2`.
        assert!(matches!(root.children.get(1), Some(InfosetNode::Element(e)) if e.name.local_name == "discrim2"));
        // Verify third child is fallback `outerBranch2` from the outer choice.
        assert!(matches!(root.children.get(2), Some(InfosetNode::Element(e)) if e.name.local_name == "outerBranch2"));
    }

    /// Verifies Wave PU-13 occurrence-loop termination guards, empty-slot skipping, and `occursIndex`/`contentLength` interactions.
    ///
    /// Aggregates six regression scenarios ensuring finite termination and spec-compliant array indexing:
    ///
    /// - **`P0-8a` (`stopValue` zero-length pattern guard)**: `lengthKind="pattern"` with `"[a-z]*"`
    ///   against `"123"` matches zero characters; the array loop terminates instead of spinning on
    ///   zero-progress `stopValue` checks and surfaces `DFDLErrorKind::Parse`.
    /// - **`P0-8b` (`separator="%ES;"` + nillable `%ES;` guard)**: an unbounded array of zero-length
    ///   nillable `%ES;` items with `%ES;` separator against `"x"` stops cleanly with leftover-data
    ///   `DFDLErrorKind::Parse`.
    /// - **`P0-8c` (unordered sequence `%ES;` nillable guard)**: `SequenceKind::Unordered` with
    ///   `SeparatorSuppressionPolicy::Never` and zero-length nillable `%ES;` array against `"xyz"`
    ///   terminates with `DFDLErrorKind::Parse`.
    /// - **`P1-8` (`AnyEmpty` non-string slot skipping)**: both `OccursCountKind::Implicit` and
    ///   `OccursCountKind::Parsed` skip interior empty slots in `"1,,,2"` to yield `` `[1, 2]` ``.
    /// - **`P1-11`, `P1-12`, & `P2-6` (`contentLength`, `occursIndex`, and zero-max IVC)**:
    ///   - `occursCount="{ dfdl:contentLength(.., 'bytes') }"` inside an `Explicit`-length complex
    ///     parent fails with `DFDLErrorKind::SchemaDefinition` (circular enclosing length), whereas
    ///     inside a `Prefixed` parent (1-byte length prefix `2`) it resolves to `2`.
    ///   - `dfdl:occursIndex()` on `urn:main:item` ignores a hidden local `item` and a sibling
    ///     `urn:other:item`, returning `1` and `2`.
    ///   - A non-represented `inputValueCalc` element (`zero_fixed`) with `minOccurs=0`, `maxOccurs=0`,
    ///     and `occursCountKind="fixed"` produces `0` occurrences.
    ///
    /// # Schema Layout (`P1-11`, `P1-12`, & `P2-6`)
    ///
    /// ```text
    /// box (Explicit 2B -> SchemaDefinition | Prefixed 1B u8 -> 2B content)
    ///  └─ inseq
    ///      ├─ item (local, hidden=true, 1B binary int)
    ///      ├─ o:item (urn:other, 1B binary int)
    ///      ├─ m:item (urn:main, occursCount={dfdl:contentLength(..,'bytes')}, IVC={dfdl:occursIndex()})
    ///      └─ zero_fixed (Fixed min=0 max=0, IVC={99})
    /// ```
    ///
    /// # Sub-Case Error & Infoset Expectations
    ///
    /// - `P0-8a`: `DFDLErrorKind::Parse` (zero-length `[a-z]*` pattern cannot advance toward `"END"`).
    /// - `P0-8b`: `DFDLErrorKind::Parse` (unbounded `%ES;` nil with `%ES;` separator halts before `"x"`).
    /// - `P0-8c`: `DFDLErrorKind::Parse` (unordered `%ES;` nil halts before `"xyz"`).
    /// - `P1-8`: `` `[Int(1), Int(2)]` `` for both `Implicit` and `Parsed` on `"1,,,2"`.
    /// - `P1-11` (`Explicit`): `DFDLErrorKind::SchemaDefinition` (circular ancestor length).
    /// - `P1-11` / `P1-12` / `P2-6` (`Prefixed`): `` `[o:item, m:item=1, m:item=2]` `` (`hid_item` stripped, `zero_fixed` omitted).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`lengthKind="prefixed"`)
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`lengthKind="pattern"`)
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nil Representation `%ES;`)
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Ordered vs Unordered Sequences)
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (`SeparatorSuppressionPolicy`)
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind`: `fixed`, `implicit`, `parsed`, `expression`, `stopValue`)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`inputValueCalc`)
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:contentLength` Enclosing Restrictions)
    /// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227) (`dfdl:occursIndex`)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Circular Expression / Enclosing Length Rules)
    #[test]
    fn test_wave_pu13_occurs_and_loop_guards() {
        use dfdl_core::infoset::ElementState;
        use dfdl_core::schema::types::{LengthKind, LengthUnits, NilKind, OccursCountKind, Representation, SeparatorSuppressionPolicy, SequenceKind};
        use dfdl_hir::ir::{CompiledElement, CompiledSequence, CompiledType};

        // P0-8a: finite-maxOccurs stopValue with 0-length pattern terminates cleanly instead of infinite loop.
        // Pattern "[a-z]*" can match an empty string at position 0 of "123" on every iteration.
        // Without a zero-progress guard, `OccursCountKind::StopValue` would repeat until `max_occurs`
        // (or forever if unbounded) without ever advancing toward `"END"`.
        let mut b_sv = SchemaBuilder::new();
        // Configure text element with StopValue occurrence mode and regex pattern length.
        let mut sv_props = ResolvedProperties {
            representation: Representation::Text,
            occurs_count_kind: OccursCountKind::StopValue,
            length_kind: LengthKind::Pattern,
            ..Default::default()
        };
        // Pattern `[a-z]*` accepts empty string (`*`), while stop sentinel `"END"` never appears.
        sv_props.ext_mut().length_pattern = Some("[a-z]*".into());
        sv_props.ext_mut().occurs_stop_value = Some("END".into());
        // Bounded array (`max_occurs: Some(5)`) waiting for stopValue "END".
        // `min_occurs: 0` permits empty array; loop guard must abort once 0-length match makes no progress.
        let sv_item = b_sv
            .add_term_with_props(
                QName::local("it"),
                TermKind::Element(CompiledElement {
                    // Array member `it` has text string type.
                    name: QName::local("it"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // `min_occurs: 0` so zero matched items before stopValue would be valid if EOF/stop matched.
                    min_occurs: 0,
                    // Finite `max_occurs: 5` tests that even bounded stopValue arrays guard against 0-length loops.
                    max_occurs: Some(5),
                    // Non-nillable scalar/array item with no default.
                    is_nillable: false,
                    default_value: None,
                }),
                sv_props,
            )
            .unwrap();
        // Sequence holding the stopValue-terminated `it` array.
        let sv_seq = b_sv
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    // Single repeating element member `sv_item`.
                    members: vec![sv_item],
                }),
            )
            .unwrap();
        // Scalar root element wrapping `seq`.
        let sv_root = b_sv
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(sv_seq),
                    // Root element occurs strictly once (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Register root and compile semantic schema.
        b_sv.set_root(sv_root);
        let sch_sv = b_sv.build_semantic().unwrap();
        // Feed non-matching bytes "123": must terminate and return DFDLErrorKind::Parse
        // because `"END"` is never reached and bit offset remains 0.
        let mut r_sv = BitReader::new(
            SliceByteSource::new(b"123"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Zero-length match without advancing fails stopValue termination -> Parse error.
        let err_sv = ParserEngine::new(&sch_sv, &mut r_sv).parse_document().unwrap_err();
        // Confirm failure is a Parse error rather than hang or panic.
        assert_eq!(err_sv.kind, DFDLErrorKind::Parse);

        // P0-8b: separator="%ES;" with nillable %ES; unbounded array terminates.
        // Without a zero-progress guard, both the %ES; separator and %ES; nil consume 0 bits per iteration,
        // causing an unbounded `Implicit` array to spin forever at bit offset 0.
        let mut b_es = SchemaBuilder::new();
        // Define unbounded nillable 0-byte string element whose nilValue is empty string `%ES;`.
        // `length: Some(0)` + `nil_value_prop: Some("%ES;")` matches empty representation at any bit offset.
        let es_item = b_es
            .add_term_with_props(
                QName::local("it"),
                TermKind::Element(CompiledElement {
                    name: QName::local("it"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 0,
                    // Unbounded array relies on bit-progress guard when separator and nil are both `%ES;`.
                    max_occurs: None,
                    // Nillable enables `%ES;` literal-value nil matching on empty slices.
                    is_nillable: true,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    // Zero explicit byte length ensures every speculative probe starts and ends at bit 0.
                    length_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(0)),
                    length: Some(0),
                    length_units: LengthUnits::Bytes,
                    // Literal `%ES;` nilValue matches empty 0-byte content.
                    nil_kind: NilKind::LiteralValue,
                    nil_value_prop: Some("%ES;".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        // Enclosing sequence uses `%ES;` (empty string) as its separator.
        // Because `%ES;` consumes 0 bits, repeated occurrences cannot advance the reader.
        let es_seq = b_es
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![es_item],
                }),
                ResolvedProperties {
                    // Empty-string separator `%ES;` adds zero separator bytes between occurrences.
                    separator_prop: Some(dfdl_core::schema::types::DfdlProp::Constant("%ES;".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        // Scalar root element wrapping `es_seq`.
        let es_root = b_es
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(es_seq),
                    // Root element occurs strictly once (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Compile schema for `%ES;` separator/nil loop-guard test.
        b_es.set_root(es_root);
        let sch_es = b_es.build_semantic().unwrap();
        // Input `"x"` leaves 1 unconsumed byte after the zero-length array stops.
        let mut r_es = BitReader::new(
            SliceByteSource::new(b"x"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Must terminate instead of looping infinitely, returning Left-over-data Parse error.
        let err_es = ParserEngine::new(&sch_es, &mut r_es)
            .parse_document()
            .unwrap_err();
        // Confirm failure is classified as a Parse error (unconsumed trailing data).
        assert_eq!(err_es.kind, DFDLErrorKind::Parse);

        // P0-8c: Unordered sequence with nillable %ES; unbounded array before non-matching bytes terminates.
        // Exercises the unordered-sequence outer loop progress check with SeparatorSuppressionPolicy::Never.
        let mut b_un = SchemaBuilder::new();
        // Unbounded nillable 0-byte string element matching `%ES;` at bit position 0.
        // Models a pathological unordered member that succeeds with 0 bits consumed.
        let un_item = b_un
            .add_term_with_props(
                QName::local("it"),
                TermKind::Element(CompiledElement {
                    name: QName::local("it"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 0,
                    // Unbounded unordered member could otherwise re-match infinitely at offset 0.
                    max_occurs: None,
                    // Nillable with `%ES;` matches 0-byte region at start of stream.
                    is_nillable: true,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    // Zero explicit byte length yields 0 bits consumed per match.
                    length_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(0)),
                    length: Some(0),
                    length_units: LengthUnits::Bytes,
                    nil_kind: NilKind::LiteralValue,
                    nil_value_prop: Some("%ES;".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        // Unordered sequence with `Never` suppression policy; must detect zero bit advancement.
        // Unordered sequences repeatedly probe members until no member advances bit position.
        let un_seq = b_un
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![un_item],
                }),
                ResolvedProperties {
                    // `Unordered` enables round-robin speculative branch selection over `members`.
                    sequence_kind: SequenceKind::Unordered,
                    // `Never` disables empty-occurrence suppression.
                    separator_suppression_policy: SeparatorSuppressionPolicy::Never,
                    ..Default::default()
                },
            )
            .unwrap();
        // Scalar root element wrapping `un_seq`.
        let un_root = b_un
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(un_seq),
                    // Root element occurs strictly once (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Compile unordered-sequence schema.
        b_un.set_root(un_root);
        let sch_un = b_un.build_semantic().unwrap();
        // Unconsumed "xyz" triggers leftover-data DFDLErrorKind::Parse once the array stops.
        let mut r_un = BitReader::new(
            SliceByteSource::new(b"xyz"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Parse must exit the unordered loop cleanly and fail on trailing `"xyz"`.
        let err_un = ParserEngine::new(&sch_un, &mut r_un)
            .parse_document()
            .unwrap_err();
        // Confirm trailing unconsumed input produces DFDLErrorKind::Parse.
        assert_eq!(err_un.kind, DFDLErrorKind::Parse);

        // P1-8: Unbounded and parsed non-string arrays skip interior empty slots under anyEmpty.
        // Input "1,,,2" has two empty slots between '1' and '2'; both Implicit and Parsed must
        // suppress those empty `xs:int` slots rather than failing on empty text integer parsing.
        // Loop verifies identical suppression behavior across `Implicit` and `Parsed` occurrence modes.
        // Note: `min_occurs: 0` + `AnyEmpty` instructs the parser not to materialize empty elements
        // when a separator is immediately followed by another separator without content.
        for ock in [OccursCountKind::Implicit, OccursCountKind::Parsed] {
            let mut b8 = SchemaBuilder::new();
            // Delimited `xs:int` element `n` parameterized by `occurs_count_kind` (`Implicit` or `Parsed`).
            // Empty slot `""` between consecutive `,` delimiters cannot parse as `xs:int` if materialized.
            let n_id = b8
                .add_term_with_props(
                    QName::local("n"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("n"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        // Optional unbounded integer array (`[0..*]`).
                        min_occurs: 0,
                        max_occurs: None,
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        // Delimited by enclosing `,` separator; empty slots have 0 characters.
                        length_kind: LengthKind::Delimited,
                        occurs_count_kind: ock,
                        ..Default::default()
                    },
                )
                .unwrap();
            // Comma-separated sequence with `AnyEmpty` suppression policy.
            // `AnyEmpty` suppresses any empty occurrence regardless of trailing/interior position.
            let seq8 = b8
                .add_term_with_props(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        members: vec![n_id],
                    }),
                    ResolvedProperties {
                        // Comma separator defines 4 slots in `"1,,,2"`: `"1"`, `""`, `""`, `"2"`.
                        separator_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(",".into())),
                        separator_suppression_policy: SeparatorSuppressionPolicy::AnyEmpty,
                        ..Default::default()
                    },
                )
                .unwrap();
            // Scalar root element wrapping `seq8`.
            let r8 = b8
                .add_term(
                    QName::local("root"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("root"),
                        type_ir: CompiledType::Complex(seq8),
                        // Root element occurs strictly once (`[1..1]`).
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            // Set root and compile schema for the current `occursCountKind`.
            b8.set_root(r8);
            let sch8 = b8.build_semantic().unwrap();
            // Feed `"1,,,2"` containing two consecutive empty comma-delimited slots.
            let mut br8 = BitReader::new(
                SliceByteSource::new(b"1,,,2"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Parse should succeed without error for both `Implicit` and `Parsed`.
            let doc8 = ParserEngine::new(&sch8, &mut br8).parse_document().unwrap();
            let ch = &doc8.root.as_ref().unwrap().children;
            // Expect exactly [1, 2] with the two interior empty slots suppressed.
            assert_eq!(ch.len(), 2);
            // Verify the two surviving elements carry integer values 1 and 2.
            match (&ch[0], &ch[1]) {
                (InfosetNode::Element(a), InfosetNode::Element(b)) => {
                    // Slot 0 holds `"1"` -> `Int(1)`.
                    assert_eq!(a.state, ElementState::Value(DfdlValue::Int(1)));
                    // Slot 3 holds `"2"` -> `Int(2)` (slots 1 and 2 were suppressed).
                    assert_eq!(b.state, ElementState::Value(DfdlValue::Int(2)));
                }
            }
        }

        // P1-11, P1-12 & P2-6:
        // - occursCount="{ dfdl:contentLength(.., 'bytes') }" inside explicit vs prefixed complex parent.
        // - occursIndex() ignores hidden-group element sharing same local name & different-NS sibling.
        // - non-represented IVC fixed min=0, max=0 produces 0 occurrences.
        // Helper closure `build_b11_box(is_explicit)` constructs a test `SemanticSchema` whose root
        // `box` uses either `LengthKind::Explicit(2B)` (when `true`) or `LengthKind::Prefixed(1B u8)`
        // (when `false`), while keeping the inner sequence (`hid_item`, `other_ns_item`, `vis_item`,
        // `ivc_zero`) identical across both variants.
        let build_b11_box = |is_explicit: bool| -> dfdl_core::schema::semantic::SemanticSchema {
            let mut b11 = SchemaBuilder::new();
            // Hidden 1-byte item sharing local name "item"; must not shift `occursIndex()` for `urn:main:item`.
            // Consumes 1 byte from the wire stream but is stripped from the final public infoset.
            let hid_item = b11
                .add_term_with_props(
                    QName::local("item"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("item"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        // Required 1-byte binary integer inside hidden group context.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        // 1-byte binary integer hidden from public infoset (`is_hidden: true`).
                        representation: Representation::Binary,
                        length_kind: LengthKind::Explicit,
                        length_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(1)),
                        length: Some(1),
                        length_units: LengthUnits::Bytes,
                        is_hidden: true,
                        ..Default::default()
                    },
                )
                .unwrap();
            // Foreign-namespace 1-byte sibling `o:item` (`urn:other`); must also not count toward `m:item` index.
            // Shares local name `"item"` with `m:item` (`urn:main`) to verify QName namespace matching.
            let other_ns_item = b11
                .add_term_with_props(
                    QName::with_namespace("urn:other", "item", Some("o")),
                    TermKind::Element(CompiledElement {
                        name: QName::with_namespace("urn:other", "item", Some("o")),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        // Required 1-byte scalar sibling in `urn:other` namespace.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        // 1-byte binary integer occupying the second content byte of `box`.
                        representation: Representation::Binary,
                        length_kind: LengthKind::Explicit,
                        length_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(1)),
                        length: Some(1),
                        length_units: LengthUnits::Bytes,
                        ..Default::default()
                    },
                )
                .unwrap();
            // Visible target array `m:item` (`urn:main`) whose count equals enclosing `box` contentLength
            // and whose value equals 1-based `dfdl:occursIndex()`.
            // Uses `inputValueCalc` so each occurrence consumes 0 wire bits while computing its index.
            let vis_item = b11
                .add_term_with_props(
                    QName::with_namespace("urn:main", "item", Some("m")),
                    TermKind::Element(CompiledElement {
                        name: QName::with_namespace("urn:main", "item", Some("m")),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        // Unbounded array whose exact iteration count comes from `occurs_count_prop`.
                        min_occurs: 0,
                        max_occurs: None,
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        // Expression mode evaluates `occursCount` before spawning array occurrences.
                        occurs_count_kind: OccursCountKind::Expression,
                        // Dynamic occursCount queries parent `box` byte length via `..`.
                        // Static fallback closure rejects non-numeric literals; runtime evaluates the expression.
                        occurs_count_prop: Some(
                            dfdl_core::schema::types::DfdlProp::parse_with(
                                "{ dfdl:contentLength(.., 'bytes') }",
                                |s| s.parse::<usize>().map_err(|_| DFDLError::new_static(DFDLErrorKind::SchemaDefinition, "bad")),
                            )
                            .unwrap(),
                        ),
                        // Computed value records the 1-based array occurrence index for `m:item`.
                        input_value_calc_prop: Some(
                            dfdl_core::schema::types::DfdlProp::parse_str("{ dfdl:occursIndex() }").unwrap(),
                        ),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Non-represented `inputValueCalc` element with `max_occurs: Some(0)` must emit 0 nodes.
            // Guards against evaluating IVC when `occursCountKind="fixed"` and `maxOccurs=0`.
            let ivc_zero = b11
                .add_term_with_props(
                    QName::local("zero_fixed"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("zero_fixed"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        // Both minOccurs and maxOccurs are 0 -> fixed count is 0.
                        min_occurs: 0,
                        max_occurs: Some(0),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        occurs_count_kind: OccursCountKind::Fixed,
                        // Constant 99 would appear in infoset if `max_occurs: Some(0)` were not honored.
                        input_value_calc_prop: Some(
                            dfdl_core::schema::types::DfdlProp::parse_str("{ 99 }").unwrap(),
                        ),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Sequence places `hid_item` and `o:item` ahead of `m:item` to test index isolation.
            let inner_seq11 = b11
                .add_term(
                    QName::local("inseq"),
                    TermKind::Sequence(CompiledSequence {
                        members: vec![hid_item, other_ns_item, vis_item, ivc_zero],
                    }),
                )
                .unwrap();
            // Toggle enclosing `box` between Explicit(2B) and Prefixed(1B unsignedByte prefix).
            let box_props = if is_explicit {
                // Explicit 2-byte length on `box`.
                ResolvedProperties {
                    length_kind: LengthKind::Explicit,
                    length_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(2)),
                    length: Some(2),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                }
            } else {
                // Prefixed length using a 1-byte unsigned binary prefix (`xs:unsignedByte`).
                // Descriptor specifies an unsigned 1-byte binary length header excluding itself from contentLength.
                ResolvedProperties {
                    length_kind: LengthKind::Prefixed,
                    length_units: LengthUnits::Bytes,
                    prefix_length_type: Some(alloc::boxed::Box::new(
                        dfdl_core::schema::common::PrefixLengthDescriptor {
                            // Prefix simple type is 1-byte unsigned binary integer (`xs:unsignedByte`).
                            name: alloc::string::String::from("xs:unsignedByte"),
                            representation: Representation::Binary,
                            // Prefix itself occupies 1 byte in Bytes units.
                            length: Some(1),
                            length_units: LengthUnits::Bytes,
                            // No range restriction facets or padding on binary prefix.
                            min_inclusive: None,
                            max_inclusive: None,
                            pad_char: None,
                            // Unsigned prefix value directly equals content byte count.
                            is_signed: false,
                            // Binary prefix has no text encoding and inherits default byte/bit order.
                            encoding: None,
                            byte_order: None,
                            bit_order: None,
                            nested: None,
                            ..Default::default()
                        },
                    )),
                    ..Default::default()
                }
            };
            // Complex root element `box` containing `inseq`.
            let box11 = b11
                .add_term_with_props(
                    QName::local("box"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("box"),
                        type_ir: CompiledType::Complex(inner_seq11),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    box_props,
                )
                .unwrap();
            // Set `box` as root and compile semantic schema.
            b11.set_root(box11);
            b11.build_semantic().unwrap()
        };
        // Explicit-length enclosing complex element skips `enclosing_lengths` fast-path and fails
        // circularity check with SchemaDefinition when queried via `dfdl:contentLength(.., 'bytes')`.
        // Per DFDL §18.5.3 / §18.6, an element cannot query the explicit length of an ancestor whose
        // parsed content evaluation is still active unless that length was established upfront (e.g., Prefixed).
        let sch11 = build_b11_box(true);
        let mut br11_explicit = BitReader::new(
            SliceByteSource::new(&[10, 20]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Assert parsing rejects circular `contentLength(..)` on explicit-length `box`.
        let err11 = ParserEngine::new(&sch11, &mut br11_explicit)
            .parse_document()
            .unwrap_err();
        // Verify SchemaDefinition error is surfaced per DFDL §18.5.3 / §18.6.
        assert_eq!(err11.kind, DFDLErrorKind::SchemaDefinition);

        // Prefixed enclosing complex element (`[2, 10, 20]`, prefix=2 bytes) exposes contentLength=2
        // to its children, producing 2 occurrences of `m:item` with `occursIndex()` values 1 and 2.
        // Byte breakdown:
        // - byte 0 (`2`): `xs:unsignedByte` length prefix -> `box` contentLength = 2 bytes.
        // - byte 1 (`10`): consumed by hidden `item` (excluded from public infoset & `occursIndex`).
        // - byte 2 (`20`): consumed by `o:item` (`urn:other`, distinct namespace from `m:item`).
        // - `m:item`: `occursCount = 2`, emitting `Int(1)` and `Int(2)` via `inputValueCalc`.
        // - `zero_fixed`: `max_occurs = Some(0)` -> 0 nodes emitted.
        let sch11_pfx = build_b11_box(false);
        let mut br11 = BitReader::new(
            SliceByteSource::new(&[2, 10, 20]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Parse prefixed `box`: byte 0 (`2`) sets contentLength=2, byte 1 (`10`) -> `hid_item`, byte 2 (`20`) -> `o:item`.
        let doc11 = ParserEngine::new(&sch11_pfx, &mut br11).parse_document().unwrap();
        let ch11 = &doc11.root.as_ref().unwrap().children;
        // Hidden item is stripped at document finalization, leaving 1 other-ns + 2 vis_item (occursCount = 2, occursIndex = 1, 2) + 0 zero_fixed!
        // Thus `ch11` contains `[o:item, m:item=1, m:item=2]`.
        assert_eq!(ch11.len(), 3);
        // Confirm `m:item[1]` == 1 and `m:item[2]` == 2 despite preceding `hid_item` and `o:item`.
        match (&ch11[1], &ch11[2]) {
            (InfosetNode::Element(v1), InfosetNode::Element(v2)) => {
                // First `m:item` occurrence gets `occursIndex() == 1`.
                assert_eq!(v1.state, ElementState::Value(DfdlValue::Int(1)));
                // Second `m:item` occurrence gets `occursIndex() == 2`.
                assert_eq!(v2.state, ElementState::Value(DfdlValue::Int(2)));
            }
        }
    }

