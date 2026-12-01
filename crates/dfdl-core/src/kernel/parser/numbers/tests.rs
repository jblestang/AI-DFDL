use super::*;

/// Pattern `#,##,###,####` yields primary 4 and secondary 3.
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

fn fmt(
    v: &str,
    pat: &str,
    mode: crate::schema::ir::TextNumberRoundingMode,
    inc: Option<&str>,
) -> alloc::string::String {
    let val = crate::infoset::DfdlValue::Decimal(alloc::string::String::from(v));
    let r = crate::kernel::parser::rounding::NumberRounding { mode, increment: inc };
    format_text_number(&val, Some(pat), ".", ",", None, r)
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

    // 14. parse_strict_int_i64 negative subpattern matching with prefix '-' (lines 781-785)
    assert_eq!(parse_strict_int_i64("-123", Some("+#,##0;[#,##0]"), ".", ",", None, TextTrimKind::None), Some(-123));
    assert_eq!(parse_strict_int_i64("+123", Some("+#,##0;[#,##0]"), ".", ",", None, TextTrimKind::None), Some(123));
    assert_eq!(parse_strict_int_i64("[123]", Some("+#,##0;[#,##0]"), ".", ",", None, TextTrimKind::None), Some(-123));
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
