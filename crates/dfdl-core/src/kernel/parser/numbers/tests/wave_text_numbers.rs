use super::*;

#[test]
#[allow(clippy::unwrap_used, clippy::panic)]
fn test_wave_pu9_text_numbers_zoned_and_booleans() {
    extern crate alloc;
    use crate::encoding::EncodingKind;
    use crate::error::DFDLErrorKind;
    use crate::expr::properties::PropertyStore;
    use crate::infoset::{DfdlSimpleType, DfdlValue};
    use crate::kernel::parser::numbers::{
        normalize_text_number, normalize_text_number_with_policy, parse_flexible_f64_with_props,
        parse_lax_decimal_int_i64_with_exp, parse_strict_f32, parse_strict_f64,
        parse_strict_int_i64_with_exp, trim_pad_directional, StrictFloatOptions,
    };
    use crate::kernel::parser::rounding::NumberRounding;
    use crate::kernel::unparser::element::validate_text_number_rounding;
    use crate::schema::ir::{
        DfdlProp, LengthKind, Representation, ResolvedProperties, TextNumberRep,
        TextNumberRoundingMode, TextTrimKind, TextZonedSignStyle,
    };

    let def_round = NumberRounding::default();

    // P0-17: Scientific notation on parse for xs:decimal, xs:integer, xs:int.
    let sci_dec_props = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textNumberPattern", "0.00E0"),
        ("textNumberCheckPolicy", "strict"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Decimal, sci_dec_props.clone(), b"1.50E2").unwrap()),
        DfdlValue::Decimal("150".into())
    );
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Integer, sci_dec_props.clone(), b"1.50E2").unwrap()),
        DfdlValue::Decimal("150".into())
    );
    assert!(parse_with_props(DfdlSimpleType::Integer, sci_dec_props.clone(), b"1.50E0").is_err());
    assert!(parse_with_props(DfdlSimpleType::Decimal, sci_dec_props, b"1.50E50000").is_err());
    assert_eq!(parse_lax_decimal_int_i64_with_exp("1.50E2", ".", ",", Some("E"), false), Some(150));
    assert_eq!(parse_lax_decimal_int_i64_with_exp("0E999999", ".", ",", Some("E"), false), Some(0));
    assert_eq!(
        parse_strict_int_i64_with_exp("1.5E1", Some("0.0E0"), ".", ",", None, TextTrimKind::None, Some("E"), false),
        Some(15)
    );

    // P0-18: Leading '+' on DfdlValue::Decimal unparse (standard & zoned).
    assert_eq!(
        format_text_number(&DfdlValue::Decimal("+123".into()), Some("#,##0"), ".", ",", None, def_round),
        "123"
    );
    assert_eq!(
        format_text_number(&DfdlValue::Decimal("+12.5".into()), Some("000.00"), ".", ",", None, def_round),
        "012.50"
    );
    assert_eq!(
        format_text_number(&DfdlValue::Decimal("+125".into()), Some("0.00E0"), ".", ",", None, def_round),
        "1.25E2"
    );
    assert_eq!(
        encode_zoned_number(&DfdlValue::Decimal("+123".into()), Some("+0000"), TextZonedSignStyle::AsciiStandard, false, true, def_round).unwrap(),
        "0123"
    );

    // P0-19: Setting only textStandardDecimalSeparator="," does not collide with synthetic default ",".
    let mut store = PropertyStore::new();
    store.set_property("textNumberPattern", "0.00").unwrap();
    store.set_property("textStandardDecimalSeparator", ",").unwrap();
    assert!(store.to_resolved_properties(None).is_ok());

    // P0-20: Zero-padded "0000" with padChar="0" preserves single "0"; empty "" stays "".
    let zero_pad_props = props_from(&[
        ("representation", "text"),
        ("lengthKind", "explicit"),
        ("length", "4"),
        ("textPadKind", "padChar"),
        ("textTrimKind", "padChar"),
        ("textNumberPadCharacter", "0"),
        ("textNumberPattern", "0"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, zero_pad_props, b"0000").unwrap()),
        DfdlValue::Int(0)
    );
    assert_eq!(trim_pad_directional("", "0", TextTrimKind::Head), "");

    // P0-21: validation roundUnnecessary matches mantissa rounding for scientific patterns.
    let mut sci_round_props = props_from(&[
        ("representation", "text"),
        ("textNumberPattern", "0.0#E+000"),
        ("textNumberRounding", "explicit"),
        ("textNumberRoundingMode", "roundUnnecessary"),
        ("textNumberRoundingIncrement", "1"),
    ]);
    assert!(validate_text_number_rounding(&DfdlValue::Decimal("8.6E-200".into()), &sci_round_props).is_err());
    assert!(validate_text_number_rounding(&DfdlValue::Decimal("9.0E-200".into()), &sci_round_props).is_ok());
    let _ = &mut sci_round_props;

    // P0-22: textStandardBase=16 does not override zoned, and base-16 xs:integer skips grp/V/P.
    let zoned_hex_props = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textNumberRep", "zoned"),
        ("textStandardBase", "16"),
        ("textNumberPattern", "+00V00"),
    ]);
    let zh_out = unparse_with_props(
        DfdlSimpleType::Decimal,
        zoned_hex_props.clone(),
        DfdlValue::Decimal("12.34".into()),
    )
    .unwrap();
    assert_eq!(zh_out, b"1234");
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Decimal, zoned_hex_props, b"1234").unwrap()),
        DfdlValue::Decimal("12.34".into())
    );
    let int_b16_props = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textStandardBase", "16"),
    ]);
    assert!(parse_with_props(DfdlSimpleType::Integer, int_b16_props, b"F,F").is_err());

    // P1-34: Left P scaling (PPP00) scales by p_left + digit_slots.
    assert_eq!(normalize_text_number("5", Some("PPP00"), ".", ",", None, TextTrimKind::None), Some((false, "0.00005".into())));
    assert_eq!(normalize_text_number("123456", Some("PPP00"), ".", ",", None, TextTrimKind::None), Some((false, "1.23456".into())));
    assert_eq!(
        format_text_number(&DfdlValue::Decimal("0.00005".into()), Some("PPP00"), ".", ",", None, def_round),
        "05"
    );
    assert_eq!(normalize_text_number("05", Some("PPP00"), ".", ",", None, TextTrimKind::None), Some((false, "0.00005".into())));

    // P1-35: decimalSigned="no" ignores xs:int and unsigned xs:unsignedInt zoned stays overpunch-free.
    let ds_int_props = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("decimalSigned", "no"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, ds_int_props, b"-5").unwrap()),
        DfdlValue::Int(-5)
    );
    let ebcdic_uint_zoned = props_from(&[
        ("representation", "text"),
        ("encoding", "EBCDIC-CP-US"),
        ("lengthKind", "delimited"),
        ("textNumberRep", "zoned"),
        ("textNumberCheckPolicy", "strict"),
        ("textNumberPattern", "000"),
    ]);
    let ez_out = unparse_with_props(DfdlSimpleType::UnsignedInt, ebcdic_uint_zoned, DfdlValue::UnsignedInt(123)).unwrap();
    assert_eq!(ez_out, EncodingKind::Ebcdic.encode_text_string("123"));

    // P1-36 (part 2): EBCDIC ignores AsciiTandemModified too.
    assert_eq!(
        parse_zoned_number(
            "012S",
            Some("0000+"),
            TextZonedSignStyle::AsciiTandemModified,
            true,
            true,
            crate::schema::ir::TextNumberCheckPolicy::Strict,
        )
        .unwrap(),
        "0122"
    );

    // P1-37 & P2-26b/c: Text boolean missing/overlap/unequal/byte-entity SDEs, Unicode ignoreCase.
    let bool_missing = props_from(&[("representation", "text"), ("lengthKind", "delimited")]);
    assert_eq!(parse_with_props(DfdlSimpleType::Boolean, bool_missing.clone(), b"true").unwrap_err().kind, DFDLErrorKind::SchemaDefinition);
    assert_eq!(unparse_with_props(DfdlSimpleType::Boolean, bool_missing, DfdlValue::Boolean(true)).unwrap_err().kind, DFDLErrorKind::SchemaDefinition);
    let bool_overlap = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("ignoreCase", "yes"),
        ("textBooleanTrueRep", "Ü"),
        ("textBooleanFalseRep", "ü"),
    ]);
    assert_eq!(parse_with_props(DfdlSimpleType::Boolean, bool_overlap, "Ü".as_bytes()).unwrap_err().kind, DFDLErrorKind::SchemaDefinition);
    let bool_byte_ent = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textBooleanTrueRep", "%#r41;"),
        ("textBooleanFalseRep", "B"),
    ]);
    assert_eq!(parse_with_props(DfdlSimpleType::Boolean, bool_byte_ent, b"A").unwrap_err().kind, DFDLErrorKind::SchemaDefinition);
    let bool_unicode = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("ignoreCase", "yes"),
        ("textBooleanTrueRep", "ü"),
        ("textBooleanFalseRep", "nö"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Boolean, bool_unicode, "Ü".as_bytes()).unwrap()),
        DfdlValue::Boolean(true)
    );

    // P1-38 & P1-39 & P2-20 & P2-21 & P2-22:
    assert_eq!(parse_flexible_f64_with_props("12EXP3", ".", ",", None, None, Some("EXP"), false), Some(12000.0));
    assert_eq!(parse_strict_f64("12EXP3", Some("0E0"), ".", ",", StrictFloatOptions { exp_rep: Some("EXP"), ..Default::default() }), Some(12000.0));
    assert_eq!(format_text_number(&DfdlValue::Int(-5), Some("'A+B'0"), ".", ",", None, def_round), "-A+B5");
    assert_eq!(
        parse_strict_int_i64_with_exp("-A+B5", Some("'A+B'0"), ".", ",", None, TextTrimKind::None, None, false),
        Some(-5)
    );
    let inf_props = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textNumberPattern", "*x+00000"),
    ]);
    assert_eq!(
        unparse_with_props(DfdlSimpleType::Float, inf_props, DfdlValue::Float(f32::NEG_INFINITY)).unwrap(),
        b"xx-Inf"
    );
    assert_eq!(format_text_number(&DfdlValue::Int(-5), Some("*x$###0"), ".", ",", None, def_round), "xx-$5");
    assert_eq!(parse_strict_int_i64_with_exp("xx-$5", Some("*x$###0"), ".", ",", None, TextTrimKind::None, None, false), Some(-5));
    assert_eq!(normalize_text_number_with_policy("5", Some("0;0"), ".", ",", None, TextTrimKind::None, true), Some((false, "5".into())));

    // P1-40: Strict whitespace rejected on xs:decimal & (NaN) rejected while (INF) accepted.
    let strict_pad_dec = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textNumberPattern", "0.00"),
        ("textNumberCheckPolicy", "strict"),
        ("textPadKind", "padChar"),
        ("textTrimKind", "padChar"),
        ("textNumberPadCharacter", "*"),
    ]);
    assert!(parse_with_props(DfdlSimpleType::Decimal, strict_pad_dec, b" 1.23 ").is_err());
    assert!(parse_strict_f64("(NaN)", Some("0;(0)"), ".", ",", StrictFloatOptions::default()).is_none());
    assert!(parse_strict_f64("-NaN", Some("0;(0)"), ".", ",", StrictFloatOptions::default()).is_none());
    assert_eq!(parse_strict_f64("(INF)", Some("0;(0)"), ".", ",", StrictFloatOptions::default()), Some(f64::NEG_INFINITY));

    // P1-41: Dynamic expressions decode entities cleanly.
    let mut dyn_dec_props = ResolvedProperties {
        representation: Representation::Text,
        length_kind: LengthKind::Delimited,
        ..Default::default()
    };
    dyn_dec_props.text_number_extras_mut().text_standard_decimal_separator_prop =
        DfdlProp::expression("{ ',' }", crate::expr::parse_expr("','").unwrap());
    dyn_dec_props.text_number_extras_mut().text_standard_exponent_rep_prop =
        Some(DfdlProp::expression("{ '%SP;e' }", crate::expr::parse_expr("'%SP;e'").unwrap()));
    assert_eq!(
        unparse_with_props(DfdlSimpleType::Decimal, dyn_dec_props, DfdlValue::Decimal("1.5E2".into())).unwrap(),
        b"1,5 e2"
    );

    // P1-42: Valid unquoted 'e' with ',', '*#' escape, and invalid patterns rejected as SDE.
    for valid_pat in ["price: #,##0", "*E#,##0"] {
        let mut s = PropertyStore::new();
        s.set_property("textStandardGroupingSeparator", ",").unwrap();
        s.set_property("textNumberPattern", valid_pat).unwrap();
        assert!(s.to_resolved_properties(None).is_ok(), "pattern '{}' should be valid", valid_pat);
    }
    for bad_pat in ["0#0", "0.#0", "@0.0", "0.0V0", "PPP##", "0P0", "0;0;0"] {
        let mut s = PropertyStore::new();
        s.set_property("textNumberPattern", bad_pat).unwrap();
        assert!(s.to_resolved_properties(None).is_err(), "pattern '{}' should be SDE", bad_pat);
    }

    // P1-43: -0 / -0.0 canonicalized on xs:decimal / xs:integer; strict xs:integer rejects .00 / 5. without '.'.
    let basic_dec = props_from(&[("representation", "text"), ("lengthKind", "delimited")]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Decimal, basic_dec, b"-0.0").unwrap()),
        DfdlValue::Decimal("0.0".into())
    );
    let strict_int = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textNumberPattern", "0"),
        ("textNumberCheckPolicy", "strict"),
    ]);
    assert!(parse_with_props(DfdlSimpleType::Integer, strict_int.clone(), b".00").is_err());
    assert!(parse_with_props(DfdlSimpleType::Integer, strict_int, b"5.").is_err());

    // P2-23 & P2-24: Pattern increment on V/P/zoned, omitted-pattern zoned roundUnnecessary, no-pattern exp & .00E0.
    assert_eq!(format_text_number(&DfdlValue::Decimal("1.23".into()), Some("##0V05"), ".", ",", None, def_round), "125");
    assert_eq!(format_text_number(&DfdlValue::Decimal("0.00123".into()), Some("PP005"), ".", ",", None, def_round), "125");
    assert_eq!(
        encode_zoned_number(&DfdlValue::Int(13), Some("+005"), TextZonedSignStyle::AsciiStandard, false, true, def_round).unwrap(),
        "015"
    );
    let mut zoned_omit = ResolvedProperties {
        representation: Representation::Text,
        text_number_rep: TextNumberRep::Zoned,
        ..Default::default()
    };
    zoned_omit.text_number_extras_mut().text_number_rounding_explicit = true;
    zoned_omit.text_number_extras_mut().text_number_rounding_mode = TextNumberRoundingMode::RoundUnnecessary;
    assert!(validate_text_number_rounding(&DfdlValue::Decimal("1.5".into()), &zoned_omit).is_err());
    assert_eq!(
        format_text_number(&DfdlValue::Decimal("1.5E7".into()), None, ",", ",", Some("exp"), def_round),
        "1,5exp7"
    );
    assert_eq!(format_text_number(&DfdlValue::Decimal("123".into()), Some(".00E0"), ".", ",", None, def_round), ".12E3");
    assert_eq!(format_text_number(&DfdlValue::Decimal("0".into()), Some(".00E0"), ".", ",", None, def_round), ".00E0");

    // P2-25 & P2-26a: Lax/strict edges and direct xs:float parsing without f64 double rounding.
    assert_eq!(normalize_text_number("50E1%", Some("0%"), ".", ",", None, TextTrimKind::None), Some((false, "50E-1".into())));
    let lax_zero_frac_props = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textNumberPattern", "0.0#"),
        ("textNumberCheckPolicy", "lax"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, lax_zero_frac_props, b"5.00").unwrap()),
        DfdlValue::Int(5)
    );
    let lax_general_props = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textStandardGroupingSeparator", ","),
        ("textNumberPattern", "#,##0.###;-#,##0.###"),
        ("textNumberCheckPolicy", "lax"),
    ]);
    assert!(parse_with_props(DfdlSimpleType::Int, lax_general_props.clone(), b"2.0").is_err());
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Float, lax_general_props, b"-INF").unwrap()),
        DfdlValue::Float(f32::NEG_INFINITY)
    );
    assert!(parse_flexible_f64_with_props("1.2,3", ".", ",", None, None, None, false).is_none());
    assert!(parse_strict_f64("1.2E3", Some("0.0E+0"), ".", ",", StrictFloatOptions::default()).is_none());
    assert!(parse_strict_f64("1.2E+3", Some("0.0E0"), ".", ",", StrictFloatOptions::default()).is_none());
    let dbl_round_input = "16777217.0000000000000000001";
    assert_eq!(
        parse_strict_f32(dbl_round_input, Some("0.0"), ".", ",", StrictFloatOptions::default()),
        Some(dbl_round_input.parse::<f32>().unwrap())
    );
    assert_ne!(
        dbl_round_input.parse::<f32>().unwrap(),
        dbl_round_input.parse::<f64>().unwrap() as f32
    );
}

#[test]
#[allow(clippy::unwrap_used)]
fn test_wave_pu15_text_numbers_patterns_zoned() {
    use crate::infoset::{DfdlSimpleType, DfdlValue};
    use crate::kernel::parser::numbers::zoned::decode_zoned_overpunch_digit;
    use crate::schema::ir::{TextNumberRep, TextZonedSignStyle};

    let def_round = crate::kernel::parser::rounding::NumberRounding::default();

    // P0-10: no double pad trim after affix stripping; trimKind != None passes num_pad_char.
    let single_pad_props = props_from(&[
        ("representation", "text"),
        ("lengthKind", "explicit"),
        ("length", "9"),
        ("textNumberPattern", "000'USD'"),
        ("textNumberCheckPolicy", "strict"),
        ("textTrimKind", "padChar"),
        ("textNumberJustification", "left"),
        ("textNumberPadCharacter", "0"),
        ("textPadKind", "padChar"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, single_pad_props.clone(), b"100USD000").unwrap()),
        DfdlValue::Int(100)
    );
    let inner_pad_props = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textNumberPattern", "'+'0"),
        ("textNumberCheckPolicy", "strict"),
        ("textTrimKind", "padChar"),
        ("textNumberPadCharacter", "*"),
        ("textPadKind", "none"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, inner_pad_props.clone(), b"**+5").unwrap()),
        DfdlValue::Int(5)
    );
    assert!(parse_with_props(DfdlSimpleType::Int, inner_pad_props, b"+*5").is_err());
    let _ = single_pad_props;

    // P0-11: omitted decimal sep when grouping sep == "." defaults to "" (1.000 -> 1000).
    let grp_dot_props = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textStandardGroupingSeparator", "."),
        ("textNumberPattern", "#,##0"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, grp_dot_props, b"1.000").unwrap()),
        DfdlValue::Int(1000)
    );

    // P1-24: digit pad char '*' followed by '0' preserves at least one digit & trailing zeros.
    assert_eq!(
        strip_pattern_affixes_and_pad("0000", "", "", Some(('0', PatternPadPos::AfterPrefix))),
        Some("0")
    );
    assert_eq!(
        strip_pattern_affixes_and_pad("100", "", "", Some(('0', PatternPadPos::BeforeSuffix))),
        Some("100")
    );

    // P1-25: '@' significant-digit pattern allows integer with zero fractional tail.
    let sig_int = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textNumberPattern", "@@@"),
        ("textStandardDecimalSeparator", "."),
        ("textNumberCheckPolicy", "strict"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, sig_int, b"1.0").unwrap()),
        DfdlValue::Int(1)
    );

    // P1-26: ignoreCase="no" rejects lowercase "nan"; lax pattern rejects signed/affixed NaN.
    let float_case = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("ignoreCase", "no"),
        ("textNumberCheckPolicy", "strict"),
    ]);
    assert!(parse_with_props(DfdlSimpleType::Float, float_case, b"nan").is_err());
    let float_lax_pat = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textStandardGroupingSeparator", ","),
        ("textStandardDecimalSeparator", "."),
        ("textNumberPattern", "$#,##0.0"),
        ("textNumberCheckPolicy", "lax"),
    ]);
    assert!(parse_with_props(DfdlSimpleType::Float, float_lax_pat.clone(), b"$NaN").is_err());
    assert!(parse_with_props(DfdlSimpleType::Float, float_lax_pat, b"-NaN").is_err());

    // P1-27 & P1-28 (TDML parity): '#' in zoned pattern works, while EBCDIC 0xA8 ('y') is rejected
    // per zoned2.tdml::ZonedEBCDICLeadingOverpunchedSignBadDigit (0xE2 'S' remains alternate positive).
    assert_eq!(
        parse_zoned_number(
            "012",
            Some("##0"),
            TextZonedSignStyle::AsciiStandard,
            false,
            false,
            crate::schema::ir::TextNumberCheckPolicy::Strict,
        )
        .unwrap(),
        "012"
    );
    assert!(decode_zoned_overpunch_digit('y', TextZonedSignStyle::AsciiStandard, true).is_err());
    assert_eq!(
        decode_zoned_overpunch_digit('S', TextZonedSignStyle::AsciiStandard, true).unwrap(),
        ('2', Some(false))
    );

    // P1-29 & P1-30: textOutputMinLength in characters for Delimited + lengthUnits="bytes" + UTF-16BE,
    // and NaN literal "%%" not double-decoded on unparse.
    let mut min_u16 = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("lengthUnits", "bytes"),
        ("encoding", "UTF-16BE"),
        ("textPadKind", "padChar"),
        ("textNumberPadCharacter", "0"),
        ("textNumberJustification", "right"),
        ("textOutputMinLength", "4"),
    ]);
    let u_bytes = unparse_with_props(DfdlSimpleType::Int, min_u16.clone(), DfdlValue::Int(42)).unwrap();
    assert_eq!(u_bytes, crate::encoding::encode_text_string("0042", &crate::encoding::EncodingKind::Utf16Be));
    min_u16.text_pad_kind = crate::schema::ir::TextPadKind::None;
    min_u16.text_number_extras_mut().text_standard_nan_rep = Some("%%".into());
    let nan_bytes = unparse_with_props(DfdlSimpleType::Float, min_u16, DfdlValue::Float(f32::NAN)).unwrap();
    assert_eq!(nan_bytes, crate::encoding::encode_text_string("%%", &crate::encoding::EncodingKind::Utf16Be));

    // P1-31: negative subpattern affix whitespace accepted in strict mode.
    let neg_ws = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textNumberPattern", "#;' -'#"),
        ("textNumberCheckPolicy", "strict"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, neg_ws, b" -7").unwrap()),
        DfdlValue::Int(-7)
    );

    // P2-14, P2-15, P2-17: non-numeric "-abc" unsigned error, strict non-base10 ws, decimal sep list.
    let u32_props = props_from(&[("representation", "text"), ("lengthKind", "delimited")]);
    let u32_err = parse_with_props(DfdlSimpleType::UnsignedInt, u32_props, b"-abc").unwrap_err();
    assert!(u32_err.message.as_str().contains("Unable to parse"));

    let hex_strict = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textStandardBase", "16"),
        ("textNumberCheckPolicy", "strict"),
        ("textTrimKind", "none"),
    ]);
    assert!(parse_with_props(DfdlSimpleType::Int, hex_strict, b" 1A ").is_err());

    let mut bad_list_store = crate::expr::properties::PropertyStore::new();
    bad_list_store
        .set_property("textStandardDecimalSeparator", ". , *")
        .unwrap();
    let list_err = bad_list_store.to_resolved_properties(None).unwrap_err();
    assert!(list_err.message.as_str().contains("more than one"));
    assert_eq!(
        format_text_number(&DfdlValue::Decimal("1.5".into()), Some("0.0"), ",", ",", None, def_round),
        "1,5"
    );
    let _ = TextNumberRep::Standard;
}

/// Regression tests for Wave PU21 (Domain 4: text number formatting, V-grouping, *0 affix pad, P1-29 Part A, lax dec-sep).
#[test]
#[allow(clippy::unwrap_used, clippy::panic)]
fn test_wave_pu21_domain4_numbers() {
    use crate::infoset::{DfdlSimpleType, DfdlValue};
    use crate::kernel::parser::rounding::NumberRounding;
    use crate::schema::ir::TextNumberRoundingMode;

    let def_round = NumberRounding::default();
    let inc1_round = NumberRounding {
        explicit: true,
        mode: TextNumberRoundingMode::RoundHalfEven,
        increment: Some("1"),
    };
    let inc10_round = NumberRounding {
        explicit: true,
        mode: TextNumberRoundingMode::RoundHalfEven,
        increment: Some("10"),
    };

    // P0-9 (TDML-governed): zeroed scientific mantissa resets exponent to 0, while 8.6E-200 preserves E-200.
    assert_eq!(
        format_text_number(&DfdlValue::Double(0.04), Some("0.0E0"), ".", ",", None, inc10_round),
        "0.0E0"
    );
    assert_eq!(
        format_text_number(
            &DfdlValue::Decimal("8.6E-200".into()),
            Some("0.0E0"),
            ".",
            ",",
            None,
            inc1_round
        ),
        "9.0E-200"
    );

    // P1-23: grouping around virtual decimal 'V' applies to integer portion only (parse + unparse).
    assert_eq!(extract_dual_grouping_sizes("#,##0V00"), (Some(3), Some(3)));
    let v_grp_props = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textNumberPattern", "#,##0V00"),
        ("textNumberCheckPolicy", "strict"),
        ("textStandardGroupingSeparator", ","),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Decimal, v_grp_props.clone(), b"1,23456").unwrap()),
        DfdlValue::Decimal("1234.56".into())
    );
    assert!(parse_with_props(DfdlSimpleType::Decimal, v_grp_props, b"123,45").is_err());
    assert_eq!(
        format_text_number(
            &DfdlValue::Decimal("1234.56".into()),
            Some("#,##0V00"),
            ".",
            ",",
            None,
            def_round
        ),
        "1,23456"
    );

    // P1-26: BeforePrefix pad specifier '*0$#,##0' strips pad before matching prefix '$'.
    let pre_pad_props = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textNumberPattern", "*0$#,##0"),
        ("textStandardGroupingSeparator", ","),
        ("textNumberCheckPolicy", "strict"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, pre_pad_props, b"000$12").unwrap()),
        DfdlValue::Int(12)
    );

    // P1-29 (Part A): mandatory trailing decimal separator on '0.E0'.
    assert_eq!(
        format_text_number(&DfdlValue::Double(0.0), Some("0.E0"), ".", ",", None, def_round),
        "0.E0"
    );
    assert_eq!(
        format_text_number(&DfdlValue::Double(5.0), Some("0.E0"), ".", ",", None, def_round),
        "5.E0"
    );

    // P2-9: lax decimal int/uint parser honors custom decimal separator.
    assert_eq!(
        parse_lax_decimal_int_i64_with_exp("1,5E1", ",", ".", Some("E"), false),
        Some(15)
    );
    assert_eq!(
        parse_lax_decimal_uint_u64_with_exp("1,5E1", ",", ".", Some("E"), false),
        Some(15)
    );
}

#[test]
#[allow(clippy::unwrap_used)]
fn test_wave_pu27_domain4_numbers() {
    use crate::infoset::{DfdlSimpleType, DfdlValue};
    use crate::kernel::parser::rounding::NumberRounding;
    use crate::schema::ir::TextNumberRoundingMode as RoundingMode;

    let def_round = NumberRounding::default();

    // P0-4: Empty textStandardExponentRep="" emits '+' on non-negative exponents in scientific patterns.
    assert_eq!(
        format_text_number(&DfdlValue::Double(12300.0), Some("0.00E0"), ".", ",", Some(""), def_round),
        "1.23+4"
    );
    assert_eq!(
        format_text_number(&DfdlValue::Double(0.0), Some("0.00E0"), ".", ",", Some(""), def_round),
        "0.00+0"
    );
    assert_eq!(
        format_text_number(&DfdlValue::Double(12300.0), Some("@@@E0"), ".", ",", Some(""), def_round),
        "1.23+4"
    );
    assert_eq!(
        format_text_number(&DfdlValue::Double(0.0), Some("@@@E0"), ".", ",", Some(""), def_round),
        "0.00+0"
    );
    assert_eq!(
        format_text_number(&DfdlValue::Double(0.00123), Some("0.00E0"), ".", ",", Some(""), def_round),
        "1.23-3"
    );
    let sci_empty_exp = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textNumberPattern", "0.00E0"),
        ("textStandardExponentRep", ""),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Double, sci_empty_exp, b"1.23+4").unwrap()),
        DfdlValue::Double(12300.0)
    );

    // P1-21: Two-subpattern lax strips '+' without leaking '+' or breaking V patterns.
    let lax_two_sub = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textNumberPattern", "0;-0"),
        ("textNumberCheckPolicy", "lax"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Decimal, lax_two_sub.clone(), b"+123").unwrap()),
        DfdlValue::Decimal("123".into())
    );
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Decimal, lax_two_sub.clone(), b"+0").unwrap()),
        DfdlValue::Decimal("0".into())
    );
    assert!(parse_with_props(DfdlSimpleType::Decimal, lax_two_sub, b"--5").is_err());

    let lax_v_sub = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textNumberPattern", "00V00;-00V00"),
        ("textNumberCheckPolicy", "lax"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Decimal, lax_v_sub, b"+5").unwrap()),
        DfdlValue::Decimal("0.05".into())
    );

    // P1-22: Canonical leading zeros and missing '0' before '.' on parse & format_text_number.
    let lz_int = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textNumberPattern", "000000"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Integer, lz_int, b"000123").unwrap()),
        DfdlValue::Decimal("123".into())
    );
    let dot5_dec = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textNumberPattern", "#.##"),
        ("textNumberCheckPolicy", "lax"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Decimal, dot5_dec, b".5").unwrap()),
        DfdlValue::Decimal("0.5".into())
    );
    assert_eq!(
        format_text_number(&DfdlValue::Decimal("000123".into()), Some("#,##0"), ".", ",", None, def_round),
        "123"
    );
    assert_eq!(
        format_text_number(&DfdlValue::Decimal("00.5".into()), Some("#.00"), ".", ",", None, def_round),
        ".50"
    );

    // P1-23: xs:integer / xs:nonNegativeInteger accepts "1.5E1" with "0.#E0" in lax mode.
    let sci_hash_lax = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textNumberPattern", "0.#E0"),
        ("textNumberCheckPolicy", "lax"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Integer, sci_hash_lax.clone(), b"1.5E1").unwrap()),
        DfdlValue::Decimal("15".into())
    );
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::NonNegativeInteger, sci_hash_lax.clone(), b"1.5E1").unwrap()),
        DfdlValue::Decimal("15".into())
    );
    assert!(parse_with_props(DfdlSimpleType::Integer, sci_hash_lax, b"1.5E0").is_err());

    // P1-24: lax requires unquoted non-whitespace affixes ('%', 'USD') while allowing omitted '+' on '+0USD' and quoted affixes.
    let lax_pct = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textNumberPattern", "0%"),
        ("textNumberCheckPolicy", "lax"),
    ]);
    assert!(parse_with_props(DfdlSimpleType::Decimal, lax_pct.clone(), b"50").is_err());
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Decimal, lax_pct, b"50%").unwrap()),
        DfdlValue::Decimal("0.5".into())
    );
    let lax_plus_usd = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textNumberPattern", "+0USD"),
        ("textNumberCheckPolicy", "lax"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, lax_plus_usd.clone(), b"5USD").unwrap()),
        DfdlValue::Int(5)
    );
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, lax_plus_usd.clone(), b"-5USD").unwrap()),
        DfdlValue::Int(-5)
    );
    assert!(parse_with_props(DfdlSimpleType::Int, lax_plus_usd, b"5").is_err());
    let lax_quoted = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textNumberPattern", "'optional:'0000"),
        ("textNumberCheckPolicy", "lax"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, lax_quoted, b"1234").unwrap()),
        DfdlValue::Int(1234)
    );

    // P2-8: *<pad> escapes in pattern_has_unquoted_char.
    for valid_pat in ["*V###0", "*P###0", "*E#,##0"] {
        let mut st = crate::expr::properties::PropertyStore::new();
        st.set_property("representation", "text").unwrap();
        st.set_property("textStandardGroupingSeparator", ",").unwrap();
        st.set_property("textNumberPattern", valid_pat).unwrap();
        assert!(st.to_resolved_properties(None).is_ok(), "{}", valid_pat);
    }
    let pad_e_strict = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textNumberPattern", "*E#,##0"),
        ("textStandardGroupingSeparator", ","),
        ("textNumberCheckPolicy", "strict"),
    ]);
    assert!(parse_with_props(DfdlSimpleType::Int, pad_e_strict.clone(), b"1234").is_err());
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, pad_e_strict, b"1,234").unwrap()),
        DfdlValue::Int(1234)
    );

    // P2-9: mid-body quotes & unquoted E/./, in affixes rejected at resolution.
    for bad_pat in ["0'E'0", "0'V'0", "0''0", "0.00E", "E0", "0..", "..0", ",0", "0,"] {
        let mut st = crate::expr::properties::PropertyStore::new();
        st.set_property("representation", "text").unwrap();
        st.set_property("textNumberPattern", bad_pat).unwrap();
        assert!(st.to_resolved_properties(None).is_err(), "{}", bad_pat);
    }
    for ok_pat in ["'E'#;-#", "'.'0V0", "0.E0", "*E#,##0"] {
        let mut st = crate::expr::properties::PropertyStore::new();
        st.set_property("representation", "text").unwrap();
        st.set_property("textStandardGroupingSeparator", ",").unwrap();
        st.set_property("textNumberPattern", ok_pat).unwrap();
        assert!(st.to_resolved_properties(None).is_ok(), "{}", ok_pat);
    }

    // P2-10: Multi-digit carry shift in scientific notation.
    assert_eq!(
        format_text_number(
            &DfdlValue::Double(5.0),
            Some("0.0E0"),
            ".",
            ",",
            None,
            NumberRounding {
                explicit: true,
                mode: RoundingMode::RoundUp,
                increment: Some("100"),
            },
        ),
        "1.0E2"
    );
    assert_eq!(
        format_text_number(
            &DfdlValue::Double(5.0),
            Some("##0.0E0"),
            ".",
            ",",
            None,
            NumberRounding {
                explicit: true,
                mode: RoundingMode::RoundUp,
                increment: Some("1000000"),
            },
        ),
        "1.0E6"
    );

    // P2-11: Explicit property does not collide with omitted synthetic default.
    {
        let mut st = crate::expr::properties::PropertyStore::new();
        st.set_property("representation", "text").unwrap();
        st.set_property("textNumberPattern", "0.00").unwrap();
        st.set_property("textStandardDecimalSeparator", ".").unwrap();
        st.set_property("textStandardZeroRep", ",").unwrap();
        assert!(st.to_resolved_properties(None).is_ok());

        let mut st2 = crate::expr::properties::PropertyStore::new();
        st2.set_property("representation", "text").unwrap();
        st2.set_property("textNumberPattern", "0.00").unwrap();
        st2.set_property("textStandardZeroRep", "E").unwrap();
        assert!(st2.to_resolved_properties(None).is_ok());

        let mut st3 = crate::expr::properties::PropertyStore::new();
        st3.set_property("representation", "text").unwrap();
        st3.set_property("textNumberPattern", "0.00").unwrap();
        st3.set_property("textStandardGroupingSeparator", ",").unwrap();
        st3.set_property("textStandardZeroRep", ",").unwrap();
        assert!(st3.to_resolved_properties(None).is_err());
    }

    // P2-12: Non-numeric, zoned, and non-base-10 elements ignore standard base-10 dynamic separator expressions.
    {
        let p_dyn = props_from(&[
            ("representation", "text"),
            ("lengthKind", "delimited"),
            ("textNumberRep", "zoned"),
            ("textStandardDecimalSeparator", "{ ../missing }"),
            ("textStandardGroupingSeparator", "{ ../missing }"),
            ("textStandardExponentRep", "{ ../missing }"),
            ("textBooleanTrueRep", "true"),
            ("textBooleanFalseRep", "false"),
        ]);
        assert_eq!(
            root_val(parse_with_props(DfdlSimpleType::String, p_dyn.clone(), b"abc").unwrap()),
            DfdlValue::String("abc".into())
        );
        assert_eq!(
            root_val(parse_with_props(DfdlSimpleType::Boolean, p_dyn.clone(), b"true").unwrap()),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            root_val(parse_with_props(DfdlSimpleType::Decimal, p_dyn, b"1234").unwrap()),
            DfdlValue::Decimal("1234".into())
        );
        let p_dyn_b16 = props_from(&[
            ("representation", "text"),
            ("lengthKind", "delimited"),
            ("textNumberRep", "standard"),
            ("textStandardBase", "16"),
            ("textStandardDecimalSeparator", "{ ../missing }"),
            ("textStandardGroupingSeparator", "{ ../missing }"),
            ("textStandardExponentRep", "{ ../missing }"),
        ]);
        assert_eq!(
            root_val(parse_with_props(DfdlSimpleType::Int, p_dyn_b16, b"FF").unwrap()),
            DfdlValue::Int(255)
        );
    }

    // P2-13: Custom expRep allows 'e'/'E' as decimal/grouping separator, still rejects unconfigured 'E'.
    let dec_e_props = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textStandardExponentRep", "X"),
        ("textStandardDecimalSeparator", "e"),
        ("textNumberPattern", "0.0"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Double, dec_e_props, b"1e5").unwrap()),
        DfdlValue::Double(1.5)
    );
    let grp_e_props = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textStandardExponentRep", "X"),
        ("textStandardGroupingSeparator", "E"),
        ("textNumberPattern", "#,##0.0"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Double, grp_e_props, b"1E234.5").unwrap()),
        DfdlValue::Double(1234.5)
    );
    let custom_x_props = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textStandardExponentRep", "X"),
        ("textNumberPattern", "0.0E0"),
    ]);
    assert!(parse_with_props(DfdlSimpleType::Double, custom_x_props, b"1.5E2").is_err());
}

#[test]
#[allow(clippy::unwrap_used)]
fn test_wave_pu33_domain4_text_numbers_zoned_coercion_hexbinary() {
    use crate::error::DFDLErrorKind;
    use crate::infoset::{DfdlSimpleType, DfdlValue};
    use crate::io::bitstream::BitReader;
    use crate::io::source::SliceByteSource;
    use crate::io::traits::{BitOrder, ByteOrder};
    use crate::kernel::parser::element::coerce_and_validate_ivc_value;
    use crate::kernel::parser::rounding::NumberRounding;
    use crate::kernel::parser::ParserEngine;
    use crate::kernel::unparser::element::validate_unparse_value;
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::ir::{
        CompiledElement, CompiledSequence, CompiledType, LengthKind, LengthUnits, Representation,
        ResolvedProperties, TermKind, TextNumberRoundingMode, TextTrimKind,
    };
    use crate::types::QName;

    let def_round = NumberRounding {
        mode: TextNumberRoundingMode::RoundHalfEven,
        increment: None,
        explicit: false,
    };
    let inc_005 = NumberRounding {
        mode: TextNumberRoundingMode::RoundHalfUp,
        increment: Some("0.05"),
        explicit: true,
    };
    let opts = StrictFloatOptions::default();

    // P0-6: .05E0 scientific notation with zero-int pattern & rounding carry
    assert_eq!(format_text_number(&DfdlValue::Double(0.15), Some(".05E0"), ".", ",", None, def_round), ".15E0");
    assert_eq!(format_text_number(&DfdlValue::Double(0.13), Some(".05E0"), ".", ",", None, def_round), ".15E0");
    assert_eq!(format_text_number(&DfdlValue::Double(0.99), Some(".05E0"), ".", ",", None, def_round), ".10E1");
    assert_eq!(format_text_number(&DfdlValue::Double(15.0), Some(".05E0"), ".", ",", None, def_round), ".15E2");
    assert_eq!(format_text_number(&DfdlValue::Double(0.15), Some(".00E0"), ".", ",", None, inc_005), ".15E0");
    assert_eq!(format_text_number(&DfdlValue::Double(0.99), Some(".00E0"), ".", ",", None, inc_005), ".10E1");

    // P1-18: strict decimal point vs pattern
    assert_eq!(parse_strict_f64("12.34", Some("###0"), ".", ",", opts), None);
    assert_eq!(parse_strict_f64("12.", Some("0.00"), ".", ",", opts), None);
    assert_eq!(normalize_text_number_with_policy("1,234.56", Some("#,##0"), ".", ",", None, TextTrimKind::None, true), None);
    assert_eq!(normalize_text_number_with_policy("12.", Some("0.00"), ".", ",", None, TextTrimKind::None, true), None);
    assert_eq!(parse_strict_f64("12.", Some("0."), ".", ",", opts), Some(12.0));
    assert_eq!(parse_strict_f64("1.E2", Some("0.E0"), ".", ",", opts), Some(100.0));
    assert_eq!(parse_strict_f64("12.34", None, ".", ",", opts), Some(12.34));
    let int_exp_dot = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textNumberCheckPolicy", "strict"),
        ("textNumberPattern", "0.0E0"),
    ]);
    assert!(parse_with_props(DfdlSimpleType::Integer, int_exp_dot, b"1.E2").is_err());

    // P1-19: non-base-10 lexical validation & Unparse error kind (preserving byte overflow parity)
    let hex_int = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textStandardBase", "16"),
    ]);
    assert!(matches!(
        validate_unparse_value(&DfdlValue::Decimal("12.34".into()), &DfdlSimpleType::Integer, &hex_int, None)
            .unwrap_err()
            .kind,
        DFDLErrorKind::Unparse
    ));
    assert!(matches!(
        unparse_with_props(DfdlSimpleType::Int, hex_int.clone(), DfdlValue::String("12.34".into()))
            .unwrap_err()
            .kind,
        DFDLErrorKind::Unparse
    ));
    assert!(matches!(
        unparse_with_props(DfdlSimpleType::Int, hex_int.clone(), DfdlValue::String("xyz".into()))
            .unwrap_err()
            .kind,
        DFDLErrorKind::Unparse
    ));
    assert_eq!(
        unparse_with_props(DfdlSimpleType::Int, hex_int.clone(), DfdlValue::String("255".into())).unwrap(),
        b"ff"
    );
    assert_eq!(
        unparse_with_props(DfdlSimpleType::Byte, hex_int, DfdlValue::Long(i64::MAX)).unwrap(),
        b"7fffffffffffffff"
    );

    // P1-20 regression guard: whiteSpaceDuringLax vs PadChar
    let lax_sp = props_from(&[
        ("representation", "text"),
        ("lengthKind", "explicit"),
        ("length", "4"),
        ("textNumberCheckPolicy", "lax"),
        ("textPadKind", "padChar"),
        ("textTrimKind", "none"),
        ("textNumberPadCharacter", "%SP;"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::UnsignedShort, lax_sp, b"9 99").unwrap()),
        DfdlValue::UnsignedShort(999)
    );
    let pad_sp = props_from(&[
        ("representation", "text"),
        ("lengthKind", "explicit"),
        ("length", "4"),
        ("textNumberCheckPolicy", "lax"),
        ("textPadKind", "padChar"),
        ("textTrimKind", "padChar"),
        ("textNumberPadCharacter", "%SP;"),
    ]);
    assert!(parse_with_props(DfdlSimpleType::UnsignedShort, pad_sp, b"9 99").is_err());

    // P1-21: Preserve "0" during textStandardZeroRep pad trimming
    let zero_pad = props_from(&[
        ("representation", "text"),
        ("lengthKind", "explicit"),
        ("length", "4"),
        ("textTrimKind", "padChar"),
        ("textNumberJustification", "right"),
        ("textNumberPadCharacter", "0"),
        ("textNumberPattern", "$###"),
        ("textStandardZeroRep", "0"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, zero_pad, b"0000").unwrap()),
        DfdlValue::Int(0)
    );

    // P1-22: Zoned required '+' & encoding validation
    let bad_signed_no_plus = props_from(&[
        ("representation", "text"),
        ("encoding", "ISO-8859-1"),
        ("lengthKind", "delimited"),
        ("textNumberRep", "zoned"),
        ("textNumberPattern", "0000"),
    ]);
    assert_eq!(
        parse_with_props(DfdlSimpleType::Int, bad_signed_no_plus.clone(), b"0123").unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );
    assert_eq!(
        unparse_with_props(DfdlSimpleType::Int, bad_signed_no_plus, DfdlValue::Int(123)).unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );
    let bad_uint_lax = props_from(&[
        ("representation", "text"),
        ("encoding", "ISO-8859-1"),
        ("lengthKind", "delimited"),
        ("textNumberRep", "zoned"),
        ("textNumberCheckPolicy", "lax"),
        ("textNumberPattern", "0000"),
    ]);
    assert_eq!(
        parse_with_props(DfdlSimpleType::UnsignedInt, bad_uint_lax.clone(), b"0123").unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );
    assert_eq!(
        unparse_with_props(DfdlSimpleType::UnsignedInt, bad_uint_lax, DfdlValue::UnsignedInt(123)).unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );
    for (enc, style) in [("UTF-16BE", "asciiStandard"), ("UTF-8", "asciiTandemModified")] {
        let p = props_from(&[
            ("representation", "text"),
            ("encoding", enc),
            ("lengthKind", "delimited"),
            ("textNumberRep", "zoned"),
            ("textZonedSignStyle", style),
            ("textNumberPattern", "+000"),
        ]);
        assert_eq!(
            parse_with_props(DfdlSimpleType::Int, p.clone(), b"012").unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
        assert_eq!(
            unparse_with_props(DfdlSimpleType::Int, p, DfdlValue::Int(12)).unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
    }

    // P2-9: Canonical "0" for -0.0 -> xs:decimal and "-0" -> xs:nonNegativeInteger
    let def_props = ResolvedProperties::default();
    assert_eq!(
        coerce_and_validate_ivc_value(&DfdlValue::Double(-0.0), &DfdlSimpleType::Decimal, &def_props).unwrap(),
        DfdlValue::Decimal(String::from("0"))
    );
    assert_eq!(
        coerce_and_validate_ivc_value(&DfdlValue::Float(-0.0), &DfdlSimpleType::Decimal, &def_props).unwrap(),
        DfdlValue::Decimal(String::from("0"))
    );
    assert_eq!(
        coerce_and_validate_ivc_value(&DfdlValue::String("-000".into()), &DfdlSimpleType::NonNegativeInteger, &def_props).unwrap(),
        DfdlValue::Decimal(String::from("0"))
    );
    assert!(coerce_and_validate_ivc_value(&DfdlValue::String("-1".into()), &DfdlSimpleType::NonNegativeInteger, &def_props).is_err());
    let mut pos_props = ResolvedProperties::default();
    pos_props.facets.min_exclusive = Some(String::from("0"));
    assert!(coerce_and_validate_ivc_value(&DfdlValue::String("-0".into()), &DfdlSimpleType::NonNegativeInteger, &pos_props).is_err());
    assert!(validate_unparse_value(&DfdlValue::String("-0".into()), &DfdlSimpleType::NonNegativeInteger, &def_props, None).is_ok());

    // P2-10: Strict leading '+' rejection when pattern is None
    assert_eq!(parse_strict_int_i64("+42", None, ".", ",", None, TextTrimKind::None), None);
    assert_eq!(parse_strict_f64("+1.5", None, ".", ",", opts), None);
    assert_eq!(normalize_text_number_with_policy("+1.5", None, ".", ",", None, TextTrimKind::None, true), None);

    // P2-11: textStandardExponentRep="" with mantissa ending in decimal separator
    let empty_exp_opts = StrictFloatOptions {
        exp_rep: Some(""),
        ..Default::default()
    };
    assert_eq!(parse_strict_f64("1.+03", Some("0.E+00"), ".", ",", empty_exp_opts), Some(1000.0));
    let empty_exp_dec_props = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textStandardExponentRep", ""),
        ("textNumberCheckPolicy", "strict"),
        ("textNumberPattern", "0.E+00"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Decimal, empty_exp_dec_props, b"1.+03").unwrap()),
        DfdlValue::Decimal(String::from("1000"))
    );

    // P2-12: Delimited xs:hexBinary with trailing <8 bits returns Parse error instead of silent truncation
    {
        let mut b = SchemaBuilder::new();
        let b5 = b
            .add_term_with_props(
                QName::local("b5"),
                TermKind::Element(CompiledElement {
                    name: QName::local("b5"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bits,
                    length: Some(5),
                    ..Default::default()
                },
            )
            .unwrap();
        let hx = b
            .add_term_with_props(
                QName::local("hx"),
                TermKind::Element(CompiledElement {
                    name: QName::local("hx"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Delimited,
                    alignment_kind: crate::schema::ir::AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = b
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence { members: alloc::vec![b5, hx] }),
            )
            .unwrap();
        let root = b
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(&[0xFF]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert_eq!(
            ParserEngine::new(&sch, &mut rd).parse_document().unwrap_err().kind,
            DFDLErrorKind::Parse
        );
    }
}

#[test]
#[allow(clippy::unwrap_used, clippy::panic)]
fn test_wave_pu39_domain4() {
    use crate::encoding::EncodingKind;
    use crate::error::DFDLErrorKind;
    use crate::infoset::{
        DfdlSimpleType, DfdlValue, ElementState, InfosetDocument, InfosetElement,
    };
    use crate::io::bitstream::{BitReader, BitWriter};
    use crate::io::sink::VecByteSink;
    use crate::io::source::SliceByteSource;
    use crate::io::traits::{BitOrder, ByteOrder};
    use crate::kernel::parser::rounding::NumberRounding;
    use crate::kernel::parser::ParserEngine;
    use crate::kernel::unparser::UnparserEngine;
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::ir::{
        CompiledElement, CompiledSequence, CompiledType, LengthKind, LengthUnits,
        Representation, ResolvedProperties, TermKind, TextNumberCheckPolicy,
        TextNumberRoundingMode, TextZonedSignStyle,
    };
    use crate::types::QName;

    // 1. P1-20: Zoned overpunch sign enforcement under strict vs lax.
    // Strict + signed + EBCDIC / AsciiTranslatedEbcdic requires overpunch sign.
    assert!(parse_zoned_number(
        "1234",
        Some("0000+"),
        TextZonedSignStyle::AsciiTranslatedEbcdic,
        false,
        true,
        TextNumberCheckPolicy::Strict,
    )
    .is_err());
    assert_eq!(
        parse_zoned_number(
            "123D",
            Some("0000+"),
            TextZonedSignStyle::AsciiTranslatedEbcdic,
            false,
            true,
            TextNumberCheckPolicy::Strict,
        )
        .unwrap(),
        "1234"
    );
    // Unsigned + Strict rejects positive overpunch, while Lax permits positive overpunch but still rejects negative.
    assert!(parse_zoned_number(
        "123A",
        Some("0000+"),
        TextZonedSignStyle::AsciiTranslatedEbcdic,
        false,
        false,
        TextNumberCheckPolicy::Strict,
    )
    .is_err());
    assert_eq!(
        parse_zoned_number(
            "123A",
            Some("0000+"),
            TextZonedSignStyle::AsciiTranslatedEbcdic,
            false,
            false,
            TextNumberCheckPolicy::Lax,
        )
        .unwrap(),
        "1231"
    );
    assert!(parse_zoned_number(
        "123J",
        Some("0000+"),
        TextZonedSignStyle::AsciiTranslatedEbcdic,
        false,
        false,
        TextNumberCheckPolicy::Lax,
    )
    .is_err());

    // 2. P1-22: Lax text number whitespace-bearing affixes & Inf/NaN.
    let lax_ws_pat = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textNumberCheckPolicy", "lax"),
        ("textNumberPattern", "'  '0;'  ('0')'"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, lax_ws_pat.clone(), b"  12").unwrap()),
        DfdlValue::Int(12)
    );
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, lax_ws_pat.clone(), b"  (12)").unwrap()),
        DfdlValue::Int(-12)
    );
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Double, lax_ws_pat, b"  (INF)").unwrap()),
        DfdlValue::Double(f64::NEG_INFINITY)
    );
    let lax_space_pre = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textNumberCheckPolicy", "lax"),
        ("textNumberPattern", "' '0"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, lax_space_pre, b" -12 ").unwrap()),
        DfdlValue::Int(-12)
    );

    // 3. P1-23: Unparser Double/Float/HexBinary type & lexical validation.
    let flt_props = props_from(&[("representation", "text"), ("lengthKind", "delimited")]);
    assert_eq!(
        unparse_with_props(DfdlSimpleType::Float, flt_props.clone(), DfdlValue::String("inf".into()))
            .unwrap_err()
            .kind,
        DFDLErrorKind::Unparse
    );
    assert_eq!(
        unparse_with_props(
            DfdlSimpleType::Double,
            flt_props.clone(),
            DfdlValue::Boolean(true)
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Unparse
    );
    assert_eq!(
        unparse_with_props(DfdlSimpleType::Float, flt_props.clone(), DfdlValue::String("INF".into()))
            .unwrap(),
        b"Inf"
    );
    let hx_props = props_from(&[("representation", "binary"), ("lengthKind", "explicit"), ("length", "2"), ("lengthUnits", "bytes")]);
    assert_eq!(
        unparse_with_props(DfdlSimpleType::HexBinary, hx_props, DfdlValue::Int(1))
            .unwrap_err()
            .kind,
        DFDLErrorKind::Unparse
    );

    // 4. P1-24: resolve_single_char_sep single-pass DFDL entity & SDE checks.
    let sep_sp = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textStandardDecimalSeparator", "%SP;"),
    ]);
    assert_eq!(
        sep_sp.text_number_extras.as_ref().unwrap().text_standard_decimal_separator_prop.as_constant().map(String::as_str),
        Some(" ")
    );
    let mut bad_store = crate::expr::properties::PropertyStore::new();
    bad_store.set_property("textStandardDecimalSeparator", "ab").unwrap();
    assert_eq!(
        bad_store.to_resolved_properties(None).unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );

    // 5. P1-25: EndOfParent HexBinary propagates partial-byte read errors.
    {
        let mut b = SchemaBuilder::new();
        let b5 = b
            .add_term_with_props(
                QName::local("b5"),
                TermKind::Element(CompiledElement {
                    name: QName::local("b5"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bits,
                    length: Some(5),
                    ..Default::default()
                },
            )
            .unwrap();
        let hx_eop = b
            .add_term_with_props(
                QName::local("hx"),
                TermKind::Element(CompiledElement {
                    name: QName::local("hx"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::EndOfParent,
                    alignment_kind: crate::schema::ir::AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = b
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![b5, hx_eop],
                }),
            )
            .unwrap();
        let root = b
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(&[0xFF]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // EndOfParent forces eff_units=Bits per §12.3.8: remaining 3 bits (111) pad MSB-first to 0xE0 rather than being silently dropped.
        let doc_eop = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        let root_eop = doc_eop.root.as_ref().unwrap();
        let crate::infoset::InfosetNode::Element(ref hx_el) =
            root_eop.children.get(1).unwrap();
        assert_eq!(
            hx_el.state,
            ElementState::Value(DfdlValue::HexBinary(alloc::vec![0xE0]))
        );

        // Delimited lengthUnits=Bytes with 3 remaining bits cannot form a full byte and raises Parse error via read_binary_bits(8)?.
        let mut b_delim = SchemaBuilder::new();
        let b5_d = b_delim
            .add_term_with_props(
                QName::local("b5"),
                TermKind::Element(CompiledElement {
                    name: QName::local("b5"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length_prop: Some(crate::schema::ir::DfdlProp::Constant(5)),
                    length_units: LengthUnits::Bits,
                    alignment_kind: crate::schema::ir::AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        let hx_delim = b_delim
            .add_term_with_props(
                QName::local("hx"),
                TermKind::Element(CompiledElement {
                    name: QName::local("hx"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Delimited,
                    length_units: LengthUnits::Bytes,
                    alignment_kind: crate::schema::ir::AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq_d = b_delim
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![b5_d, hx_delim],
                }),
            )
            .unwrap();
        let root_d = b_delim
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq_d),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b_delim.set_root(root_d);
        let sch_d = b_delim.build_semantic().unwrap();
        let mut rd_d = BitReader::new(
            SliceByteSource::new(&[0xFF]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert_eq!(
            ParserEngine::new(&sch_d, &mut rd_d).parse_document().unwrap_err().kind,
            DFDLErrorKind::Parse
        );
    }

    // 6. P2-9: Integer/Decimal lexical canonicalization & float PositiveInteger check.
    let def_props = ResolvedProperties::default();
    assert_eq!(
        crate::kernel::parser::element::coerce_and_validate_ivc_value(
            &DfdlValue::String("+007".into()),
            &DfdlSimpleType::Integer,
            &def_props,
        )
        .unwrap(),
        DfdlValue::Decimal("7".into())
    );
    assert_eq!(
        crate::kernel::parser::element::coerce_and_validate_ivc_value(
            &DfdlValue::String("-00".into()),
            &DfdlSimpleType::Integer,
            &def_props,
        )
        .unwrap(),
        DfdlValue::Decimal("0".into())
    );
    assert_eq!(
        crate::kernel::parser::element::coerce_and_validate_ivc_value(
            &DfdlValue::String("+00.50".into()),
            &DfdlSimpleType::Decimal,
            &def_props,
        )
        .unwrap(),
        DfdlValue::Decimal("0.50".into())
    );
    let mut pos_props = ResolvedProperties::default();
    pos_props.facets.min_exclusive = Some("0".into());
    assert!(
        crate::kernel::parser::element::coerce_and_validate_ivc_value(
            &DfdlValue::Double(0.5),
            &DfdlSimpleType::Integer,
            &pos_props,
        )
        .is_err()
    );

    // 7. P2-10: minLength and maxLength warnings evaluated independently.
    {
        let mut sb = SchemaBuilder::new();
        let mut f_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Ascii,
            length_kind: LengthKind::Explicit,
            length: Some(3),
            length_units: LengthUnits::Bytes,
            ..Default::default()
        };
        f_props.facets.min_length = Some(5);
        f_props.facets.max_length = Some(1);
        let root = sb
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                f_props,
            )
            .unwrap();
        sb.set_root(root);
        let sch = sb.build_semantic().unwrap();
        let doc = InfosetDocument::with_root(InfosetElement::simple(
            QName::local("root"),
            ElementState::Value(DfdlValue::String("ab".into())),
        ));
        let mut bw = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut ue = UnparserEngine::new(&sch, &mut bw);
        ue.unparse_document(&doc).unwrap();
        assert_eq!(ue.warnings().len(), 2);
        assert!(ue.warnings().iter().any(|w| w.contains("minLength")));
        assert!(ue.warnings().iter().any(|w| w.contains("maxLength")));
    }

    // 8. P2-11: Rounding increment without pattern & scientific body_is_zero mantissa isolation.
    let inc_rnd = NumberRounding {
        explicit: true,
        mode: TextNumberRoundingMode::RoundHalfEven,
        increment: Some("0.05"),
    };
    assert_eq!(
        format_text_number(&DfdlValue::Double(-0.001), None, ".", ",", None, inc_rnd),
        "0"
    );
    assert_eq!(
        format_text_number(&DfdlValue::Double(-0.0), None, ".", ",", None, inc_rnd),
        "-0"
    );
    assert_eq!(
        format_text_number(&DfdlValue::Int(0), Some("0E0"), ".", ",", Some("x10^"), NumberRounding::default()),
        "0x10^0"
    );
    assert_eq!(
        format_text_number(&DfdlValue::Decimal("-0.001".into()), Some("0.0"), ".", ",", None, inc_rnd),
        "0.0"
    );
    assert_eq!(
        format_text_number(&DfdlValue::Double(-0.0), Some("0.0E0"), ".", ",", Some("x10^"), NumberRounding::default()),
        "-0.0x10^0"
    );
    assert_eq!(
        format_text_number(&DfdlValue::Double(-0.001), Some("0.0E0"), ".", ",", Some("x10^"), NumberRounding::default()),
        "-1.0x10^-3"
    );
}

#[test]
#[allow(clippy::unwrap_used, clippy::panic)]
fn test_wave_pu45_domain4() {
    use crate::infoset::{DfdlSimpleType, DfdlValue};
    use crate::schema::ir::{
        BinaryNumberRep, CompiledNumberPattern, Representation, ResolvedProperties,
        TextNumberCheckPolicy, TextNumberRep, TextZonedSignStyle,
    };

    // P1-18: decimalSigned="no" does not reject textNumberRep="standard" xs:decimal parse/unparse.
    let mut props_std = ResolvedProperties {
        representation: Representation::Text,
        text_number_rep: TextNumberRep::Standard,
        decimal_signed: false,
        ..Default::default()
    };
    let mut sb = crate::schema::SchemaBuilder::new();
    let mut dec_props = ResolvedProperties {
        representation: Representation::Text,
        text_number_rep: TextNumberRep::Standard,
        decimal_signed: false,
        length_kind: crate::schema::ir::LengthKind::Delimited,
        ..Default::default()
    };
    dec_props.text_number_extras_mut().text_number_pattern = Some("#,##0.##;-#,##0.##".into());
    dec_props.text_number_extras_mut().compiled_number_pattern =
        Some(CompiledNumberPattern::parse_lenient("#,##0.##;-#,##0.##"));
    let el_id = sb
        .add_term_with_props(
            crate::types::QName::local("d"),
            crate::schema::ir::TermKind::Element(crate::schema::ir::CompiledElement {
                name: crate::types::QName::local("d"),
                type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::Decimal),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            dec_props,
        )
        .unwrap();
    sb.set_root(el_id);
    let sch = sb.build_semantic().unwrap();
    let mut rd = crate::io::bitstream::BitReader::new(
        crate::io::SliceByteSource::new(b"-12.34"),
        crate::io::traits::BitOrder::MostSignificantBitFirst,
        crate::io::traits::ByteOrder::BigEndian,
    );
    let doc = crate::kernel::parser::ParserEngine::new(&sch, &mut rd)
        .parse_document()
        .unwrap();
    let crate::infoset::ElementState::Value(ref parsed_v) = doc.root.as_ref().unwrap().state else {
        panic!("expected value");
    };
    assert_eq!(parsed_v, &DfdlValue::Decimal("-12.34".into()));
    assert!(
        crate::kernel::unparser::element::validate_unparse_value(
            &DfdlValue::Decimal("-12.34".into()),
            &DfdlSimpleType::Decimal,
            &props_std,
            None,
        )
        .is_ok()
    );
    props_std.text_number_rep = TextNumberRep::Zoned;
    assert!(
        crate::kernel::unparser::element::validate_unparse_value(
            &DfdlValue::Decimal("-12.34".into()),
            &DfdlSimpleType::Decimal,
            &props_std,
            None,
        )
        .is_err()
    );
    props_std.representation = Representation::Binary;
    props_std.binary_number_rep = BinaryNumberRep::Binary;
    assert!(
        crate::kernel::unparser::element::validate_unparse_value(
            &DfdlValue::Decimal("-12.34".into()),
            &DfdlSimpleType::Decimal,
            &props_std,
            None,
        )
        .is_err()
    );

    // P1-19: PatternPadPos::AfterSuffix does not strip required suffix chars matching pad char.
    assert_eq!(
        parse_strict_int_i64(
            "12XXX",
            Some("####'X'*X"),
            ".",
            ",",
            None,
            TextTrimKind::None,
        ),
        Some(12)
    );
    assert_eq!(
        parse_strict_int_i64(
            "1234X",
            Some("####'X'*X"),
            ".",
            ",",
            None,
            TextTrimKind::None,
        ),
        Some(1234)
    );
    assert_eq!(
        parse_strict_int_i64(
            "12X",
            Some("####'X'*X"),
            ".",
            ",",
            None,
            TextTrimKind::None,
        ),
        Some(12)
    );

    // P1-20: Lax float/double with pattern requiring affixes/parens rejects bare -Inf / Inf.
    let compiled_acc = CompiledNumberPattern::parse_lenient("0.00;(0.00)");
    let mut float_props = ResolvedProperties {
        representation: Representation::Text,
        text_number_check_policy: TextNumberCheckPolicy::Lax,
        length_kind: crate::schema::ir::LengthKind::Delimited,
        ..Default::default()
    };
    {
        let ex = float_props.text_number_extras_mut();
        ex.text_number_pattern = Some("0.00;(0.00)".into());
        ex.compiled_number_pattern = Some(compiled_acc.clone());
        ex.text_standard_infinity_rep = Some("Inf".into());
    }
    let mut sb_f = crate::schema::SchemaBuilder::new();
    let f_id = sb_f
        .add_term_with_props(
            crate::types::QName::local("f"),
            crate::schema::ir::TermKind::Element(crate::schema::ir::CompiledElement {
                name: crate::types::QName::local("f"),
                type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::Double),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            float_props,
        )
        .unwrap();
    sb_f.set_root(f_id);
    let sch_f = sb_f.build_semantic().unwrap();
    let mut rd_bad_inf = crate::io::bitstream::BitReader::new(
        crate::io::SliceByteSource::new(b"-Inf"),
        crate::io::traits::BitOrder::MostSignificantBitFirst,
        crate::io::traits::ByteOrder::BigEndian,
    );
    assert!(crate::kernel::parser::ParserEngine::new(&sch_f, &mut rd_bad_inf)
        .parse_document()
        .is_err());
    let mut rd_good_inf = crate::io::bitstream::BitReader::new(
        crate::io::SliceByteSource::new(b"(Inf)"),
        crate::io::traits::BitOrder::MostSignificantBitFirst,
        crate::io::traits::ByteOrder::BigEndian,
    );
    let doc_inf = crate::kernel::parser::ParserEngine::new(&sch_f, &mut rd_good_inf)
        .parse_document()
        .unwrap();
    assert_eq!(
        doc_inf.root.as_ref().unwrap().state,
        crate::infoset::ElementState::Value(DfdlValue::Double(f64::NEG_INFINITY))
    );

    // P1-21: Lax two-subpattern accounting parens reject trailing '-'.
    assert!(
        normalize_text_number_with_compiled(
            "123-",
            Some("#,##0;(#,##0)"),
            Some(&compiled_acc),
            ".",
            ",",
            None,
            TextTrimKind::None,
            false,
            None,
            false,
        )
        .is_none()
    );

    // P2-7: xs:totalDigits counts leading fractional zeros when dec_pos <= 0.
    let mut p_td2 = ResolvedProperties::default();
    p_td2.facets.total_digits = Some(2);
    for v in [".005", "5E-3", "0.005", "500E-5"] {
        let mut errs = alloc::vec::Vec::new();
        p_td2.push_facet_validation_errors(
            &DfdlValue::Decimal(v.into()),
            &crate::types::QName::local("x"),
            None,
            &mut errs,
        );
        assert_eq!(errs.len(), 1, "expected totalDigits=2 violation for {v}");
    }
    let mut p_td3 = ResolvedProperties::default();
    p_td3.facets.total_digits = Some(3);
    for v in [".005", "5E-3", "0.005", "500E-5"] {
        let mut errs = alloc::vec::Vec::new();
        p_td3.push_facet_validation_errors(
            &DfdlValue::Decimal(v.into()),
            &crate::types::QName::local("x"),
            None,
            &mut errs,
        );
        assert!(errs.is_empty(), "expected totalDigits=3 to pass for {v}");
    }

    // P2-8: "-0" string coercion & unparse validation succeed for xs:unsigned*.
    let def_props = ResolvedProperties::default();
    for (st, expected) in [
        (DfdlSimpleType::UnsignedLong, DfdlValue::UnsignedLong(0)),
        (DfdlSimpleType::UnsignedInt, DfdlValue::UnsignedInt(0)),
        (DfdlSimpleType::UnsignedShort, DfdlValue::UnsignedShort(0)),
        (DfdlSimpleType::UnsignedByte, DfdlValue::UnsignedByte(0)),
    ] {
        assert_eq!(
            crate::kernel::parser::element::coerce_and_validate_ivc_value(
                &DfdlValue::String("-0".into()),
                &st,
                &def_props,
            )
            .unwrap(),
            expected
        );
        assert!(
            crate::kernel::unparser::element::validate_unparse_value(
                &DfdlValue::String("-0".into()),
                &st,
                &def_props,
                None,
            )
            .is_ok()
        );
        assert!(
            crate::kernel::parser::element::coerce_and_validate_ivc_value(
                &DfdlValue::String("-1".into()),
                &st,
                &def_props,
            )
            .is_err()
        );
    }

    // P2-9: dfdl:property('textZonedSignStyle') exact casing.
    let mut props_ebcdic = ResolvedProperties::default();
    props_ebcdic.text_number_extras_mut().text_zoned_sign_style =
        TextZonedSignStyle::AsciiTranslatedEbcdic;
    let mut props_realia = ResolvedProperties::default();
    props_realia.text_number_extras_mut().text_zoned_sign_style =
        TextZonedSignStyle::AsciiCaRealiaModified;
    assert_eq!(
        props_ebcdic.lookup_dfdl_property("textZonedSignStyle").unwrap().as_ref(),
        "asciiTranslatedEBCDIC"
    );
    assert_eq!(
        props_realia.lookup_dfdl_property("textZonedSignStyle").unwrap().as_ref(),
        "asciiCARealiaModified"
    );

    // P2-10: validate_zoned_encoding rejects Cp1252 with asciiTandemModified.
    assert!(
        zoned::validate_zoned_encoding(
            &crate::encoding::EncodingKind::Cp1252,
            TextZonedSignStyle::AsciiTandemModified,
        )
        .is_err()
    );
}

#[test]
#[allow(clippy::unwrap_used)]
fn test_wave3_number_pattern_zoned_and_sci_zero_fixes() {
    use crate::infoset::DfdlValue;
    use crate::schema::ir::{TextNumberCheckPolicy, TextNumberRoundingMode, TextZonedSignStyle};

    // P1-9: textStandardGroupingSeparator="." + omitted textStandardDecimalSeparator
    // triggers SDE when textNumberPattern uses decimal point or exponent, but allows integer-only pattern.
    let mut bad_dec_store = crate::expr::properties::PropertyStore::new();
    bad_dec_store
        .set_property("textStandardGroupingSeparator", ".")
        .unwrap();
    bad_dec_store.set_property("textNumberPattern", "#,##0.00").unwrap();
    let err_dec = bad_dec_store.to_resolved_properties(None).unwrap_err();
    assert_eq!(err_dec.kind, DFDLErrorKind::SchemaDefinition);
    assert!(err_dec
        .message
        .as_str()
        .contains("textStandardDecimalSeparator is not defined"));

    let mut ok_int_store = crate::expr::properties::PropertyStore::new();
    ok_int_store
        .set_property("textStandardGroupingSeparator", ".")
        .unwrap();
    ok_int_store.set_property("textNumberPattern", "#,##0").unwrap();
    assert!(ok_int_store.to_resolved_properties(None).is_ok());

    // P1-11: parse_zoned_number invalid pattern errors are SchemaDefinition (not Parse),
    // and compile-time zoned validation rejects '*' pad specifiers.
    let err_semi = zoned::parse_zoned_number(
        "123",
        Some("000;(-000)"),
        TextZonedSignStyle::AsciiStandard,
        false,
        false,
        TextNumberCheckPolicy::Strict,
    )
    .unwrap_err();
    assert_eq!(err_semi.kind, DFDLErrorKind::SchemaDefinition);

    let err_hash_after_v = zoned::parse_zoned_number(
        "123",
        Some("00V0#"),
        TextZonedSignStyle::AsciiStandard,
        false,
        false,
        TextNumberCheckPolicy::Strict,
    )
    .unwrap_err();
    assert_eq!(err_hash_after_v.kind, DFDLErrorKind::SchemaDefinition);

    let mut zoned_pad_store = crate::expr::properties::PropertyStore::new();
    zoned_pad_store.set_property("textNumberRep", "zoned").unwrap();
    zoned_pad_store.set_property("textNumberPattern", "*0000").unwrap();
    assert_eq!(
        zoned_pad_store.to_resolved_properties(None).unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );

    // P2-6: Scientific notation formatting of 0 respects min_int when max_int > min_int.
    let def_round = crate::kernel::parser::rounding::NumberRounding {
        mode: TextNumberRoundingMode::RoundHalfEven,
        increment: None,
        explicit: false,
    };
    assert_eq!(
        format_text_number(&DfdlValue::Double(0.0), Some("##00E0"), ".", ",", None, def_round),
        "00E0"
    );
    assert_eq!(
        format_text_number(&DfdlValue::Double(0.0), Some("#0E0"), ".", ",", None, def_round),
        "0E0"
    );
}

