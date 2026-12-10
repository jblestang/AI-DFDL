use super::*;

#[test]
fn dual_sizes_extracted() {
    assert_eq!(extract_dual_grouping_sizes("#,##,###,####"), (Some(4), Some(3)));
    assert_eq!(extract_dual_grouping_sizes("#,###.00"), (Some(3), Some(3)));
    assert_eq!(extract_dual_grouping_sizes("####"), (None, None));
}

/// Valid and invalid inputs for primary=4, secondary=3.
#[test]
fn dual_grouping_validation() {
    let g = Some((4, 3));
    assert_eq!(
        validate_and_clean_integer_grouping("123,123,1234", ",", g).as_deref(),
        Some("1231231234")
    );
    assert!(validate_and_clean_integer_grouping("123,1234,1234", ",", g).is_none());
    assert!(validate_and_clean_integer_grouping("1234,123,1234", ",", g).is_none());
}

/// Whitespace literals in the pattern's affixes consume the data's outer whitespace.
#[test]
fn strict_parse_accepts_whitespace_affixes() {
    let pat = Some("    0000    ");
    let t = TextTrimKind::None;
    assert_eq!(parse_strict_int_i64("    0052    ", pat, ".", ",", None, t), Some(52));
    assert_eq!(parse_strict_int_i64("    52    ", pat, ".", ",", None, t), Some(52));
    assert_eq!(parse_strict_uint_u64("    0052    ", pat, ".", ",", None, t), Some(52));
    let f = parse_strict_f64("    0052    ", pat, ".", ",", Default::default());
    assert_eq!(f, Some(52.0));
    // Without whitespace in the pattern affixes, stray outer whitespace is still rejected.
    assert_eq!(parse_strict_int_i64(" 52 ", Some("0000"), ".", ",", None, t), None);
}

/// Verifies that a pattern ending with a decimal point outputs the custom decimal separator.
#[test]
fn test_format_text_number_decimal_separator_always_shown() {
    use crate::infoset::DfdlValue;
    let val = DfdlValue::Int(5);
    let res = format_text_number(&val, Some("'$'#0."), "^", ",", None, Default::default());
    assert_eq!(res, "$5^");

    let val_dec = DfdlValue::Decimal(alloc::string::String::from("5"));
    let res_dec = format_text_number(&val_dec, Some("'$'#0."), "^", ",", None, Default::default());
    assert_eq!(res_dec, "$5^");
}
/// Default ICU behaviour is half-even rounding, never truncation (DFDL §13.7.1.4).
#[test]
fn test_format_text_number_rounds_instead_of_truncating() {
    use crate::schema::ir::TextNumberRoundingMode::*;
    assert_eq!(fmt("0.129", "0.00", RoundHalfEven, None), "0.13");
    assert_eq!(fmt("0.125", "0.00", RoundHalfEven, None), "0.12");
    assert_eq!(fmt("10.9", "####", RoundHalfEven, None), "11");
    assert_eq!(fmt("0.129", "0.00", RoundDown, None), "0.12");
    assert_eq!(fmt("9.999", "0.00", RoundHalfEven, None), "10.00");
}

/// Explicit and pattern-implied rounding increments (e.g. `0.020` => step 0.02).
#[test]
fn test_format_text_number_rounding_increment() {
    use crate::schema::ir::TextNumberRoundingMode::*;
    assert_eq!(fmt("0.128", "#,##0.020", RoundHalfEven, Some("0.02")), "0.120");
    assert_eq!(fmt("0.128", "#,##0.020", RoundHalfEven, None), "0.120");
    assert_eq!(fmt("1235.5", "##00", RoundHalfEven, Some("1")), "1236");
}

/// Scientific patterns accept E-notation input, small magnitudes and round the mantissa.
#[test]
fn test_format_text_number_scientific_rounding() {
    use crate::schema::ir::TextNumberRoundingMode::*;
    assert_eq!(fmt("8.6E-200", "0.0#E+000", RoundHalfEven, Some("1")), "9.0E-200");
    assert_eq!(fmt("0.00123", "0.00E0", RoundHalfEven, None), "1.23E-3");
    assert_eq!(fmt("9.996", "0.00E0", RoundHalfEven, None), "1.00E1");
}

/// Verifies that numbers with unauthorized '.' are rejected when textStandardDecimalSeparator is not '.'.
#[test]
fn test_reject_unauthorized_dot_when_decimal_sep_is_non_dot() {
    let t = TextTrimKind::None;
    // Colon is decimal separator; '5.00' contains unauthorized dot and must be rejected.
    assert!(normalize_text_number("5.00", Some("0.00"), ":", ",", None, t).is_none());
    assert!(parse_flexible_f64_with_props("5.00", ":", ",", None, None, None, false).is_none());

    // '5:00' contains valid decimal separator and must succeed.
    assert_eq!(
        normalize_text_number("5:00", Some("0.00"), ":", ",", None, t),
        Some((false, alloc::string::String::from("5.00")))
    );
    assert_eq!(
        parse_flexible_f64_with_props("5:00", ":", ",", None, None, None, false),
        Some(5.0)
    );
}

#[test]
fn test_apply_virtual_decimal_and_scaling() {
    // V virtual decimal
    assert_eq!(apply_virtual_decimal_and_scaling("123", "##0V00;-##0V00"), "1.23");
    assert_eq!(apply_virtual_decimal_and_scaling("5", "##0V00"), "0.05");
    assert_eq!(apply_virtual_decimal_and_scaling("999999999", "######0V00"), "9999999.99");

    // P on left: implied zeros after decimal point
    assert_eq!(apply_virtual_decimal_and_scaling("123", "PP000;-PP000"), "0.00123");

    // P on right: implied trailing zeros
    assert_eq!(apply_virtual_decimal_and_scaling("123", "##0PP+;##0PP-"), "12300");

    // Affixes with P on right
    let (pos_pre, pos_suf, _, _) = extract_pattern_affixes("##0PP+");
    assert_eq!(pos_pre, "");
    assert_eq!(pos_suf, "+");

    let (neg_pre, neg_suf, _, _) = extract_pattern_affixes("##0PP-");
    assert_eq!(neg_pre, "");
    assert_eq!(neg_suf, "-");

    // Normalization of 123- with ##0PP+;##0PP-
    let t = TextTrimKind::None;
    assert_eq!(
        normalize_text_number("123-", Some("##0PP+;##0PP-"), ".", ",", None, t),
        Some((true, alloc::string::String::from("12300")))
    );

    // Explicit decimal point with V/P must be rejected
    assert!(normalize_text_number("1.23", Some("##0V00"), ".", ",", None, t).is_none());
    assert!(normalize_text_number("1.23", Some("PP000"), ".", ",", None, t).is_none());

    // Flexible i64 and u64 parsing with hex and floats (lines 38, 56, 59-62)
    assert_eq!(parse_flexible_int_i64("-0x10"), Some(-16));
    assert_eq!(parse_flexible_uint_u64("0x20"), Some(32));
    assert_eq!(parse_flexible_uint_u64("42.000"), Some(42));
    assert_eq!(parse_flexible_uint_u64("42.001"), None);

    // Flexible f64 with +INF, -INF, and positive sign (lines 114-115, 121, 131)
    assert_eq!(parse_flexible_f64_with_props("+INF", ".", ",", Some("INF"), None, None, false), Some(f64::INFINITY));
    assert_eq!(parse_flexible_f64_with_props("-INF", ".", ",", Some("INF"), None, None, false), Some(f64::NEG_INFINITY));
    assert_eq!(parse_flexible_f64_with_props("+42.5", ".", ",", None, None, None, false), Some(42.5));

    // Grouping separator removal and exponential notation normalization (lines 136, 164, 168-179)
    assert_eq!(parse_flexible_f64_with_props("1,234.56", ".", ",", None, None, None, false), Some(1234.56));
    assert_eq!(parse_flexible_f64_with_props("1.23+04", ".", ",", None, None, Some(""), false), Some(12300.0));
    assert_eq!(parse_flexible_f64_with_props("1.23e02", ".", ",", None, None, Some("e"), false), Some(123.0));
}

/// Tests additional number parsing branches including pattern pad positions,
/// head and tail trimming, empty strings, and affix sign variations.
///
/// Verifies that:
/// 1. Pattern pad escapes in prefix and suffix positions (`AfterPrefix`, `BeforeSuffix`, `AfterSuffix`) are extracted and stripped.
/// 2. `normalize_text_number` correctly applies `TextTrimKind::Head` and `TextTrimKind::Tail`.
/// 3. Completely trimmed strings or empty inputs yield `None`.
/// 4. Negative subpatterns with parentheses reject plain leading minus signs.
/// 5. Trailing signs (`+` and `-`) are stripped correctly with and without positive patterns.
#[test]
fn test_numbers_parser_extended_coverage() {
    // 1. Pattern pad positions (lines 356-382)
    let (_, _, _, pad_after_pre) = extract_pattern_affixes("ABC*_##0");
    assert_eq!(pad_after_pre, Some(('_', PatternPadPos::AfterPrefix)));
    assert_eq!(
        normalize_text_number("ABC___42", Some("ABC*_##0"), ".", ",", None, TextTrimKind::None),
        Some((false, alloc::string::String::from("42")))
    );

    let (_, _, _, pad_before_suf) = extract_pattern_affixes("##0*_DEF");
    assert_eq!(pad_before_suf, Some(('_', PatternPadPos::BeforeSuffix)));
    assert_eq!(
        normalize_text_number("42___DEF", Some("##0*_DEF"), ".", ",", None, TextTrimKind::None),
        Some((false, alloc::string::String::from("42")))
    );

    let (_, _, _, pad_after_suf) = extract_pattern_affixes("##0DEF*_");
    assert_eq!(pad_after_suf, Some(('_', PatternPadPos::AfterSuffix)));
    assert_eq!(
        normalize_text_number("42DEF___", Some("##0DEF*_"), ".", ",", None, TextTrimKind::None),
        Some((false, alloc::string::String::from("42")))
    );

    // 2. Text trimming head and tail (lines 414, 417, 426)
    assert_eq!(
        normalize_text_number("**123", None, ".", ",", Some("*"), TextTrimKind::Head),
        Some((false, alloc::string::String::from("123")))
    );
    assert_eq!(
        normalize_text_number("123**", None, ".", ",", Some("*"), TextTrimKind::Tail),
        Some((false, alloc::string::String::from("123")))
    );
    assert_eq!(
        normalize_text_number("****", None, ".", ",", Some("*"), TextTrimKind::Head),
        None
    );

    // 3. Negative pattern with parentheses rejecting leading minus (line 452)
    assert_eq!(
        normalize_text_number("-123", Some("#,##0;(#,##0)"), ".", ",", None, TextTrimKind::None),
        None
    );

    // 4. Trailing sign variations (lines 465-468, 480-485)
    assert_eq!(
        normalize_text_number("123-", Some("#,##0"), ".", ",", None, TextTrimKind::None),
        Some((true, alloc::string::String::from("123")))
    );
    assert_eq!(
        normalize_text_number("123+", Some("#,##0"), ".", ",", None, TextTrimKind::None),
        Some((false, alloc::string::String::from("123")))
    );
    assert_eq!(
        normalize_text_number("456-", None, ".", ",", None, TextTrimKind::None),
        Some((true, alloc::string::String::from("456")))
    );
    assert_eq!(
        normalize_text_number("456+", None, ".", ",", None, TextTrimKind::None),
        Some((false, alloc::string::String::from("456")))
    );

    // 5. Empty inputs to flexible integer parsers (lines 53, 70)
    assert_eq!(parse_flexible_int_i64(""), None);
    assert_eq!(parse_flexible_uint_u64(""), None);

    // 6. parse_flexible_f64_with_props infinity representation, grouping separator, and exponent reps (lines 114-181)
    assert_eq!(parse_flexible_f64_with_props("+Infinity", ".", ",", Some("NaN"), Some("Infinity"), None, true), Some(f64::INFINITY));
    assert_eq!(parse_flexible_f64_with_props("-Infinity", ".", ",", Some("NaN"), Some("Infinity"), None, true), Some(f64::NEG_INFINITY));
    assert_eq!(parse_flexible_f64_with_props("1,234.5", ".", ",", None, None, None, false), Some(1234.5));
    assert_eq!(parse_flexible_f64_with_props("1.2x3", ".", ",", None, None, Some("x"), false), Some(1200.0));
    // empty exponent representation directly signaled by '+'
    assert_eq!(parse_flexible_f64_with_props("1.2+3", ".", ",", None, None, Some(""), false), Some(1200.0));
    assert_eq!(parse_flexible_f64_with_props("123", ".", ",", None, None, Some(""), false), Some(123.0));

    // 7. parse_strict_int_i64 head/tail trim and grouping rejection (lines 698-734)
    assert_eq!(parse_strict_int_i64("##42", Some("##0"), ".", ",", Some("#"), TextTrimKind::Head), Some(42));
    assert_eq!(parse_strict_int_i64("42##", Some("##0"), ".", ",", Some("#"), TextTrimKind::Tail), Some(42));
    // Pattern without grouping rejects input containing grouping separator with invalid group lengths
    assert_eq!(parse_strict_int_i64("1,234,56", Some("0000"), ".", ",", None, TextTrimKind::None), None);

    // 8. parse_flexible_bool empty input returns None (line 70)
    assert_eq!(parse_flexible_bool(""), None);
    assert_eq!(parse_flexible_bool("  "), None);

    // 9. All 4 PatternPadPos variants in extract_pattern_affixes & strip_pattern_affixes_and_pad (lines 300-382)
    // BeforePrefix: *#$#,##0
    let (p1, s1, _, pad1) = extract_pattern_affixes("*#$#,##0");
    assert_eq!(pad1, Some(('#', PatternPadPos::BeforePrefix)));
    assert_eq!(strip_pattern_affixes_and_pad("###$1234", p1, s1, pad1), Some("1234"));

    // AfterPrefix: $*##,##0
    let (p2, s2, _, pad2) = extract_pattern_affixes("$*##,##0");
    assert_eq!(pad2, Some(('#', PatternPadPos::AfterPrefix)));
    assert_eq!(strip_pattern_affixes_and_pad("$###1234", p2, s2, pad2), Some("1234"));

    // BeforeSuffix: #,##0*#%
    let (p3, s3, _, pad3) = extract_pattern_affixes("#,##0*#%");
    assert_eq!(pad3, Some(('#', PatternPadPos::BeforeSuffix)));
    assert_eq!(strip_pattern_affixes_and_pad("1234###%", p3, s3, pad3), Some("1234"));

    // AfterSuffix: #,##0%*#
    let (p4, s4, _, pad4) = extract_pattern_affixes("#,##0%*#");
    assert_eq!(pad4, Some(('#', PatternPadPos::AfterSuffix)));
    assert_eq!(strip_pattern_affixes_and_pad("1234%###", p4, s4, pad4), Some("1234"));

    // 10. parse_flexible_f64_with_props with non-standard decimal separator rejecting '.' in input (line 140)
    assert_eq!(parse_flexible_f64_with_props("12.34", ",", " ", None, None, None, false), None);

    // 11. extract_dual_grouping_sizes with trailing comma or primary == 0 (lines 623-625)
    assert_eq!(extract_dual_grouping_sizes("###,"), (None, None));
    assert_eq!(extract_dual_grouping_sizes("###"), (None, None));

    // 12. parse_strict_int_i64 empty clean string and 0x prefix rejection (lines 738-746)
    assert_eq!(parse_strict_int_i64("", None, ".", ",", None, TextTrimKind::None), None);
    assert_eq!(parse_strict_int_i64("0x123", None, ".", ",", None, TextTrimKind::None), None);
    assert_eq!(parse_strict_int_i64("-0x123", None, ".", ",", None, TextTrimKind::None), None);

    // 13. parse_strict_int_i64 without pattern accepts valid grouping and rejects non-digits (lines 660-692)
    assert_eq!(parse_strict_int_i64("1,234", None, ".", ",", None, TextTrimKind::None), Some(1234));
    assert_eq!(parse_strict_int_i64("12a34", None, ".", ",", None, TextTrimKind::None), None);

    // 14. parse_strict_int_i64 strict two-subpattern affix enforcement (§13.6)
    assert_eq!(parse_strict_int_i64("-123", Some("+#,##0;[#,##0]"), ".", ",", None, TextTrimKind::None), None);
    assert_eq!(parse_strict_int_i64("+123", Some("+#,##0;[#,##0]"), ".", ",", None, TextTrimKind::None), Some(123));
    assert_eq!(parse_strict_int_i64("[123]", Some("+#,##0;[#,##0]"), ".", ",", None, TextTrimKind::None), Some(-123));
    assert_eq!(parse_strict_int_i64("-123", Some("+#,##0;-#,##0"), ".", ",", None, TextTrimKind::None), Some(-123));
}

#[test]
fn test_empty_negative_subpattern_preserves_minus_sign() {
    assert_eq!(
        normalize_text_number("-6000", Some("0000;"), ".", ",", None, TextTrimKind::None),
        Some((true, "6000".into()))
    );
    assert_eq!(
        parse_strict_int_i64("-6000", Some("0000;"), ".", ",", None, TextTrimKind::None),
        Some(-6000)
    );
    assert_eq!(
        parse_strict_int_i64("123", Some("######number"), ".", ",", None, TextTrimKind::None),
        None
    );
    assert_eq!(
        parse_strict_int_i64("123number", Some("######number"), ".", ",", None, TextTrimKind::None),
        Some(123)
    );
}

#[test]
fn test_parse_strict_f64_virtual_decimal_scaling() {
    let opts = StrictFloatOptions::default();
    assert_eq!(
        parse_strict_f64("1234", Some("00V00"), ".", ",", opts),
        Some(12.34)
    );
    assert_eq!(
        parse_strict_f64("12.34", Some("00V00"), ".", ",", opts),
        None
    );
}

#[test]
fn test_normalize_text_number_preserves_zero_digits_when_trim_none() {
    assert_eq!(
        normalize_text_number(
            "9223372036854775808",
            Some("######0V00;-######0V00"),
            ".",
            ",",
            Some("0"),
            TextTrimKind::None,
        ),
        Some((false, String::from("92233720368547758.08")))
    );
    assert_eq!(
        normalize_text_number("9 99", None, ".", ",", Some(" "), TextTrimKind::None),
        Some((false, String::from("999")))
    );
}

#[test]
fn test_p1_strict_number_pattern_and_trailing_sign_guards() {
    let opts = StrictFloatOptions::default();
    // P1-7: Non-exponential pattern must reject exponent in fractional tail; quoted 'E' is literal.
    assert_eq!(parse_strict_f64("1.5E2", Some("0.00"), ".", ",", opts), None);
    assert_eq!(parse_strict_f64("1.5e2", Some("'EUR'0.00"), ".", ",", opts), None);
    // P1-7: Case sensitivity on exponent when ignoreCase='no'
    assert_eq!(parse_strict_f64("1.5e2", Some("0.00E0"), ".", ",", opts), None);
    assert_eq!(parse_strict_f64("1.5E2", Some("0.00E0"), ".", ",", opts), Some(150.0));
    // P1-7: Grouping ',' in pattern not confused with decimal_sep=',' on integers
    assert_eq!(parse_strict_int_i64("1,234", Some("#,##0"), ",", ".", None, TextTrimKind::None), None);
    // P1-7: Strict mode rejects trailing '-' unless pattern defines negative suffix
    assert_eq!(
        normalize_text_number_with_policy("12.34-", Some("0.00"), ".", ",", None, TextTrimKind::None, true),
        Some((false, String::from("12.34-")))
    );
    assert_eq!(parse_strict_f64("12.34-", Some("0.00"), ".", ",", opts), None);
}

#[test]
fn test_wave_pu4a_numbers_patterns_zoned_and_rounding() {
    use crate::infoset::DfdlValue;
    use crate::kernel::parser::rounding::{expand_exponent, round_to_increment, NumberRounding};
    use crate::kernel::unparser::element::validate_text_number_rounding;
    use crate::schema::ir::{
        ResolvedProperties, TextNumberRoundingMode, TextZonedSignStyle,
    };

    // P0-16: expand_exponent preserves leading '-'/'+' for format_text_number and encode_zoned_number.
    assert_eq!(expand_exponent("-1.0E7"), "-10000000");
    let def_round = NumberRounding::default();
    assert_eq!(
        format_text_number(&DfdlValue::Double(-1e7), Some("#,##0.00"), ".", ",", None, def_round),
        "-10,000,000.00"
    );
    let zoned_neg = encode_zoned_number(
        &DfdlValue::Decimal("-1.5E2".into()),
        Some("0000+"),
        TextZonedSignStyle::AsciiStandard,
        false,
        true,
        def_round,
    );
    assert_eq!(zoned_neg.ok().as_deref(), Some("015p"));

    // P0-17: Head pad trimming of '0' must not truncate trailing zeros, and all-zeros yield "0".
    assert_eq!(
        normalize_text_number("00100", Some("0"), ".", ",", Some("0"), TextTrimKind::Head),
        Some((false, String::from("100")))
    );
    assert_eq!(
        normalize_text_number("0000", Some("0"), ".", ",", Some("0"), TextTrimKind::Head),
        Some((false, String::from("0")))
    );

    // P0-18: Percent (%) and per-mille (‰) scaling on parse, unparse, and roundUnnecessary.
    assert_eq!(
        normalize_text_number("50%", Some("0%"), ".", ",", None, TextTrimKind::None),
        Some((false, String::from("0.5")))
    );
    assert_eq!(
        format_text_number(&DfdlValue::Double(0.5), Some("0%"), ".", ",", None, def_round),
        "50%"
    );
    assert_eq!(
        normalize_text_number("5‰", Some("0‰"), ".", ",", None, TextTrimKind::None),
        Some((false, String::from("0.005")))
    );
    assert_eq!(
        format_text_number(&DfdlValue::Double(0.005), Some("0‰"), ".", ",", None, def_round),
        "5‰"
    );
    let mut r_unnec_pct = ResolvedProperties::default();
    r_unnec_pct.text_number_extras_mut().text_number_pattern = Some(String::from("0.00%"));
    r_unnec_pct.text_number_extras_mut().text_number_rounding_explicit = true;
    r_unnec_pct.text_number_extras_mut().text_number_rounding_mode =
        TextNumberRoundingMode::RoundUnnecessary;
    assert!(validate_text_number_rounding(&DfdlValue::Decimal("0.1234".into()), &r_unnec_pct).is_ok());
    assert!(validate_text_number_rounding(&DfdlValue::Decimal("0.12345".into()), &r_unnec_pct).is_err());

    // P0-19: Quoted 'V'/'P' literals, lowercase 'v'/'p', PP000 unparse, strict int V/P.
    assert!(!pattern_has_unquoted_vp("'Price:' 0.00"));
    assert!(!pattern_has_unquoted_vp("00v00"));
    assert_eq!(
        normalize_text_number("Price: 12.34", Some("'Price:' 0.00"), ".", ",", None, TextTrimKind::None),
        Some((false, String::from("12.34")))
    );
    assert_eq!(
        format_text_number(&DfdlValue::Decimal("0.0012".into()), Some("PP000"), ".", ",", None, def_round),
        "120"
    );
    assert_eq!(
        format_text_number(&DfdlValue::Decimal("0.0005".into()), Some("PP000"), ".", ",", None, def_round),
        "050"
    );
    assert_eq!(
        parse_strict_int_i64("12", Some("##0PP"), ".", ",", None, TextTrimKind::None),
        Some(1200)
    );

    // P0-20: Zoned unparse rejects negative without '+' in pattern.
    assert!(encode_zoned_number(
        &DfdlValue::Int(-123),
        Some("0000"),
        TextZonedSignStyle::AsciiStandard,
        false,
        true,
        def_round,
    )
    .is_err());

    // P1-26 & P1-30: Single '+' subpattern, identical/longer affixes, quoted ';', sig digits '@', '*x' neg pad.
    assert_eq!(
        format_text_number(&DfdlValue::Int(-42), Some("+000"), ".", ",", None, def_round),
        "-042"
    );
    assert_eq!(
        parse_strict_int_i64("-042", Some("+000"), ".", ",", None, TextTrimKind::None),
        Some(-42)
    );
    assert_eq!(
        parse_strict_int_i64("+5", Some("+#0;#0"), ".", ",", None, TextTrimKind::None),
        Some(5)
    );
    assert_eq!(
        parse_strict_int_i64("5", Some("+#0;#0"), ".", ",", None, TextTrimKind::None),
        Some(-5)
    );
    assert_eq!(
        format_text_number(&DfdlValue::Int(-12), Some("0';'0;(-0';'0)"), ".", ",", None, def_round),
        "(-12)"
    );
    assert_eq!(
        format_text_number(&DfdlValue::Int(1234), Some("@@@"), ".", ",", None, def_round),
        "1230"
    );
    assert_eq!(
        format_text_number(&DfdlValue::Int(12), Some("@@@"), ".", ",", None, def_round),
        "12.0"
    );
    assert_eq!(
        format_text_number(&DfdlValue::Int(-42), Some("**###00;*/###00-"), ".", ",", None, def_round),
        "**42-"
    );
    let mut r_unnec_sig = ResolvedProperties::default();
    r_unnec_sig.text_number_extras_mut().text_number_pattern = Some(String::from("@@"));
    r_unnec_sig.text_number_extras_mut().text_number_rounding_explicit = true;
    r_unnec_sig.text_number_extras_mut().text_number_rounding_mode =
        TextNumberRoundingMode::RoundUnnecessary;
    assert!(validate_text_number_rounding(&DfdlValue::Int(1200), &r_unnec_sig).is_ok());
    assert!(validate_text_number_rounding(&DfdlValue::Int(1234), &r_unnec_sig).is_err());

    // P1-28 & P2-12: strict '+' rejection, missing grouping rejection, parse_lax_decimal_int_i64.
    assert_eq!(parse_strict_int_i64("+42", Some("000"), ".", ",", None, TextTrimKind::None), None);
    assert_eq!(parse_strict_int_i64("1234", Some("#,##0"), ".", ",", None, TextTrimKind::None), None);
    assert_eq!(parse_lax_decimal_int_i64("0x10", ","), None);
    assert_eq!(parse_lax_decimal_int_i64("$50", ","), None);
    assert_eq!(parse_lax_decimal_int_i64("-9223372036854775808", ","), Some(i64::MIN));

    // P1-29: Custom exp_rep rejects 'E', finite float overflow returns None, affixed Inf works in strict.
    assert_eq!(parse_flexible_f64_with_props("1.5E2", ".", ",", None, None, Some("x"), false), None);
    assert_eq!(parse_flexible_f64_with_props("1e400", ".", ",", None, None, None, false), None);
    assert_eq!(
        parse_strict_f64("(INF)", Some("0;(0)"), ".", ",", StrictFloatOptions::default()),
        Some(f64::NEG_INFINITY)
    );

    // P1-30: round_to_increment with scientific notation + zoned explicit increment.
    assert_eq!(
        round_to_increment("1", "234", "1E-2", TextNumberRoundingMode::RoundHalfEven, false),
        Some(("1".into(), "230".into()))
    );
    let zoned_inc = encode_zoned_number(
        &DfdlValue::Decimal("1.23".into()),
        Some("+0V00"),
        TextZonedSignStyle::AsciiStandard,
        false,
        true,
        NumberRounding {
            explicit: true,
            mode: TextNumberRoundingMode::RoundHalfEven,
            increment: Some("0.05"),
        },
    );
    assert_eq!(zoned_inc.ok().as_deref(), Some("125"));

    // P1-36 (part 2) & P1-20: EBCDIC zoned ignores ASCII textZonedSignStyle & Lax unsigned allows digit.
    assert_eq!(
        parse_zoned_number(
            "1234",
            Some("0000+"),
            TextZonedSignStyle::AsciiCaRealiaModified,
            true,
            true,
            crate::schema::ir::TextNumberCheckPolicy::Lax,
        )
        .ok()
        .as_deref(),
        Some("1234")
    );
    assert_eq!(
        parse_zoned_number(
            "012S",
            Some("0000+"),
            TextZonedSignStyle::AsciiStandard,
            true,
            true,
            crate::schema::ir::TextNumberCheckPolicy::Strict,
        )
        .ok()
        .as_deref(),
        Some("0122")
    );
    assert!(parse_zoned_number(
        "012A",
        Some("0000+"),
        TextZonedSignStyle::AsciiStandard,
        true,
        false,
        crate::schema::ir::TextNumberCheckPolicy::Strict,
    )
    .is_err());
    assert_eq!(
        encode_zoned_number(
            &DfdlValue::Int(12),
            Some("0000+"),
            TextZonedSignStyle::AsciiStandard,
            true,
            false,
            def_round,
        )
        .ok()
        .as_deref(),
        Some("0012")
    );

    // P2-11 & P2-15: Fixed vs engineering scientific notation & "#.00" vs "##.##".
    assert_eq!(
        format_text_number(&DfdlValue::Double(123.45), Some("00.00E0"), ".", ",", None, def_round),
        "12.34E1"
    );
    assert_eq!(
        format_text_number(&DfdlValue::Double(99.999), Some("00.00E0"), ".", ",", None, def_round),
        "10.00E1"
    );
    assert_eq!(
        format_text_number(&DfdlValue::Decimal("0.5".into()), Some("#.00"), ".", ",", None, def_round),
        ".50"
    );
    assert_eq!(
        format_text_number(&DfdlValue::Decimal("0.125".into()), Some("##.##;"), ".", ",", None, def_round),
        "0.12"
    );

    // Gate-4 TDML regression checks: negative single subpattern, custom exponentRep containing 'e', engineering E min-int.
    assert_eq!(
        parse_strict_int_i64("--123", Some("-###"), ".", ",", None, TextTrimKind::None),
        Some(-123)
    );
    assert_eq!(
        parse_strict_int_i64("-123", Some("-###"), ".", ",", None, TextTrimKind::None),
        Some(123)
    );
    assert!(parse_strict_f64(
        "1234567_89exp2",
        Some("###0.###E00;-###0.###E00"),
        "_",
        ",",
        StrictFloatOptions {
            exp_rep: Some("exp"),
            ..Default::default()
        },
    )
    .is_some_and(|v| (v - 1.234_567_89e8).abs() < 1e-3));
    assert!(parse_strict_f64(
        "1234567_89E2",
        Some("###0.###E00;-###0.###E00"),
        "_",
        ",",
        StrictFloatOptions {
            exp_rep: Some("exp"),
            ..Default::default()
        },
    )
    .is_none());
    assert_eq!(
        format_text_number(&DfdlValue::Float(5000.0), Some("#00.##E00"), ".", ",", Some("X"), def_round),
        "5X03"
    );
    assert_eq!(
        format_text_number(&DfdlValue::Float(5000.0), Some("00.##E00"), ".", ",", Some("X"), def_round),
        "50X02"
    );
}
