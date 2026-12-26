use super::*;

/// Verifies quoted/unquoted affixes, dual subpatterns, grouping sizes, and all four `*<pad>` positions.
#[test]
fn compiles_standard_affixes_quotes_and_pads() {
    // Arrange & Act: compile a dual-subpattern currency format with `BeforePrefix` pad (`*0`) and quoted `$`.
    let p =
        compile_and_validate_number_pattern("*0'$'#,##0.00;($#,##0.00)", false, true, true)
            .unwrap();
    // Assert: positive pad, unquoted prefix, body, grouping `(3, 3)`, and negative affixes match.
    assert_eq!(p.positive.pad, Some(('0', PatternPadPos::BeforePrefix)));
    assert_eq!(p.positive.prefix.clean, "$");
    assert_eq!(p.positive.body, "#,##0.00");
    assert_eq!(p.grouping_sizes, Some((3, 3)));
    let neg = p.negative.as_ref().unwrap();
    assert_eq!(neg.prefix.clean, "($");
    assert_eq!(neg.suffix.clean, ")");

    // Assert: remaining three `*<pad>` positions (`AfterPrefix`, `BeforeSuffix`, `AfterSuffix`).
    let after_pre =
        compile_and_validate_number_pattern("$*##0", false, true, true).unwrap();
    assert_eq!(
        after_pre.positive.pad,
        Some(('#', PatternPadPos::AfterPrefix))
    );
    let before_suf =
        compile_and_validate_number_pattern("00*_USD", false, true, true).unwrap();
    assert_eq!(
        before_suf.positive.pad,
        Some(('_', PatternPadPos::BeforeSuffix))
    );
    let after_suf =
        compile_and_validate_number_pattern("00USD*_", false, true, true).unwrap();
    assert_eq!(
        after_suf.positive.pad,
        Some(('_', PatternPadPos::AfterSuffix))
    );
}

/// Verifies `@`, `V`, leading/trailing `P`, dual grouping, `%`/`‰`, invalid pattern rejection, and zoned §13.6.2 rules.
#[test]
fn compiles_all_body_kinds_and_pest_validations() {
    // Significant digits with `+`-signed exponent (`@##E+0`).
    let sig = compile_and_validate_number_pattern("@##E+0", false, true, true).unwrap();
    assert_eq!(
        sig.body_kind,
        NumberBodyKind::SignificantDigits {
            has_exp: true,
            exp_requires_plus: true
        }
    );

    // Virtual decimal `V` with integer grouping (`#,##0V00`).
    let v = compile_and_validate_number_pattern("#,##0V00", false, true, true).unwrap();
    assert_eq!(v.body_kind, NumberBodyKind::VirtualDecimal { v_scale: 2 });
    assert_eq!(v.grouping_sizes, Some((3, 3)));

    // Leading implied scaling (`PP000`) and trailing implied scaling with `+` suffix (`##0PP+`).
    let pl = compile_and_validate_number_pattern("PP000", false, true, true).unwrap();
    assert_eq!(
        pl.body_kind,
        NumberBodyKind::ScalingP {
            p_left: 2,
            p_right: 0,
            digit_slots: 3
        }
    );

    let pr = compile_and_validate_number_pattern("##0PP+", false, true, true).unwrap();
    assert_eq!(
        pr.body_kind,
        NumberBodyKind::ScalingP {
            p_left: 0,
            p_right: 2,
            digit_slots: 3
        }
    );
    assert_eq!(pr.positive.suffix.clean, "+");

    // Dual grouping (`(4, 2)`), un-dotted grouping (`(3, 3)`), bodyless negative subpattern, and lax quoted prefix.
    let dual = compile_and_validate_number_pattern("#,##,###0", false, true, true).unwrap();
    assert_eq!(dual.grouping_sizes, Some((4, 2)));
    let no_dot_grp =
        compile_and_validate_number_pattern("#,##0", false, true, true).unwrap();
    assert_eq!(no_dot_grp.grouping_sizes, Some((3, 3)));
    let neg_text_only =
        compile_and_validate_number_pattern("#;'text'", false, true, true).unwrap();
    assert_eq!(neg_text_only.negative.unwrap().prefix.clean, "text");
    let lax_q =
        compile_and_validate_number_pattern("'optional:'0000", false, true, true).unwrap();
    assert!(
        lax_q.positive.prefix.lax_optional_no_plus && lax_q.positive.suffix.lax_optional_no_plus
    );

    // Percent (`%` -> `10^2`) and permille (`\u{2030}` -> `10^3`) scaling powers.
    let pct = compile_and_validate_number_pattern("0.00%", false, true, true).unwrap();
    assert_eq!(pct.scale_pow10, 2);
    let perm =
        compile_and_validate_number_pattern("0.0\u{2030}", false, true, true).unwrap();
    assert_eq!(perm.scale_pow10, 3);

    // Matrix of malformed standard/scientific/V/P/@ patterns that must fail strict validation.
    for invalid in [
        "0#", "0.#0", "0,#", "#,##0,#", "#,##0,", ",V00", "#0V0#", "PP#0", "##PP", "P0P",
        "#,##0E0", ".E0", "@,@@", "#@", "*000V00", "00PP*0",
    ] {
        assert!(
            compile_and_validate_number_pattern(invalid, false, true, true).is_err(),
            "expected pattern '{}' to be rejected",
            invalid
        );
    }

    // Direct `validate_zoned_pattern` checks for valid and invalid §13.6.2 zoned forms.
    assert!(validate_zoned_pattern("+0000V00").is_ok());
    assert!(validate_zoned_pattern("0000V00+").is_ok());
    assert!(validate_zoned_pattern("PP000").is_ok());
    assert!(validate_zoned_pattern("##0PP+").is_ok());
    assert!(validate_zoned_pattern("+0000+").is_err());
    assert!(validate_zoned_pattern("00V0#").is_err());

    // Integrated `compile_and_validate(..., is_zoned = true, ...)` checks for zoned IR and rejections.
    let p_zoned =
        compile_and_validate_number_pattern("+0000V00", true, true, true).unwrap();
    let z = p_zoned.zoned.as_ref().unwrap();
    assert!(z.is_leading && !z.is_trailing);
    assert_eq!((z.req_digits, z.digit_slots, z.v_scale), (6, 6, 2));
    // Quoted `'V'` is treated as an affix rather than a zoned virtual decimal pattern.
    let p_quoted_v =
        compile_and_validate_number_pattern("'V'00", true, true, true).unwrap();
    assert!(p_quoted_v.zoned.is_none());
    assert!(compile_and_validate_number_pattern("+00@00", true, true, true).is_err());
    assert!(compile_and_validate_number_pattern("+0000+", true, true, true).is_err());
}

/// Verifies quoted `;` literals, lenient fallback with quoted body text, and `*;` pad character.
#[test]
fn handles_escaped_quotes_and_pad_before_semicolon() {
    // Quoted `;` in suffixes must not split subpatterns prematurely.
    let p = compile_and_validate_number_pattern("0';';(-0';')", false, true, true).unwrap();
    assert_eq!(p.positive.body, "0");
    assert_eq!(p.positive.suffix.clean, ";");
    let neg = p.negative.as_ref().unwrap();
    assert_eq!(neg.prefix.clean, "(-");
    assert_eq!(neg.suffix.clean, ";)");

    // Lenient parser accepts quoted characters inside the digit body via `compile_fallback`.
    let lenient = parse_number_pattern_lenient("0';'0;(-0';'0)");
    assert_eq!(lenient.positive.body, "0';'0");

    // `;` immediately following `*` is the pad character rather than a subpattern separator.
    let pad_semi = compile_and_validate_number_pattern("*;00", false, true, true).unwrap();
    assert_eq!(
        pad_semi.positive.pad,
        Some((';', PatternPadPos::BeforePrefix))
    );
    assert_eq!(pad_semi.positive.body, "00");
    assert!(pad_semi.negative.is_none());
}

/// Verifies exact `SchemaDefinition` error message contracts produced by `diagnose_invalid_pattern` and `compile_inner`.
#[test]
fn preserves_exact_sde_messages() {
    // Duplicate `*` pad specifier in a single subpattern.
    let err = compile_and_validate_number_pattern("*0*10", false, true, true).unwrap_err();
    assert!(err
        .message
        .as_str()
        .contains("multiple pad specifiers '*' are not allowed"));

    // Trailing `*` with missing pad character.
    let err2 = compile_and_validate_number_pattern("0*", false, true, true).unwrap_err();
    assert!(err2
        .message
        .as_str()
        .contains("pad character missing after '*'"));

    // Unclosed single quote literal.
    let err3 =
        compile_and_validate_number_pattern("'unclosed0", false, true, true).unwrap_err();
    assert!(err3
        .message
        .as_str()
        .contains("unclosed single quote in subpattern"));

    // Grouping `,` combined with scientific notation `E`.
    let err4 =
        compile_and_validate_number_pattern("#,##0E0", false, true, true).unwrap_err();
    assert!(err4
        .message
        .as_str()
        .contains("Cannot have grouping separator in scientific notation"));
}
