//! Unit tests for core text-number parsing, pattern normalization, formatting,
//! rounding, and zoned decimal codecs.
//!
//! # Purpose & Architecture Role
//!
//! This module exercises the low-level helper functions in
//! `crate::numbers` (and its re-exported primitives from
//! `dfdl_kernel::shared::numbers`), `crate::rounding`, and
//! `dfdl_unparser::element::validate_text_number_rounding` directly,
//! without constructing full `SchemaBuilder` / `ParserEngine` pipelines.
//! End-to-end schema-driven tests live in sibling module `wave_text_numbers`.
//!
//! # Key Invariants Covered
//!
//! - **Grouping & Pattern Structure**: ICU dual grouping extraction
//!   (`primary`, `secondary`), strict group-length validation, affix/pad-escape
//!   (`*x`) placement (`PatternPadPos`), quoted literals, and two-subpattern
//!   sign/affix enforcement (`positive;negative`).
//! - **Virtual Decimal & Scaling**: `V` (implied decimal point) and `P`
//!   (implied leading/trailing zero scaling) handling on both parse and
//!   unparse, plus rejection of explicit decimal separators alongside `V`/`P`.
//! - **Strict vs. Lax Policies**: `TextNumberCheckPolicy::Strict` rejection of
//!   unauthorized `.` when `textStandardDecimalSeparator` is non-dot, leading
//!   `+`, trailing signs without a negative suffix, `0x` prefixes, missing
//!   grouping separators, and mismatched exponent case/tokens.
//! - **Formatting & Rounding**: Mandatory trailing decimal separator (`#.`),
//!   half-even default rounding, explicit/pattern-implied increments,
//!   `RoundUnnecessary`, significant digits (`@`), percent (`%`) / per-mille
//!   (`‰`), and fixed vs. engineering scientific notation.
//! - **Zoned Decimal**: ASCII sign-style overpunching vs. EBCDIC ignoring
//!   `textZonedSignStyle`, plus strict/lax unsigned digit rules.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (padding and trimming)
//! - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162) (boolean text representation)
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (number text representation)
//! - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (text number patterns)
//! - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167) (checking policies and special values)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (text standard numbers)
//! - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (virtual decimal, scaling, and rounding)
//! - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (zoned numbers)

use super::*;

/// Verifies that `extract_dual_grouping_sizes` parses primary and secondary
/// ICU grouping widths from `textNumberPattern` integer templates.
///
/// # Invariants
///
/// - The rightmost group width before `.` (or end of integer part) defines
///   the primary group size, and the penultimate group defines the secondary
///   group size (e.g. Indian numbering `#,##,###,####` yields `(4, 3)`).
/// - A single grouping separator such as `#,###.00` yields equal primary and
///   secondary sizes `(3, 3)`.
/// - Patterns without any `,` separator return `(None, None)`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
#[test]
fn dual_sizes_extracted() {
    // Multi-separator pattern: rightmost group is 4 digits, preceding group is 3 digits.
    assert_eq!(
        extract_dual_grouping_sizes("#,##,###,####"),
        (Some(4), Some(3))
    );
    // Single-separator pattern: both primary and secondary repeat at 3 digits.
    assert_eq!(extract_dual_grouping_sizes("#,###.00"), (Some(3), Some(3)));
    // Ungrouped pattern: no grouping sizes extracted.
    assert_eq!(extract_dual_grouping_sizes("####"), (None, None));
}

/// Verifies that `validate_and_clean_integer_grouping` enforces dual
/// `(primary, secondary)` group digit counts and strips valid separators.
///
/// Valid and invalid inputs for `primary = 4`, `secondary = 3`.
///
/// # Invariants
///
/// - Rightmost group must match `primary` (4 digits) exactly.
/// - Every intermediate group to the left of the primary group must match
///   `secondary` (3 digits) exactly; the leftmost group may be `1..=secondary`.
/// - Returns `Some(cleaned_digits)` on match and `None` on any group mismatch.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
#[test]
fn dual_grouping_validation() {
    // Configure primary=4 (rightmost), secondary=3 (higher-order groups).
    let g = Some((4, 3));
    // Valid: 3-digit leftmost, 3-digit middle, 4-digit rightmost -> separators stripped.
    assert_eq!(
        validate_and_clean_integer_grouping("123,123,1234", ",", g).as_deref(),
        Some("1231231234")
    );
    // Invalid: middle group has 4 digits instead of secondary=3.
    assert!(validate_and_clean_integer_grouping("123,1234,1234", ",", g).is_none());
    // Invalid: leftmost group has 4 digits exceeding secondary=3.
    assert!(validate_and_clean_integer_grouping("1234,123,1234", ",", g).is_none());
}

/// Verifies that whitespace literals encoded in a `textNumberPattern`'s prefix
/// and suffix consume matching outer whitespace under strict parsing, even
/// when `TextTrimKind::None` is active.
///
/// # Invariants
///
/// - Literal spaces in `"    0000    "` act as pattern affixes stripped
///   across `parse_strict_int_i64`, `parse_strict_uint_u64`, and
///   `parse_strict_f64`.
/// - When the pattern omits outer spaces (`"0000"`), leading/trailing spaces
///   in the input data are rejected under `TextTrimKind::None`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160)
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
#[test]
fn strict_parse_accepts_whitespace_affixes() {
    // Pattern has 4-space literal prefix and suffix around 4 mandatory zero digits.
    let pat = Some("    0000    ");
    let t = TextTrimKind::None;
    // Both exact-width ("0052") and shorter ("52") digit bodies match once whitespace affixes strip.
    assert_eq!(
        parse_strict_int_i64("    0052    ", pat, ".", ",", None, t),
        Some(52)
    );
    assert_eq!(
        parse_strict_int_i64("    52    ", pat, ".", ",", None, t),
        Some(52)
    );
    // Unsigned strict integer parser shares the same affix stripping behavior.
    assert_eq!(
        parse_strict_uint_u64("    0052    ", pat, ".", ",", None, t),
        Some(52)
    );
    // Strict float parser also accepts the whitespace-affixed integer payload.
    let f = parse_strict_f64("    0052    ", pat, ".", ",", Default::default());
    assert_eq!(f, Some(52.0));
    // Without whitespace in the pattern affixes, stray outer whitespace is still rejected.
    assert_eq!(
        parse_strict_int_i64(" 52 ", Some("0000"), ".", ",", None, t),
        None
    );
}

/// Verifies that a pattern ending with an explicit decimal point (`#0.`)
/// always emits `textStandardDecimalSeparator` on unparse, even for whole
/// integer and integral decimal values.
///
/// # Invariants
///
/// - Quoted currency prefix `'$'` emits literal `$`.
/// - Trailing `.` in `"$#0."` forces the custom separator `"^"` to appear
///   after the integer digits for both `DfdlValue::Int` and `DfdlValue::Decimal`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
#[test]
fn test_format_text_number_decimal_separator_always_shown() {
    use dfdl_core::infoset::DfdlValue;
    // Arrange an integer value formatted with custom decimal separator "^".
    let val = DfdlValue::Int(5);
    let res = format_text_number(&val, Some("'$'#0."), "^", ",", None, Default::default());
    // Trailing decimal point in the pattern forces "^" after "5".
    assert_eq!(res, "$5^");

    // Verify identical formatting for an integral DfdlValue::Decimal.
    let val_dec = DfdlValue::Decimal(alloc::string::String::from("5"));
    let res_dec = format_text_number(&val_dec, Some("'$'#0."), "^", ",", None, Default::default());
    assert_eq!(res_dec, "$5^");
}
/// Default ICU behaviour is half-even rounding, never truncation (DFDL §13.7.1.4).
///
/// Verifies `format_text_number` (via helper `fmt`) across fractional
/// carry-overs, exact half-way ties, integer-only patterns, and `RoundDown`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
#[test]
fn test_format_text_number_rounds_instead_of_truncating() {
    use dfdl_sir::types::TextNumberRoundingMode::*;
    // 0.129 rounds up to 0.13 under RoundHalfEven rather than truncating to 0.12.
    assert_eq!(fmt("0.129", "0.00", RoundHalfEven, None), "0.13");
    // Exact tie 0.125 rounds to even digit '2' -> "0.12".
    assert_eq!(fmt("0.125", "0.00", RoundHalfEven, None), "0.12");
    // Zero fractional places in pattern ("####") rounds 10.9 up to "11".
    assert_eq!(fmt("10.9", "####", RoundHalfEven, None), "11");
    // Explicit RoundDown truncates toward zero -> "0.12".
    assert_eq!(fmt("0.129", "0.00", RoundDown, None), "0.12");
    // Carry propagation across all 9s expands integer digit count ("9.999" -> "10.00").
    assert_eq!(fmt("9.999", "0.00", RoundHalfEven, None), "10.00");
}

/// Explicit and pattern-implied rounding increments (e.g. `0.020` => step 0.02).
///
/// Verifies that `format_text_number` quantizes values to either an explicit
/// `textNumberRoundingIncrement` or the non-zero digit increment embedded
/// directly in `textNumberPattern`, while preserving pattern trailing zeros.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
#[test]
fn test_format_text_number_rounding_increment() {
    use dfdl_sir::types::TextNumberRoundingMode::*;
    // Explicit increment "0.02": 0.128 is closer to 0.12 than 0.14; trailing '0' kept by "0.020".
    assert_eq!(
        fmt("0.128", "#,##0.020", RoundHalfEven, Some("0.02")),
        "0.120"
    );
    // Implicit increment derived from pattern digits "0.020" produces the same quantized result.
    assert_eq!(fmt("0.128", "#,##0.020", RoundHalfEven, None), "0.120");
    // Explicit increment "1" with tie 1235.5 rounds half-even to "1236".
    assert_eq!(fmt("1235.5", "##00", RoundHalfEven, Some("1")), "1236");
}

/// Scientific patterns accept E-notation input, small magnitudes and round the mantissa.
///
/// Verifies mantissa rounding, exponent sign/padding (`E+000` vs `E0`),
/// tiny sub-double decimal strings (`8.6E-200`), and carry-over normalization
/// when rounding bumps `9.996` to `1.00E1`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
#[test]
fn test_format_text_number_scientific_rounding() {
    use dfdl_sir::types::TextNumberRoundingMode::*;
    // Pattern "0.0#E+000" with increment "1" rounds mantissa 8.6 -> 9.0, preserving E-200.
    assert_eq!(
        fmt("8.6E-200", "0.0#E+000", RoundHalfEven, Some("1")),
        "9.0E-200"
    );
    // Small positive decimal normalizes to 1-digit integer mantissa with negative exponent.
    assert_eq!(fmt("0.00123", "0.00E0", RoundHalfEven, None), "1.23E-3");
    // Rounding 9.996 to 2 fractional digits carries to 10.00, shifting exponent to E1.
    assert_eq!(fmt("9.996", "0.00E0", RoundHalfEven, None), "1.00E1");
}

/// Verifies that numbers with unauthorized `.` are rejected when
/// `textStandardDecimalSeparator` is not `.`.
///
/// Tests both `normalize_text_number` (strict pattern path) and
/// `parse_flexible_f64_with_props` (lax float path) with `decimal_sep = ":"`
/// and `grouping_sep = ","`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
#[test]
fn test_reject_unauthorized_dot_when_decimal_sep_is_non_dot() {
    let t = TextTrimKind::None;
    // Colon is decimal separator; '5.00' contains unauthorized dot and must be rejected.
    assert!(normalize_text_number("5.00", Some("0.00"), ":", ",", None, t).is_none());
    assert!(parse_flexible_f64_with_props("5.00", ":", ",", None, None, None, false).is_none());

    // '5:00' contains valid decimal separator and must succeed, normalizing ':' -> '.'.
    assert_eq!(
        normalize_text_number("5:00", Some("0.00"), ":", ",", None, t),
        Some((false, alloc::string::String::from("5.00")))
    );
    // Flexible float parser resolves "5:00" to 5.0 when ':' is decimal_sep.
    assert_eq!(
        parse_flexible_f64_with_props("5:00", ":", ",", None, None, None, false),
        Some(5.0)
    );
}

/// Verifies virtual decimal (`V`), scaling (`P`), pattern affix extraction,
/// and core flexible integer/float normalization paths.
///
/// # Invariants
///
/// - `V` inserts an implied decimal point counted from the right of the
///   digit string, zero-padding on the left when input has fewer digits than
///   the post-`V` places.
/// - Leading `P` characters scale down (implied zeros after decimal point);
///   trailing `P` characters scale up (implied trailing integer zeros).
/// - Explicit decimal separators in input data are invalid when a pattern uses
///   `V` or `P`.
/// - Flexible integer (`parse_flexible_int_i64`, `parse_flexible_uint_u64`)
///   and float (`parse_flexible_f64_with_props`) parsers handle hex literals,
///   exact integral floats (`42.000` vs `42.001`), signed infinities, grouping
///   separators, and custom or empty `exponentRep`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
#[test]
fn test_apply_virtual_decimal_and_scaling() {
    // V virtual decimal: two implied fractional digits from the right.
    assert_eq!(
        apply_virtual_decimal_and_scaling("123", "##0V00;-##0V00"),
        "1.23"
    );
    // Input shorter than post-V width pads with leading "0." -> "0.05".
    assert_eq!(apply_virtual_decimal_and_scaling("5", "##0V00"), "0.05");
    // Large integer string scales without precision loss.
    assert_eq!(
        apply_virtual_decimal_and_scaling("999999999", "######0V00"),
        "9999999.99"
    );

    // P on left: two implied zeros inserted between decimal point and digits.
    assert_eq!(
        apply_virtual_decimal_and_scaling("123", "PP000;-PP000"),
        "0.00123"
    );

    // P on right: two implied trailing zeros appended before suffix '+'/'-'.
    assert_eq!(
        apply_virtual_decimal_and_scaling("123", "##0PP+;##0PP-"),
        "12300"
    );

    // Affixes with P on right: positive subpattern extracts suffix "+" without swallowing 'P'.
    let (pos_pre, pos_suf, _, _) = extract_pattern_affixes("##0PP+");
    assert_eq!(pos_pre, "");
    assert_eq!(pos_suf, "+");

    // Negative subpattern extracts suffix "-" cleanly.
    let (neg_pre, neg_suf, _, _) = extract_pattern_affixes("##0PP-");
    assert_eq!(neg_pre, "");
    assert_eq!(neg_suf, "-");

    // Normalization of "123-" with "##0PP+;##0PP-" strips '-' (neg=true) and scales by 100.
    let t = TextTrimKind::None;
    assert_eq!(
        normalize_text_number("123-", Some("##0PP+;##0PP-"), ".", ",", None, t),
        Some((true, alloc::string::String::from("12300")))
    );

    // Explicit decimal point with V/P must be rejected.
    assert!(normalize_text_number("1.23", Some("##0V00"), ".", ",", None, t).is_none());
    assert!(normalize_text_number("1.23", Some("PP000"), ".", ",", None, t).is_none());

    // Flexible i64 and u64 parsing with hex prefixes and exact-integral float strings.
    assert_eq!(parse_flexible_int_i64("-0x10"), Some(-16));
    assert_eq!(parse_flexible_uint_u64("0x20"), Some(32));
    assert_eq!(parse_flexible_uint_u64("42.000"), Some(42));
    assert_eq!(parse_flexible_uint_u64("42.001"), None);

    // Flexible f64 with +INF, -INF, and leading positive sign.
    assert_eq!(
        parse_flexible_f64_with_props("+INF", ".", ",", Some("INF"), None, None, false),
        Some(f64::INFINITY)
    );
    assert_eq!(
        parse_flexible_f64_with_props("-INF", ".", ",", Some("INF"), None, None, false),
        Some(f64::NEG_INFINITY)
    );
    assert_eq!(
        parse_flexible_f64_with_props("+42.5", ".", ",", None, None, None, false),
        Some(42.5)
    );

    // Grouping separator removal and exponential notation normalization (empty vs custom exp_rep).
    assert_eq!(
        parse_flexible_f64_with_props("1,234.56", ".", ",", None, None, None, false),
        Some(1234.56)
    );
    assert_eq!(
        parse_flexible_f64_with_props("1.23+04", ".", ",", None, None, Some(""), false),
        Some(12300.0)
    );
    assert_eq!(
        parse_flexible_f64_with_props("1.23e02", ".", ",", None, None, Some("e"), false),
        Some(123.0)
    );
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
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160)
/// - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
#[test]
fn test_numbers_parser_extended_coverage() {
    // 1. Pattern pad positions: verify pad escape extraction and normalization for each slot.
    // Pad after prefix ("ABC*_##0"): '_' pads between "ABC" and digits.
    let (_, _, _, pad_after_pre) = extract_pattern_affixes("ABC*_##0");
    assert_eq!(pad_after_pre, Some(('_', PatternPadPos::AfterPrefix)));
    assert_eq!(
        normalize_text_number(
            "ABC___42",
            Some("ABC*_##0"),
            ".",
            ",",
            None,
            TextTrimKind::None
        ),
        Some((false, alloc::string::String::from("42")))
    );

    // Pad before suffix ("##0*_DEF"): '_' pads between digits and "DEF".
    let (_, _, _, pad_before_suf) = extract_pattern_affixes("##0*_DEF");
    assert_eq!(pad_before_suf, Some(('_', PatternPadPos::BeforeSuffix)));
    assert_eq!(
        normalize_text_number(
            "42___DEF",
            Some("##0*_DEF"),
            ".",
            ",",
            None,
            TextTrimKind::None
        ),
        Some((false, alloc::string::String::from("42")))
    );

    // Pad after suffix ("##0DEF*_"): '_' pads after "DEF".
    let (_, _, _, pad_after_suf) = extract_pattern_affixes("##0DEF*_");
    assert_eq!(pad_after_suf, Some(('_', PatternPadPos::AfterSuffix)));
    assert_eq!(
        normalize_text_number(
            "42DEF___",
            Some("##0DEF*_"),
            ".",
            ",",
            None,
            TextTrimKind::None
        ),
        Some((false, alloc::string::String::from("42")))
    );

    // 2. Text trimming head and tail: pad_char="*" stripped only on configured end.
    assert_eq!(
        normalize_text_number("**123", None, ".", ",", Some("*"), TextTrimKind::Head),
        Some((false, alloc::string::String::from("123")))
    );
    assert_eq!(
        normalize_text_number("123**", None, ".", ",", Some("*"), TextTrimKind::Tail),
        Some((false, alloc::string::String::from("123")))
    );
    // Input consisting solely of pad characters trims to empty and returns None.
    assert_eq!(
        normalize_text_number("****", None, ".", ",", Some("*"), TextTrimKind::Head),
        None
    );

    // 3. Negative pattern with parentheses rejecting leading minus when '-' is not the negative affix.
    assert_eq!(
        normalize_text_number(
            "-123",
            Some("#,##0;(#,##0)"),
            ".",
            ",",
            None,
            TextTrimKind::None
        ),
        None
    );

    // 4. Trailing sign variations: trailing '-'/'+' accepted when no explicit negative subpattern overrides.
    assert_eq!(
        normalize_text_number("123-", Some("#,##0"), ".", ",", None, TextTrimKind::None),
        Some((true, alloc::string::String::from("123")))
    );
    assert_eq!(
        normalize_text_number("123+", Some("#,##0"), ".", ",", None, TextTrimKind::None),
        Some((false, alloc::string::String::from("123")))
    );
    // Unpatterned trailing '-' and '+' behave identically under default normalization.
    assert_eq!(
        normalize_text_number("456-", None, ".", ",", None, TextTrimKind::None),
        Some((true, alloc::string::String::from("456")))
    );
    assert_eq!(
        normalize_text_number("456+", None, ".", ",", None, TextTrimKind::None),
        Some((false, alloc::string::String::from("456")))
    );

    // 5. Empty inputs to flexible integer parsers must fail cleanly with None.
    assert_eq!(parse_flexible_int_i64(""), None);
    assert_eq!(parse_flexible_uint_u64(""), None);

    // 6. parse_flexible_f64_with_props infinity representation, grouping separator, and exponent reps.
    // Case-insensitive flag (true) accepts custom inf_rep="Infinity" with leading sign.
    assert_eq!(
        parse_flexible_f64_with_props(
            "+Infinity",
            ".",
            ",",
            Some("NaN"),
            Some("Infinity"),
            None,
            true
        ),
        Some(f64::INFINITY)
    );
    assert_eq!(
        parse_flexible_f64_with_props(
            "-Infinity",
            ".",
            ",",
            Some("NaN"),
            Some("Infinity"),
            None,
            true
        ),
        Some(f64::NEG_INFINITY)
    );
    // Grouping separator ',' stripped before float parse.
    assert_eq!(
        parse_flexible_f64_with_props("1,234.5", ".", ",", None, None, None, false),
        Some(1234.5)
    );
    // Custom exponent separator "x" maps "1.2x3" -> 1.2e3 = 1200.0.
    assert_eq!(
        parse_flexible_f64_with_props("1.2x3", ".", ",", None, None, Some("x"), false),
        Some(1200.0)
    );
    // Empty exponent representation directly signaled by '+' (and plain integers still parse).
    assert_eq!(
        parse_flexible_f64_with_props("1.2+3", ".", ",", None, None, Some(""), false),
        Some(1200.0)
    );
    assert_eq!(
        parse_flexible_f64_with_props("123", ".", ",", None, None, Some(""), false),
        Some(123.0)
    );

    // 7. parse_strict_int_i64 head/tail trim and grouping rejection.
    // Pad char '#' is trimmed before strict pattern matching against "##0".
    assert_eq!(
        parse_strict_int_i64("##42", Some("##0"), ".", ",", Some("#"), TextTrimKind::Head),
        Some(42)
    );
    assert_eq!(
        parse_strict_int_i64("42##", Some("##0"), ".", ",", Some("#"), TextTrimKind::Tail),
        Some(42)
    );
    // Pattern without grouping rejects input containing grouping separator with invalid group lengths.
    assert_eq!(
        parse_strict_int_i64("1,234,56", Some("0000"), ".", ",", None, TextTrimKind::None),
        None
    );

    // 8. parse_flexible_bool empty and whitespace-only inputs return None.
    assert_eq!(parse_flexible_bool(""), None);
    assert_eq!(parse_flexible_bool("  "), None);

    // 9. All 4 PatternPadPos variants in extract_pattern_affixes & strip_pattern_affixes_and_pad.
    // BeforePrefix: "*#$#,##0" -> pad char '#' precedes prefix "$".
    let (p1, s1, _, pad1) = extract_pattern_affixes("*#$#,##0");
    assert_eq!(pad1, Some(('#', PatternPadPos::BeforePrefix)));
    assert_eq!(
        strip_pattern_affixes_and_pad("###$1234", p1, s1, pad1),
        Some("1234")
    );

    // AfterPrefix: "$*##,##0" -> pad char '#' follows prefix "$".
    let (p2, s2, _, pad2) = extract_pattern_affixes("$*##,##0");
    assert_eq!(pad2, Some(('#', PatternPadPos::AfterPrefix)));
    assert_eq!(
        strip_pattern_affixes_and_pad("$###1234", p2, s2, pad2),
        Some("1234")
    );

    // BeforeSuffix: "#,##0*#%" -> pad char '#' precedes suffix "%".
    let (p3, s3, _, pad3) = extract_pattern_affixes("#,##0*#%");
    assert_eq!(pad3, Some(('#', PatternPadPos::BeforeSuffix)));
    assert_eq!(
        strip_pattern_affixes_and_pad("1234###%", p3, s3, pad3),
        Some("1234")
    );

    // AfterSuffix: "#,##0%*#" -> pad char '#' follows suffix "%".
    let (p4, s4, _, pad4) = extract_pattern_affixes("#,##0%*#");
    assert_eq!(pad4, Some(('#', PatternPadPos::AfterSuffix)));
    assert_eq!(
        strip_pattern_affixes_and_pad("1234%###", p4, s4, pad4),
        Some("1234")
    );

    // 10. parse_flexible_f64_with_props with non-standard decimal separator ',' rejecting '.' in input.
    assert_eq!(
        parse_flexible_f64_with_props("12.34", ",", " ", None, None, None, false),
        None
    );

    // 11. extract_dual_grouping_sizes with trailing comma (primary == 0) or no comma yields (None, None).
    assert_eq!(extract_dual_grouping_sizes("###,"), (None, None));
    assert_eq!(extract_dual_grouping_sizes("###"), (None, None));

    // 12. parse_strict_int_i64 empty clean string and 0x hex prefix rejection.
    assert_eq!(
        parse_strict_int_i64("", None, ".", ",", None, TextTrimKind::None),
        None
    );
    assert_eq!(
        parse_strict_int_i64("0x123", None, ".", ",", None, TextTrimKind::None),
        None
    );
    assert_eq!(
        parse_strict_int_i64("-0x123", None, ".", ",", None, TextTrimKind::None),
        None
    );

    // 13. parse_strict_int_i64 without pattern accepts valid grouping and rejects non-digits.
    assert_eq!(
        parse_strict_int_i64("1,234", None, ".", ",", None, TextTrimKind::None),
        Some(1234)
    );
    assert_eq!(
        parse_strict_int_i64("12a34", None, ".", ",", None, TextTrimKind::None),
        None
    );

    // 14. parse_strict_int_i64 strict two-subpattern affix enforcement (DFDL §13.6).
    // Negative subpattern "[#,##0]" requires brackets, rejecting plain "-123".
    assert_eq!(
        parse_strict_int_i64(
            "-123",
            Some("+#,##0;[#,##0]"),
            ".",
            ",",
            None,
            TextTrimKind::None
        ),
        None
    );
    // Positive subpattern requires leading '+'.
    assert_eq!(
        parse_strict_int_i64(
            "+123",
            Some("+#,##0;[#,##0]"),
            ".",
            ",",
            None,
            TextTrimKind::None
        ),
        Some(123)
    );
    // Bracketed input matches negative subpattern "[#,##0]" -> -123.
    assert_eq!(
        parse_strict_int_i64(
            "[123]",
            Some("+#,##0;[#,##0]"),
            ".",
            ",",
            None,
            TextTrimKind::None
        ),
        Some(-123)
    );
    // Explicit "-#,##0" negative subpattern accepts "-123".
    assert_eq!(
        parse_strict_int_i64(
            "-123",
            Some("+#,##0;-#,##0"),
            ".",
            ",",
            None,
            TextTrimKind::None
        ),
        Some(-123)
    );
}

/// Verifies that an empty negative subpattern (`"0000;"`) falls back to
/// default minus-sign handling, and that unquoted literal suffixes in
/// single-subpattern templates (e.g. `"######number"`) are strictly required.
///
/// # Invariants
///
/// - `"0000;"` has an empty negative subpattern after `;`, so `"-6000"` still
///   parses as negative `-6000` in both `normalize_text_number` and `parse_strict_int_i64`.
/// - `"######number"` encodes `"number"` as a mandatory literal suffix; `"123"`
///   without `"number"` is rejected while `"123number"` parses as `123`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
#[test]
fn test_empty_negative_subpattern_preserves_minus_sign() {
    // Empty negative subpattern after ';' preserves standard leading '-' normalization.
    assert_eq!(
        normalize_text_number("-6000", Some("0000;"), ".", ",", None, TextTrimKind::None),
        Some((true, "6000".into()))
    );
    // Strict integer parse consumes '-' and returns -6000.
    assert_eq!(
        parse_strict_int_i64("-6000", Some("0000;"), ".", ",", None, TextTrimKind::None),
        Some(-6000)
    );
    // Missing mandatory literal suffix "number" is rejected in strict mode.
    assert_eq!(
        parse_strict_int_i64(
            "123",
            Some("######number"),
            ".",
            ",",
            None,
            TextTrimKind::None
        ),
        None
    );
    // Present literal suffix "number" is stripped, yielding 123.
    assert_eq!(
        parse_strict_int_i64(
            "123number",
            Some("######number"),
            ".",
            ",",
            None,
            TextTrimKind::None
        ),
        Some(123)
    );
}

/// Verifies strict `f64` parsing with a virtual decimal point (`V`) pattern.
///
/// # Invariants
///
/// - `"1234"` against `"00V00"` inserts the decimal point before the final
///   two digits, yielding `12.34`.
/// - `"12.34"` containing an explicit `.` is rejected (`None`) because `V`
///   forbids an explicit decimal separator in the wire representation.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
#[test]
fn test_parse_strict_f64_virtual_decimal_scaling() {
    let opts = StrictFloatOptions::default();
    // "1234" with 2 virtual decimal places -> 12.34.
    assert_eq!(
        parse_strict_f64("1234", Some("00V00"), ".", ",", opts),
        Some(12.34)
    );
    // Explicit '.' in input violates virtual decimal 'V' contract -> None.
    assert_eq!(
        parse_strict_f64("12.34", Some("00V00"), ".", ",", opts),
        None
    );
}

/// Verifies that `normalize_text_number` preserves zero digits and strips
/// internal space padding only when `TextTrimKind::None` does not collapse
/// `pad_char = "0"` digits.
///
/// # Invariants
///
/// - When `pad_char = Some("0")` and `trim_kind = TextTrimKind::None`, no head
///   zero trimming occurs, preserving large 64-bit magnitudes with `V`
///   scaling (`"92233720368547758.08"`).
/// - Space pad characters (`pad_char = Some(" ")`) are still stripped cleanly
///   around/within unpatterned inputs when `TextTrimKind::None` is passed.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
#[test]
fn test_normalize_text_number_preserves_zero_digits_when_trim_none() {
    // pad_char="0" with TextTrimKind::None must not strip leading/interior '0' digits; V00 scales by 10^-2.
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
    // Unpatterned input with pad_char=" " strips space characters -> "999".
    assert_eq!(
        normalize_text_number("9 99", None, ".", ",", Some(" "), TextTrimKind::None),
        Some((false, String::from("999")))
    );
}

/// Verifies strict-mode pattern guards for exponential notation, case
/// sensitivity, integer grouping vs. decimal separator disambiguation, and
/// trailing minus rejection.
///
/// # Invariants
///
/// - Non-exponential patterns (`"0.00"`, `"'EUR'0.00"`) reject `E`/`e` in
///   the fractional body; quoted `'E'` does not enable exponent parsing.
/// - With `ignore_case = false` (default `StrictFloatOptions`), `"0.00E0"`
///   rejects lowercase `'e'` and accepts uppercase `'E'`.
/// - Integer pattern `"#,##0"` with `decimal_sep = ","` and `grouping_sep = "."`
///   rejects `"1,234"` because `,` is configured as decimal separator, not
///   grouping separator.
/// - Strict normalization (`strict = true`) retains trailing `'-'` inside the
///   normalized string so `parse_strict_f64` rejects `"12.34-"` when `"0.00"`
///   defines no negative suffix.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
#[test]
fn test_p1_strict_number_pattern_and_trailing_sign_guards() {
    let opts = StrictFloatOptions::default();
    // P1-7: Non-exponential pattern must reject exponent in fractional tail; quoted 'E' is literal.
    assert_eq!(
        parse_strict_f64("1.5E2", Some("0.00"), ".", ",", opts),
        None
    );
    assert_eq!(
        parse_strict_f64("1.5e2", Some("'EUR'0.00"), ".", ",", opts),
        None
    );
    // P1-7: Case sensitivity on exponent when ignoreCase='no' (default opts).
    assert_eq!(
        parse_strict_f64("1.5e2", Some("0.00E0"), ".", ",", opts),
        None
    );
    assert_eq!(
        parse_strict_f64("1.5E2", Some("0.00E0"), ".", ",", opts),
        Some(150.0)
    );
    // P1-7: Grouping ',' in pattern is a meta-character; with decimal_sep=',', "1,234" is invalid for an integer.
    assert_eq!(
        parse_strict_int_i64("1,234", Some("#,##0"), ",", ".", None, TextTrimKind::None),
        None
    );
    // P1-7: Strict mode rejects trailing '-' unless pattern defines negative suffix;
    // normalize_text_number_with_policy leaves '-' unstripped so strict float parse fails.
    assert_eq!(
        normalize_text_number_with_policy(
            "12.34-",
            Some("0.00"),
            ".",
            ",",
            None,
            TextTrimKind::None,
            true
        ),
        Some((false, String::from("12.34-")))
    );
    assert_eq!(
        parse_strict_f64("12.34-", Some("0.00"), ".", ",", opts),
        None
    );
}

/// Comprehensive regression test suite covering wave PU4A fixes across pattern
/// affixes, virtual decimals, percent/per-mille scaling, rounding validation,
/// zoned decimal ASCII/EBCDIC sign styles, and TDML edge cases.
///
/// # Sub-cases Verified
///
/// - **P0-16**: `expand_exponent` preserves sign on `"-1.0E7"` for
///   `format_text_number` and `encode_zoned_number`.
/// - **P0-17**: Head trimming of `'0'` preserves trailing zeros (`"00100"` ->
///   `"100"`) and collapses all-zero input (`"0000"`) to `"0"`.
/// - **P0-18**: `%` (1/100) and `‰` (1/1000) scale values on parse, unparse,
///   and `RoundUnnecessary` validation.
/// - **P0-19**: Quoted `'V'`/`'P'` and lowercase `'v'`/`'p'` do not trigger
///   virtual-decimal/scaling mode; `PP000` formatting and `##0PP` strict int
///   parsing scale accurately.
/// - **P0-20**: Zoned unparse rejects negative values when pattern lacks `+`.
/// - **P1-26 / P1-30**: Single `'+'` subpattern, asymmetric affixes, quoted
///   `';'`, significant digits `'@'`, and negative subpattern pad escapes.
/// - **P1-28 / P2-12**: Strict `'+'` and missing-grouping rejections, plus
///   `parse_lax_decimal_int_i64` boundary (`i64::MIN`) and prefix rejections.
/// - **P1-29**: Custom `exp_rep` rejects default `'E'`, float overflow returns
///   `None`, and affixed `INF` parses under strict float rules.
/// - **P1-30**: `round_to_increment` with scientific increment `"1E-2"` and
///   zoned unparse with explicit `"0.05"` increment.
/// - **P1-36 / P1-20**: EBCDIC zoned ignores `textZonedSignStyle`, strict
///   unsigned zoned rejects signed overpunch `'A'`, and lax unsigned accepts digits.
/// - **P2-11 / P2-15**: Fixed (`"00.00E0"`) vs. engineering (`"#00.##E00"` vs.
///   `"00.##E00"`) scientific notation, `"#.00"`, and `"##.##;"`.
/// - **Gate-4 TDML**: Negative single subpattern (`"-###"`), multi-char
///   `exponentRep = "exp"`, and custom single-char `exponentRep = "X"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160)
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170)
#[test]
fn test_wave_pu4a_numbers_patterns_zoned_and_rounding() {
    use crate::rounding::{expand_exponent, round_to_increment, NumberRounding};
    use dfdl_core::infoset::DfdlValue;
    use dfdl_sir::types::{TextNumberRoundingMode, TextZonedSignStyle};

    // P0-16: expand_exponent preserves leading '-'/'+' for format_text_number and encode_zoned_number.
    assert_eq!(expand_exponent("-1.0E7"), "-10000000");
    let def_round = NumberRounding::default();
    // Double -1e7 formats with grouping and fractional ".00".
    assert_eq!(
        format_text_number(
            &DfdlValue::Double(-1e7),
            Some("#,##0.00"),
            ".",
            ",",
            None,
            def_round
        ),
        "-10,000,000.00"
    );
    // Zoned negative "-1.5E2" (-150) overpunches last digit '0' in ASCII standard -> 'p'.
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
    // "50%" divides by 100 on parse -> "0.5"; 0.5 multiplies by 100 on unparse -> "50%".
    assert_eq!(
        normalize_text_number("50%", Some("0%"), ".", ",", None, TextTrimKind::None),
        Some((false, String::from("0.5")))
    );
    assert_eq!(
        format_text_number(
            &DfdlValue::Double(0.5),
            Some("0%"),
            ".",
            ",",
            None,
            def_round
        ),
        "50%"
    );
    // "5‰" divides by 1000 on parse -> "0.005"; 0.005 multiplies by 1000 on unparse -> "5‰".
    assert_eq!(
        normalize_text_number("5‰", Some("0‰"), ".", ",", None, TextTrimKind::None),
        Some((false, String::from("0.005")))
    );
    assert_eq!(
        format_text_number(
            &DfdlValue::Double(0.005),
            Some("0‰"),
            ".",
            ",",
            None,
            def_round
        ),
        "5‰"
    );

    // P0-19: Quoted 'V'/'P' literals, lowercase 'v'/'p', PP000 unparse, strict int V/P.
    assert!(!pattern_has_unquoted_vp("'Price:' 0.00"));
    assert!(!pattern_has_unquoted_vp("00v00"));
    // Quoted literal prefix "'Price:' " is matched and stripped cleanly.
    assert_eq!(
        normalize_text_number(
            "Price: 12.34",
            Some("'Price:' 0.00"),
            ".",
            ",",
            None,
            TextTrimKind::None
        ),
        Some((false, String::from("12.34")))
    );
    // PP000 scales 0.0012 -> "120" and 0.0005 -> "050" (two implied leading zeros, 3 digits emitted).
    assert_eq!(
        format_text_number(
            &DfdlValue::Decimal("0.0012".into()),
            Some("PP000"),
            ".",
            ",",
            None,
            def_round
        ),
        "120"
    );
    assert_eq!(
        format_text_number(
            &DfdlValue::Decimal("0.0005".into()),
            Some("PP000"),
            ".",
            ",",
            None,
            def_round
        ),
        "050"
    );
    // Strict integer parsing with "##0PP" multiplies "12" by 100 -> 1200.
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
    // Single "+000" formats negative -42 with '-' replacing '+' sign position.
    assert_eq!(
        format_text_number(
            &DfdlValue::Int(-42),
            Some("+000"),
            ".",
            ",",
            None,
            def_round
        ),
        "-042"
    );
    // Strict integer parse mirrors "+000" by accepting "-042" -> -42.
    assert_eq!(
        parse_strict_int_i64("-042", Some("+000"), ".", ",", None, TextTrimKind::None),
        Some(-42)
    );
    // Two-subpattern "+#0;#0": "+5" matches positive subpattern (+5), "5" matches negative subpattern (-5).
    assert_eq!(
        parse_strict_int_i64("+5", Some("+#0;#0"), ".", ",", None, TextTrimKind::None),
        Some(5)
    );
    assert_eq!(
        parse_strict_int_i64("5", Some("+#0;#0"), ".", ",", None, TextTrimKind::None),
        Some(-5)
    );
    // Quoted ';' inside "0';'0;(-0';'0)" does not split subpatterns prematurely.
    assert_eq!(
        format_text_number(
            &DfdlValue::Int(-12),
            Some("0';'0;(-0';'0)"),
            ".",
            ",",
            None,
            def_round
        ),
        "(-12)"
    );
    // Significant-digit pattern "@@@" rounds 1234 to 3 sig digits ("1230") and pads 12 ("12.0").
    assert_eq!(
        format_text_number(
            &DfdlValue::Int(1234),
            Some("@@@"),
            ".",
            ",",
            None,
            def_round
        ),
        "1230"
    );
    assert_eq!(
        format_text_number(&DfdlValue::Int(12), Some("@@@"), ".", ",", None, def_round),
        "12.0"
    );
    // Positive subpattern supplies pad char '*' and width 5 (###00), while negative subpattern supplies suffix '-' -> "**42-".
    assert_eq!(
        format_text_number(
            &DfdlValue::Int(-42),
            Some("**###00;*/###00-"),
            ".",
            ",",
            None,
            def_round
        ),
        "**42-"
    );

    // P1-28 & P2-12: strict '+' rejection, missing grouping rejection, parse_lax_decimal_int_i64.
    // Strict mode rejects leading '+' when pattern "000" omits '+'.
    assert_eq!(
        parse_strict_int_i64("+42", Some("000"), ".", ",", None, TextTrimKind::None),
        None
    );
    // Strict mode rejects ungrouped "1234" when pattern "#,##0" requires grouping separators.
    assert_eq!(
        parse_strict_int_i64("1234", Some("#,##0"), ".", ",", None, TextTrimKind::None),
        None
    );
    // Lax decimal integer parser rejects hex prefixes and currency symbols, while accepting i64::MIN exactly.
    assert_eq!(parse_lax_decimal_int_i64("0x10", ","), None);
    assert_eq!(parse_lax_decimal_int_i64("$50", ","), None);
    assert_eq!(
        parse_lax_decimal_int_i64("-9223372036854775808", ","),
        Some(i64::MIN)
    );

    // P1-29: Custom exp_rep rejects 'E', finite float overflow returns None, affixed Inf works in strict.
    assert_eq!(
        parse_flexible_f64_with_props("1.5E2", ".", ",", None, None, Some("x"), false),
        None
    );
    assert_eq!(
        parse_flexible_f64_with_props("1e400", ".", ",", None, None, None, false),
        None
    );
    assert_eq!(
        parse_strict_f64(
            "(INF)",
            Some("0;(0)"),
            ".",
            ",",
            StrictFloatOptions::default()
        ),
        Some(f64::NEG_INFINITY)
    );

    // P1-30: round_to_increment with scientific notation + zoned explicit increment.
    // Increment "1E-2" (0.01) rounds "1.234" half-even to ("1", "230").
    assert_eq!(
        round_to_increment(
            "1",
            "234",
            "1E-2",
            TextNumberRoundingMode::RoundHalfEven,
            false
        ),
        Some(("1".into(), "230".into()))
    );
    // Zoned unparse of 1.23 with "+0V00" and increment 0.05 rounds to 1.25 -> "125".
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
    // is_ebcdic=true, decimal_signed=true, Lax: plain trailing digit '4' is accepted as positive.
    assert_eq!(
        parse_zoned_number(
            "1234",
            Some("0000+"),
            TextZonedSignStyle::AsciiCaRealiaModified,
            true,
            true,
            dfdl_sir::types::TextNumberCheckPolicy::Lax,
        )
        .ok()
        .as_deref(),
        Some("1234")
    );
    // EBCDIC signed positive overpunch 'S' (0xE2) decodes to digit '2' regardless of AsciiStandard arg.
    assert_eq!(
        parse_zoned_number(
            "012S",
            Some("0000+"),
            TextZonedSignStyle::AsciiStandard,
            true,
            true,
            dfdl_sir::types::TextNumberCheckPolicy::Strict,
        )
        .ok()
        .as_deref(),
        Some("0122")
    );
    // Strict unsigned zoned (decimal_signed=false) rejects EBCDIC signed overpunch 'A'.
    assert!(parse_zoned_number(
        "012A",
        Some("0000+"),
        TextZonedSignStyle::AsciiStandard,
        true,
        false,
        dfdl_sir::types::TextNumberCheckPolicy::Strict,
    )
    .is_err());
    // Unsigned zoned encode emits plain trailing digit without sign overpunch ("0012").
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
    // Fixed integer-digit count (2 mandatory '0's) keeps 12.34E1 and carries 99.999 -> 10.00E1.
    assert_eq!(
        format_text_number(
            &DfdlValue::Double(123.45),
            Some("00.00E0"),
            ".",
            ",",
            None,
            def_round
        ),
        "12.34E1"
    );
    assert_eq!(
        format_text_number(
            &DfdlValue::Double(99.999),
            Some("00.00E0"),
            ".",
            ",",
            None,
            def_round
        ),
        "10.00E1"
    );
    // Leading '#' suppresses leading zero on values < 1 -> ".50".
    assert_eq!(
        format_text_number(
            &DfdlValue::Decimal("0.5".into()),
            Some("#.00"),
            ".",
            ",",
            None,
            def_round
        ),
        ".50"
    );
    // "##.##;" rounds 0.125 half-even to "0.12" with zero emitted before decimal point.
    assert_eq!(
        format_text_number(
            &DfdlValue::Decimal("0.125".into()),
            Some("##.##;"),
            ".",
            ",",
            None,
            def_round
        ),
        "0.12"
    );

    // Gate-4 TDML regression checks: negative single subpattern, custom exponentRep containing 'e', engineering E min-int.
    // Single pattern "-###" has '-' as positive prefix: "--123" is negative (-123), "-123" is positive (123).
    assert_eq!(
        parse_strict_int_i64("--123", Some("-###"), ".", ",", None, TextTrimKind::None),
        Some(-123)
    );
    assert_eq!(
        parse_strict_int_i64("-123", Some("-###"), ".", ",", None, TextTrimKind::None),
        Some(123)
    );
    // Multi-char exponentRep="exp" with decimal_sep="_" parses 1234567.89 * 10^2 cleanly.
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
    // Default 'E' is rejected when custom exp_rep="exp" is configured.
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
    // Engineering notation ("#00.##E00", max_int=3) shifts exponent to multiple of 3 -> "5X03".
    assert_eq!(
        format_text_number(
            &DfdlValue::Float(5000.0),
            Some("#00.##E00"),
            ".",
            ",",
            Some("X"),
            def_round
        ),
        "5X03"
    );
    // Fixed scientific ("00.##E00", min_int=max_int=2) uses 2 integer digits -> "50X02".
    assert_eq!(
        format_text_number(
            &DfdlValue::Float(5000.0),
            Some("00.##E00"),
            ".",
            ",",
            Some("X"),
            def_round
        ),
        "50X02"
    );
}
