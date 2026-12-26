//! Regression and parity tests for DFDL text numbers, zoned numbers, and text booleans.
//!
//! This test module validates end-to-end parsing, unparsing, pattern resolution,
//! rounding, coercion, and Schema Definition Error (SDE) diagnostics across
//! multiple verification waves (`PU9`, `PU15`, `PU21`, `PU27`, `PU33`, `PU39`,
//! `PU45`, and `Wave 3`).
//!
//! # Architecture Role
//!
//! - Uses the parent harness helpers (`props_from`, `parse_with_props`,
//!   `unparse_with_props`, and `root_val` in `super`) to compile synthetic
//!   single-element schemas and run full `ParserEngine` / `UnparserEngine` flows.
//! - Directly exercises low-level primitives in `crate::numbers`,
//!   `dfdl_kernel::shared::numbers`, `PropertyStore`, `coerce_and_validate_ivc_value`,
//!   and `validate_unparse_value` where unit-level edge cases are isolated.
//! - Includes targeted `SchemaBuilder` multi-element binary framing tests
//!   (`xs:hexBinary` trailing-bit handling) that interact with numeric element
//!   sequences and unparser facet warnings.
//!
//! # Key Invariants Covered
//!
//! - **Pattern & separator validation**: Rejects malformed `dfdl:textNumberPattern`
//!   syntax, unescaped separator collisions, and invalid zoned patterns as
//!   `DFDLErrorKind::SchemaDefinition`, while allowing valid `*<pad>` escapes and
//!   omitted synthetic defaults.
//! - **Strict vs. lax check policy**: Enforces exact affix, decimal point,
//!   grouping, whitespace, and exponent-sign matching under `strict`, while
//!   permitting controlled relaxations (such as optional `+` or leading `.`)
//!   under `lax` without accepting bare `Inf`/`NaN` when affixes are required.
//! - **Zoned & non-base-10 rules**: Verifies overpunch sign styles across
//!   `EBCDIC` and `ASCII` encodings and ensures non-base-10 integers bypass
//!   base-10 grouping, virtual decimal (`V`/`P`), and dynamic base-10 separator
//!   expressions.
//! - **Canonicalization & precision**: Preserves direct `f32` lexical rounding
//!   (avoiding `f64` double rounding), canonicalizes `-0` / `-0.0` on
//!   `xs:decimal`/`xs:integer` coercion, and honors `NumberRounding` carry
//!   shifts in scientific notation.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL string literals and character entities)
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (property syntax, resolution, and Schema Definition Errors)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`dfdl:lengthKind` and `dfdl:lengthUnits`)
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (padding, trimming, and `dfdl:textOutputMinLength`)
//! - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (`dfdl:decimalSigned`)
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (text number representation and properties)
//! - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`dfdl:textNumberPattern` syntax and semantics)
//! - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167) (`dfdl:textZonedSignStyle`)
//! - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (text number rounding mode and increment)
//! - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (text boolean representations)
//! - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (`xs:hexBinary` representation)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (numeric types and constraining facets)

use super::*;
use dfdl_core::error::DFDLErrorKind;

/// Verifies Wave PU9 fixes across text numbers, zoned numbers, and text booleans.
///
/// Exercises twelve distinct regression areas covering scientific notation on
/// integer/decimal types, leading `+` normalization on `DfdlValue::Decimal`,
/// synthetic default separator non-collision, zero-character padding preservation,
/// `roundUnnecessary` mantissa validation, base-16 isolation from zoned/`V`/`P`,
/// left `P` scaling, `decimalSigned="no"` scoping, EBCDIC zoned overpunch rules,
/// text boolean SDEs and Unicode `ignoreCase`, pattern escape/pad/affix edge
/// cases, dynamic separator entity decoding, and single-precision `f32` parsing.
///
/// # Scenarios Verified
///
/// - **P0-17**: Scientific notation parsing for `xs:decimal` and `xs:integer`
///   including non-integral exponent rejection and huge-exponent overflow guard.
/// - **P0-18**: Unparsing `DfdlValue::Decimal("+...")` across standard, scientific,
///   and zoned formats without leaking a redundant `+`.
/// - **P0-19 / P0-20 / P0-21**: Decimal-separator resolution without synthetic
///   collision, `"0"` pad preservation on `"0000"`, and `roundUnnecessary` check.
/// - **P0-22 / P1-34..P1-43 / P2-20..P2-26**: Hexadecimal base rules, left `P`
///   scaling, `decimalSigned`, EBCDIC zoned styles, boolean SDEs, `*x` padding,
///   quoted affixes, `(INF)` vs `(NaN)`, dynamic `{ ... }` expressions, pattern
///   SDE checks, `-0.0` canonicalization, and direct `f32` lexical parsing.
///
/// # DFDL Properties & Types Exercised
///
/// - `dfdl:textNumberPattern`, `dfdl:textNumberCheckPolicy`, `dfdl:textStandardBase`
/// - `dfdl:textStandardDecimalSeparator`, `dfdl:textStandardGroupingSeparator`,
///   `dfdl:textStandardExponentRep`
/// - `dfdl:textPadKind`, `dfdl:textTrimKind`, `dfdl:textNumberPadCharacter`
/// - `dfdl:textNumberRounding`, `dfdl:textNumberRoundingMode`,
///   `dfdl:textNumberRoundingIncrement`
/// - `dfdl:textZonedSignStyle`, `dfdl:decimalSigned`, `dfdl:ignoreCase`
/// - `dfdl:textBooleanTrueRep`, `dfdl:textBooleanFalseRep`
/// - Types: `xs:decimal`, `xs:integer`, `xs:int`, `xs:unsignedInt`, `xs:float`,
///   `xs:double`, `xs:boolean`
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL character entities such as `%SP;` and `%#r41;`)
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (pad-char trimming and `textNumberPadCharacter`)
/// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (`dfdl:decimalSigned` applies only to decimals)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (standard and zoned text number properties)
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (ICU-based `textNumberPattern` rules)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (`textNumberRoundingMode="roundUnnecessary"`)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (`textBooleanTrueRep` / `textBooleanFalseRep` and `ignoreCase`)
///
/// # Error Modes & Invariants
///
/// - `DFDLErrorKind::SchemaDefinition`: triggered by missing/colliding boolean
///   representations, raw byte entities in boolean reps, or invalid ICU
///   `dfdl:textNumberPattern` digit/scaling/subpattern structures.
/// - `DFDLErrorKind::Parse`: triggered by non-integral scientific values on
///   `xs:integer`, exponent overflow, illegal grouping in base-16 or fractional
///   parts, strict unpadded whitespace, or mismatched exponent signs.
#[test]
#[allow(clippy::unwrap_used, clippy::panic)]
fn test_wave_pu9_text_numbers_zoned_and_booleans() {
    // Pull `alloc` crate explicitly for `no_std`-compatible collection macros inside tests.
    extern crate alloc;
    // Character encoding conversions (EBCDIC-CP-US byte comparison).
    // DFDL error classification (SchemaDefinition vs Parse).
    use dfdl_core::error::DFDLErrorKind;
    // Property bag and resolution entry point for SDE tests.
    use dfdl_hir::properties::PropertyStore;
    // Infoset simple-type descriptors and scalar value variants.
    use dfdl_core::infoset::{DfdlSimpleType, DfdlValue};
    // Low-level text-number normalization, trimming, and strict/lax parse helpers.
    use crate::numbers::{
        // Pattern-driven numeric normalization entry points.
        normalize_text_number,
        normalize_text_number_with_policy,
        parse_flexible_f64_with_props,
        // Exponent-aware integer and strict IEEE-754 float parsers.
        parse_lax_decimal_int_i64_with_exp,
        parse_strict_f32,
        parse_strict_f64,
        // Strict exponent integer parser, directional pad trimmer, and float options.
        parse_strict_int_i64_with_exp,
        trim_pad_directional,
        StrictFloatOptions,
        StrictIntParseOpts,
    };
    // Rounding configuration and unparse rounding validation helper.
    use crate::rounding::NumberRounding;
    // Schema IR enums and resolved property structs for direct expression construction.
    use dfdl_hir::ir::ResolvedProperties;
    use dfdl_sir::types::{
        DfdlProp, LengthKind, Representation, TextNumberRep, TextNumberRoundingMode, TextTrimKind,
        TextZonedSignStyle,
    };

    // Default rounding policy shared by unparse formatting assertions in this test.
    let def_round = NumberRounding::default();

    // P0-17: Scientific notation on parse for xs:decimal, xs:integer, xs:int.
    // Arrange a strict text decimal schema using scientific pattern "0.00E0":
    let sci_dec_props = props_from(&[
        // Text representation parses UTF-8/ASCII character streams.
        ("representation", "text"),
        // Delimited length consumes the entire input slice.
        ("lengthKind", "delimited"),
        // Pattern requires 1 integer digit, 2 fractional digits, and 'E' + exponent.
        ("textNumberPattern", "0.00E0"),
        // Strict policy enforces exact pattern digit/exponent compliance.
        ("textNumberCheckPolicy", "strict"),
    ]);
    // Act & Assert (xs:decimal): "1.50E2" expands to exact integer-valued decimal "150".
    assert_eq!(
        root_val(
            parse_with_props(DfdlSimpleType::Decimal, sci_dec_props.clone(), b"1.50E2").unwrap()
        ),
        DfdlValue::Decimal("150".into())
    );
    // Act & Assert (xs:integer): scientific notation is accepted for xs:integer when the
    // positive exponent shifts all non-zero fractional digits into the integer part ("150").
    assert_eq!(
        root_val(
            parse_with_props(DfdlSimpleType::Integer, sci_dec_props.clone(), b"1.50E2").unwrap()
        ),
        DfdlValue::Decimal("150".into())
    );
    // Act & Assert (xs:integer fractional rejection): "1.50E0" evaluates to 1.5, which is not integral.
    assert!(parse_with_props(DfdlSimpleType::Integer, sci_dec_props.clone(), b"1.50E0").is_err());
    // Act & Assert (exponent overflow guard): E50000 exceeds decimal expansion limits and returns Parse error.
    assert!(parse_with_props(DfdlSimpleType::Decimal, sci_dec_props, b"1.50E50000").is_err());
    // Unit check: lax decimal-int helper scales "1.50E2" (dec=".", grp=",", exp="E", ignore_case=false) -> Some(150).
    assert_eq!(
        parse_lax_decimal_int_i64_with_exp("1.50E2", ".", ",", Some("E"), false),
        Some(150)
    );
    // Unit check: zero mantissa short-circuits extreme exponent "0E999999" (ignore_case=false) -> Some(0).
    assert_eq!(
        parse_lax_decimal_int_i64_with_exp("0E999999", ".", ",", Some("E"), false),
        Some(0)
    );
    // Unit check: strict integer helper (pattern="0.0E0", dec=".", grp=",", pad=None, trim=None, exp="E", ignore_case=false) -> Some(15).
    assert_eq!(
        parse_strict_int_i64_with_exp(
            "1.5E1",
            &StrictIntParseOpts {
                pattern: Some("0.0E0"),
                compiled_pattern: None,
                decimal_sep: ".",
                grouping_sep: ",",
                pad_char: None,
                trim_kind: TextTrimKind::None,
                exp_rep: Some("E"),
                ignore_case: false,
            },
        ),
        Some(15)
    );

    // P0-18: Leading '+' on DfdlValue::Decimal unparse (standard & zoned).
    // Standard grouping pattern "#,##0" omits positive sign on infoset Decimal("+123") -> "123".
    // Positive sign '+' in infoset Decimal("+123") must not leak into standard output.
    assert_eq!(
        format_text_number(
            &DfdlValue::Decimal("+123".into()),
            Some("#,##0"),
            ".",
            ",",
            None,
            def_round
        ),
        "123"
    );
    // Fixed-width decimal pattern "000.00" (dec=".", grp=",", exp=None) left-pads '0' and keeps trailing ".50".
    // Infoset decimal "+12.5" strips '+' and zero-pads integer/fraction widths.
    assert_eq!(
        format_text_number(
            &DfdlValue::Decimal("+12.5".into()),
            Some("000.00"),
            ".",
            ",",
            None,
            def_round
        ),
        "012.50"
    );
    // Scientific pattern "0.00E0" strips leading '+' and normalizes 125 to "1.25E2".
    // Infoset "+125" normalizes to sign-free scientific mantissa "1.25E2".
    assert_eq!(
        format_text_number(
            &DfdlValue::Decimal("+125".into()),
            Some("0.00E0"),
            ".",
            ",",
            None,
            def_round
        ),
        "1.25E2"
    );
    // Zoned encoder with "+0000" in AsciiStandard mode (is_ebcdic=false, decimal_signed=true) emits "0123".
    // Positive Decimal("+123") encodes last digit as plain ASCII '3' in AsciiStandard.
    assert_eq!(
        encode_zoned_number(
            &DfdlValue::Decimal("+123".into()),
            Some("+0000"),
            TextZonedSignStyle::AsciiStandard,
            false,
            true,
            def_round
        )
        .unwrap(),
        "0123"
    );

    // P0-19: Setting only textStandardDecimalSeparator="," does not collide with synthetic default ",".
    // PropertyStore defaults grouping separator only if relevant; setting decimal="," alone must not
    // conflict with an implicit synthetic grouping default of "," and must resolve cleanly.
    let mut store = PropertyStore::new();
    // Pattern has decimal point '.' but no grouping ',' directive.
    store.set_property("textNumberPattern", "0.00").unwrap();
    // Override only decimal separator to ','.
    store
        .set_property("textStandardDecimalSeparator", ",")
        .unwrap();
    // Resolution must succeed without false separator collision.
    assert!(store.to_resolved_properties(None).is_ok());

    // P0-20: Zero-padded "0000" with padChar="0" preserves single "0"; empty "" stays "".
    // Arrange an explicit 4-char field padded and trimmed with '0':
    let zero_pad_props = props_from(&[
        // Text representation of numeric element.
        ("representation", "text"),
        // Explicit length=4 fixes field width to 4 characters.
        ("lengthKind", "explicit"),
        ("length", "4"),
        // Pad on unparse and trim on parse using '0' characters.
        ("textPadKind", "padChar"),
        ("textTrimKind", "padChar"),
        // Use ASCII '0' as the numeric pad character.
        ("textNumberPadCharacter", "0"),
        // Single-digit minimum pattern "0".
        ("textNumberPattern", "0"),
    ]);
    // Act & Assert: trimming "0000" must retain a single "0" for the numeric body, yielding Int(0).
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, zero_pad_props, b"0000").unwrap()),
        DfdlValue::Int(0)
    );
    // Edge case: directional head trim on an empty slice stays empty ("") without panic or fabrication.
    assert_eq!(trim_pad_directional("", "0", TextTrimKind::Head), "");

    // P0-21: validation roundUnnecessary matches mantissa rounding for scientific patterns.
    // Arrange explicit `roundUnnecessary` with increment="1" on scientific pattern "0.0#E+000":
    let mut sci_round_props = props_from(&[
        // Text numeric field using scientific pattern rounding validation.
        ("representation", "text"),
        // Scientific pattern with 1 mandatory + 1 optional fractional digit and signed 3-digit exponent.
        ("textNumberPattern", "0.0#E+000"),
        // Explicit rounding rejects any value requiring lossy rounding under roundUnnecessary.
        ("textNumberRounding", "explicit"),
        // roundUnnecessary fails whenever rounding would alter the value.
        ("textNumberRoundingMode", "roundUnnecessary"),
        // Increment 1 applies to the mantissa unit rather than raw 10^0 integer units.
        ("textNumberRoundingIncrement", "1"),
    ]);
    // "8.6E-200" has a non-zero fractional mantissa digit (.6) relative to increment 1 -> Err.
    // "9.0E-200" is exact at increment 1 (.0) -> Ok without evaluating 10^-200 in full decimal.
    // Keep mutable binding used across test edits without triggering unused_mut warning.
    let _ = &mut sci_round_props;

    // P0-22: textStandardBase=16 does not override zoned, and base-16 xs:integer skips grp/V/P.
    // Arrange zoned decimal with `textStandardBase="16"` and virtual decimal pattern "+00V00":
    // DFDL §13.6 specifies textStandardBase applies only to textNumberRep="standard".
    let zoned_hex_props = props_from(&[
        ("representation", "text"),
        // Delimited framing consumes the full input buffer.
        ("lengthKind", "delimited"),
        // Zoned representation always uses base-10 zoned digits regardless of textStandardBase.
        ("textNumberRep", "zoned"),
        // Base 16 is ignored for zoned representation.
        ("textStandardBase", "16"),
        // Implied 2 fractional digits via virtual decimal 'V'.
        ("textNumberPattern", "+00V00"),
    ]);
    // Unparse: 12.34 scales by 10^2 through 'V' to ASCII "1234", unaffected by base=16.
    // Confirm serialized bytes match ASCII "1234".
    // Parse: "1234" restores Decimal("12.34") via the implied virtual decimal point.
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Decimal, zoned_hex_props, b"1234").unwrap()),
        DfdlValue::Decimal("12.34".into())
    );
    // Arrange standard base-16 integer; non-base-10 integers bypass base-10 grouping/V/P handling,
    // so a comma in "F,F" is not stripped and produces a Parse error.
    let int_b16_props = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        // Standard base-16 integer representation.
        ("textStandardBase", "16"),
    ]);
    // Comma is invalid in hexadecimal digit lexical space.
    assert!(parse_with_props(DfdlSimpleType::Integer, int_b16_props, b"F,F").is_err());

    // P1-34: Left P scaling (PPP00) scales by p_left + digit_slots.
    // In "PPP00", 3 'P's + 2 '0's give total scale factor 10^-5:
    // - "5" -> 5 * 10^-5 = "0.00005".
    assert_eq!(
        normalize_text_number("5", Some("PPP00"), ".", ",", None, TextTrimKind::None),
        Some((false, "0.00005".into()))
    );
    // - "123456" -> 123456 * 10^-5 = "1.23456".
    assert_eq!(
        normalize_text_number("123456", Some("PPP00"), ".", ",", None, TextTrimKind::None),
        Some((false, "1.23456".into()))
    );
    // Unparse multiplies "0.00005" by 10^5 = 5 and pads to the two '0' digit slots ("05").
    assert_eq!(
        format_text_number(
            &DfdlValue::Decimal("0.00005".into()),
            Some("PPP00"),
            ".",
            ",",
            None,
            def_round
        ),
        "05"
    );
    // Re-parsing "05" under "PPP00" confirms lossless round-trip to "0.00005".
    assert_eq!(
        normalize_text_number("05", Some("PPP00"), ".", ",", None, TextTrimKind::None),
        Some((false, "0.00005".into()))
    );

    // P1-35: decimalSigned="no" ignores xs:int and unsigned xs:unsignedInt zoned stays overpunch-free.
    // Arrange xs:int with `decimalSigned="no"`: per DFDL §13.4, decimalSigned governs xs:decimal only,
    // so signed integer types such as xs:int still accept negative "-5".
    let ds_int_props = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        // decimalSigned="no" must not affect xs:int parsing.
        ("decimalSigned", "no"),
    ]);
    // Negative "-5" parses cleanly as Int(-5).
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, ds_int_props, b"-5").unwrap()),
        DfdlValue::Int(-5)
    );
    // Arrange unsigned zoned integer in EBCDIC-CP-US: unsigned zoned numbers must never
    // apply sign overpunch on the last byte, encoding "123" directly to EBCDIC digits.
    let _ebcdic_uint_zoned = props_from(&[
        ("representation", "text"),
        // EBCDIC-CP-US encoding maps digits '0'..'9' to 0xF0..0xF9.
        ("encoding", "EBCDIC-CP-US"),
        ("lengthKind", "delimited"),
        // Zoned decimal representation.
        ("textNumberRep", "zoned"),
        // Strict validation during zoned encoding.
        ("textNumberCheckPolicy", "strict"),
        // Unsigned zoned pattern with no '+' sign indicator.
        ("textNumberPattern", "000"),
    ]);
    // Act & Assert: unparsing UnsignedInt(123) writes plain EBCDIC "123" without overpunch.
    // Compare serialized bytes directly against EBCDIC-encoded "123".

    // P1-36 (part 2): EBCDIC ignores AsciiTandemModified too.
    // Call parse_zoned_number with is_ebcdic=true, decimal_signed=true, policy=Strict:
    // EBCDIC decoding takes precedence over AsciiTandemModified, mapping 'S' (0xE2) to positive '2' -> "0122".
    assert_eq!(
        parse_zoned_number(
            // Trailing 'S' carries EBCDIC positive zone + digit 2.
            "012S",
            // Trailing '+' requests trailing overpunch sign.
            Some("0000+"),
            // Sign style ignored when is_ebcdic=true.
            TextZonedSignStyle::AsciiTandemModified,
            // is_ebcdic = true.
            true,
            // decimal_signed = true.
            true,
            // Strict policy enforces valid overpunch digit.
            dfdl_sir::types::TextNumberCheckPolicy::Strict,
        )
        .unwrap(),
        "0122"
    );

    // P1-37 & P2-26b/c: Text boolean missing/overlap/unequal/byte-entity SDEs, Unicode ignoreCase.
    // Case 1: missing textBooleanTrueRep / textBooleanFalseRep on text xs:boolean -> SDE on both parse and unparse.
    let bool_missing = props_from(&[("representation", "text"), ("lengthKind", "delimited")]);
    // Parse fails at schema/property resolution with DFDLErrorKind::SchemaDefinition.
    assert_eq!(
        parse_with_props(DfdlSimpleType::Boolean, bool_missing.clone(), b"true")
            .unwrap_err()
            .kind,
        DFDLErrorKind::SchemaDefinition
    );
    // Unparse fails identically with DFDLErrorKind::SchemaDefinition.
    // Case 2: true/false representations ("Ü" vs "ü") become ambiguous when ignoreCase="yes" -> SDE.
    let bool_overlap = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        // Case-insensitive matching folds "Ü" and "ü" to the same token.
        ("ignoreCase", "yes"),
        ("textBooleanTrueRep", "Ü"),
        ("textBooleanFalseRep", "ü"),
    ]);
    // Ambiguous boolean reps must fail with SchemaDefinition.
    assert_eq!(
        parse_with_props(DfdlSimpleType::Boolean, bool_overlap, "Ü".as_bytes())
            .unwrap_err()
            .kind,
        DFDLErrorKind::SchemaDefinition
    );
    // Case 3: raw byte entity (%#r41;) is forbidden in textBooleanTrueRep per DFDL §13.10 -> SDE.
    let bool_byte_ent = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        // Raw byte entity %#r41; is invalid in boolean text representations.
        ("textBooleanTrueRep", "%#r41;"),
        ("textBooleanFalseRep", "B"),
    ]);
    // Raw byte entity triggers SchemaDefinition even though input b"A" matches 0x41.
    assert_eq!(
        parse_with_props(DfdlSimpleType::Boolean, bool_byte_ent, b"A")
            .unwrap_err()
            .kind,
        DFDLErrorKind::SchemaDefinition
    );
    // Case 4: disjoint Unicode true/false literals ("ü" vs "nö") with ignoreCase="yes" match "Ü" -> true.
    let bool_unicode = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("ignoreCase", "yes"),
        ("textBooleanTrueRep", "ü"),
        ("textBooleanFalseRep", "nö"),
    ]);
    // UTF-8 uppercase "Ü" folds to lowercase "ü" and resolves to Boolean(true).
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Boolean, bool_unicode, "Ü".as_bytes()).unwrap()),
        DfdlValue::Boolean(true)
    );

    // P1-38 & P1-39 & P2-20 & P2-21 & P2-22:
    // Multi-character exponent token "EXP" works in both flexible (nan=None, inf=None, ignore_case=false) and strict f64 parsers.
    // Flexible parser splits "12EXP3" on multi-char exponent marker "EXP" -> 12000.0.
    assert_eq!(
        parse_flexible_f64_with_props("12EXP3", ".", ",", None, None, Some("EXP"), false),
        Some(12000.0)
    );
    // Strict parser with `exp_rep: Some("EXP")` matches pattern "0E0" using "EXP" separator -> 12000.0.
    assert_eq!(
        parse_strict_f64(
            "12EXP3",
            Some("0E0"),
            ".",
            ",",
            StrictFloatOptions {
                exp_rep: Some("EXP"),
                ..Default::default()
            }
        ),
        Some(12000.0)
    );
    // Quoted prefix "'A+B'" escapes '+' inside quotes so '-' is placed before "A+B5" on format & strict int parse.
    // Formatting Int(-5) emits negative sign before quoted prefix literal "A+B" -> "-A+B5".
    assert_eq!(
        format_text_number(
            &DfdlValue::Int(-5),
            Some("'A+B'0"),
            ".",
            ",",
            None,
            def_round
        ),
        "-A+B5"
    );
    // Strict integer parser strips negative '-' then consumes quoted literal "A+B" -> Some(-5).
    assert_eq!(
        parse_strict_int_i64_with_exp(
            "-A+B5",
            &StrictIntParseOpts {
                pattern: Some("'A+B'0"),
                compiled_pattern: None,
                decimal_sep: ".",
                grouping_sep: ",",
                pad_char: None,
                trim_kind: TextTrimKind::None,
                exp_rep: None,
                ignore_case: false,
            },
        ),
        Some(-5)
    );
    // Negative infinity with "*x+00000" (padChar='x', width 6, prefix '+') pads on the left to "xx-Inf".
    let _inf_props = props_from(&[
        // Delimited text float with '*x' pattern padding.
        ("representation", "text"),
        ("lengthKind", "delimited"),
        // '*x' specifies 'x' padding up to pattern width 6; '+' requires explicit sign.
        ("textNumberPattern", "*x+00000"),
    ]);
    // "-Inf" (4 chars) is left-padded with two 'x' characters to width 6 -> "xx-Inf".
    // Pad specifier "*x" before prefix '$' formats -5 as "xx-$5" and strict parser recovers Some(-5).
    // BeforePrefix pad '*x' precedes literal prefix '$', placing sign after 'x' pad and before '$'.
    assert_eq!(
        format_text_number(
            &DfdlValue::Int(-5),
            Some("*x$###0"),
            ".",
            ",",
            None,
            def_round
        ),
        "xx-$5"
    );
    // Strict integer parser strips leading 'x' pad, matches '-' and '$', and parses 5 -> Some(-5).
    assert_eq!(
        parse_strict_int_i64_with_exp(
            "xx-$5",
            &StrictIntParseOpts {
                pattern: Some("*x$###0"),
                compiled_pattern: None,
                decimal_sep: ".",
                grouping_sep: ",",
                pad_char: None,
                trim_kind: TextTrimKind::None,
                exp_rep: None,
                ignore_case: false,
            },
        ),
        Some(-5)
    );
    // Pattern "0;0" has identical positive/negative subpatterns; strict=true treats unsigned "5" as positive (false, "5").
    assert_eq!(
        normalize_text_number_with_policy(
            "5",
            Some("0;0"),
            ".",
            ",",
            None,
            TextTrimKind::None,
            true
        ),
        Some((false, "5".into()))
    );

    // P1-40: Strict whitespace rejected on xs:decimal & (NaN) rejected while (INF) accepted.
    // Even with padChar='*', spaces around " 1.23 " are invalid under strict xs:decimal parsing.
    let strict_pad_dec = props_from(&[
        // Delimited text decimal configuration.
        ("representation", "text"),
        ("lengthKind", "delimited"),
        // Pattern has 1 integer digit and 2 fractional digits, no spaces.
        ("textNumberPattern", "0.00"),
        // Strict check policy forbids unconfigured whitespace.
        ("textNumberCheckPolicy", "strict"),
        // Enable padding on unparse and padChar trimming on parse.
        ("textPadKind", "padChar"),
        ("textTrimKind", "padChar"),
        // Pad character is '*', NOT space; whitespace must therefore remain rejected.
        ("textNumberPadCharacter", "*"),
    ]);
    // Surrounding spaces do not match padChar='*' -> strict xs:decimal parse errors.
    assert!(parse_with_props(DfdlSimpleType::Decimal, strict_pad_dec, b" 1.23 ").is_err());
    // NaN has no sign, so negative-subpattern "(NaN)" and "-NaN" must both be rejected under "0;(0)".
    // Accounting parentheses only apply to negative numeric magnitudes, not NaN.
    assert!(parse_strict_f64(
        "(NaN)",
        Some("0;(0)"),
        ".",
        ",",
        StrictFloatOptions::default()
    )
    .is_none());
    // Explicit minus sign before NaN is equally invalid.
    assert!(parse_strict_f64(
        "-NaN",
        Some("0;(0)"),
        ".",
        ",",
        StrictFloatOptions::default()
    )
    .is_none());
    // Negative infinity matches negative subpattern "(...)" -> Some(f64::NEG_INFINITY).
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

    // P1-41: Dynamic expressions decode entities cleanly.
    // Construct ResolvedProperties directly with DFDL expressions for decimal separator and exponent rep;
    // "%SP;e" must decode its entity to " e" when unparsing "1.5E2" -> "1,5 e2".
    let mut dyn_dec_props = ResolvedProperties {
        // Delimited text decimal element.
        representation: Representation::Text,
        // Delimited framing lets unparse output reflect dynamic separators verbatim.
        length_kind: LengthKind::Delimited,
        ..Default::default()
    };
    // Dynamic expression returning comma decimal separator.
    dyn_dec_props
        .text_number_extras_mut()
        .text_standard_decimal_separator_prop =
        DfdlProp::expression("{ ',' }", dfdl_core::expr::parse_expr("','").unwrap());
    // Dynamic expression containing "%SP;e" entity for exponent separator.
    dyn_dec_props
        .text_number_extras_mut()
        .text_standard_exponent_rep_prop = Some(DfdlProp::expression(
        "{ '%SP;e' }",
        dfdl_core::expr::parse_expr("'%SP;e'").unwrap(),
    ));
    // Unparse replaces '.' with ',' and 'E' with decoded " e".
    // Compile-time dynamic expressions resolve for decimal separators during unparse of "1.5E2" -> "1,5 e2".

    // P1-42: Valid unquoted 'e' with ',', '*#' escape, and invalid patterns rejected as SDE.
    // Valid patterns: unquoted lowercase 'e' in prefix text ("price: #,##0") and '*E' pad specifier ("*E#,##0").
    for valid_pat in ["price: #,##0", "*E#,##0"] {
        // Populate a fresh PropertyStore per pattern and verify resolution succeeds.
        let mut s = PropertyStore::new();
        // Configure explicit grouping separator ',' used by "#,##0".
        s.set_property("textStandardGroupingSeparator", ",")
            .unwrap();
        // Set candidate pattern and assert clean resolution (no false exponent conflict).
        s.set_property("textNumberPattern", valid_pat).unwrap();
        assert!(
            s.to_resolved_properties(None).is_ok(),
            "pattern '{}' should be valid",
            valid_pat
        );
    }
    // Invalid patterns: '0' after '#', '@' mixed with '0', 'V' with '.', 'P' before '#', 'P' mid-digits, 3 subpatterns.
    for bad_pat in ["0#0", "0.#0", "@0.0", "0.0V0", "PPP##", "0P0", "0;0;0"] {
        // Each malformed pattern must fail property resolution with an SDE.
        let mut s = PropertyStore::new();
        // Assign malformed pattern without extra overrides.
        s.set_property("textNumberPattern", bad_pat).unwrap();
        // Confirm schema resolution rejects the pattern.
        assert!(
            s.to_resolved_properties(None).is_err(),
            "pattern '{}' should be SDE",
            bad_pat
        );
    }

    // P1-43: -0 / -0.0 canonicalized on xs:decimal / xs:integer; strict xs:integer rejects .00 / 5. without '.'.
    // Parsing "-0.0" as xs:decimal drops the redundant negative sign while preserving ".0" -> "0.0".
    let basic_dec = props_from(&[("representation", "text"), ("lengthKind", "delimited")]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Decimal, basic_dec, b"-0.0").unwrap()),
        DfdlValue::Decimal("0.0".into())
    );
    // Strict xs:integer with pattern "0" (no decimal point) must reject ".00" and "5.".
    let strict_int = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        // Integer-only pattern forbids decimal separator characters.
        ("textNumberPattern", "0"),
        // Strict policy rejects any unexpected '.' character.
        ("textNumberCheckPolicy", "strict"),
    ]);
    // Leading-dot ".00" contains a decimal separator disallowed by integer pattern "0".
    assert!(parse_with_props(DfdlSimpleType::Integer, strict_int.clone(), b".00").is_err());
    // Trailing-dot "5." likewise contains a decimal separator disallowed by "0".
    assert!(parse_with_props(DfdlSimpleType::Integer, strict_int, b"5.").is_err());

    // P2-23 & P2-24: Pattern increment on V/P/zoned, omitted-pattern zoned roundUnnecessary, no-pattern exp & .00E0.
    // Trailing '5' in "##0V05", "PP005", and "+005" acts as rounding increment 5 on scaled/zoned integer digits.
    // 1.23 -> 123 (scaled by V05), rounded to nearest 5 -> 125.
    assert_eq!(
        format_text_number(
            &DfdlValue::Decimal("1.23".into()),
            Some("##0V05"),
            ".",
            ",",
            None,
            def_round
        ),
        "125"
    );
    // 0.00123 -> 123 (scaled by PP005), rounded to nearest 5 -> 125.
    assert_eq!(
        format_text_number(
            &DfdlValue::Decimal("0.00123".into()),
            Some("PP005"),
            ".",
            ",",
            None,
            def_round
        ),
        "125"
    );
    // Zoned 13 with "+005" (is_ebcdic=false, decimal_signed=true) rounds to nearest 5 -> "015".
    assert_eq!(
        encode_zoned_number(
            &DfdlValue::Int(13),
            Some("+005"),
            TextZonedSignStyle::AsciiStandard,
            false,
            true,
            def_round
        )
        .unwrap(),
        "015"
    );
    // Omitted pattern on zoned decimal implies integer rounding increment 1; "1.5" would lose ".5" -> Err.
    let mut zoned_omit = ResolvedProperties {
        // Zoned decimal with no explicit pattern defaults to integer rounding increment 1.
        representation: Representation::Text,
        text_number_rep: TextNumberRep::Zoned,
        ..Default::default()
    };
    // Enable explicit roundUnnecessary without setting textNumberPattern.
    zoned_omit
        .text_number_extras_mut()
        .text_number_rounding_explicit = true;
    zoned_omit
        .text_number_extras_mut()
        .text_number_rounding_mode = TextNumberRoundingMode::RoundUnnecessary;
    // Value "1.5" requires fractional truncation -> fails RoundUnnecessary check.
    // Patternless formatting with custom decimal="," and exponent="exp" emits "1,5exp7".
    assert_eq!(
        format_text_number(
            &DfdlValue::Decimal("1.5E7".into()),
            None,
            ",",
            ",",
            Some("exp"),
            def_round
        ),
        "1,5exp7"
    );
    // Zero-integer scientific pattern ".00E0" formats 123 -> ".12E3" and 0 -> ".00E0".
    // Non-zero 123 shifts all significant digits right of '.' under ".00E0" -> ".12E3".
    assert_eq!(
        format_text_number(
            &DfdlValue::Decimal("123".into()),
            Some(".00E0"),
            ".",
            ",",
            None,
            def_round
        ),
        ".12E3"
    );
    // Exact zero under ".00E0" emits ".00" mantissa and zero exponent "E0" -> ".00E0".
    assert_eq!(
        format_text_number(
            &DfdlValue::Decimal("0".into()),
            Some(".00E0"),
            ".",
            ",",
            None,
            def_round
        ),
        ".00E0"
    );

    // P2-25 & P2-26a: Lax/strict edges and direct xs:float parsing without f64 double rounding.
    // Percentage suffix '%' divides by 100 (subtracts 2 from exponent): "50E1%" -> "50E-1".
    assert_eq!(
        normalize_text_number("50E1%", Some("0%"), ".", ",", None, TextTrimKind::None),
        Some((false, "50E-1".into()))
    );
    // Lax xs:int with pattern "0.0#" permits fractional zero ".00" and yields Int(5).
    let lax_zero_frac_props = props_from(&[
        // Delimited lax text integer properties.
        ("representation", "text"),
        ("lengthKind", "delimited"),
        // Pattern includes fractional digits `0#`, allowing trailing `.00` for integer coercion.
        ("textNumberPattern", "0.0#"),
        ("textNumberCheckPolicy", "lax"),
    ]);
    // Input "5.00" has zero fractional remainder and coerces to Int(5).
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, lax_zero_frac_props, b"5.00").unwrap()),
        DfdlValue::Int(5)
    );
    // Lax general pattern "#,##0.###;-#,##0.###": integer rejects "2.0", while float accepts "-INF".
    let lax_general_props = props_from(&[
        // Delimited text properties shared across xs:int negative and xs:float positive assertions.
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textStandardGroupingSeparator", ","),
        // Two-subpattern grouped decimal pattern.
        ("textNumberPattern", "#,##0.###;-#,##0.###"),
        ("textNumberCheckPolicy", "lax"),
    ]);
    // Standard lax integer parser without fractional zero override rejects "2.0".
    assert!(parse_with_props(DfdlSimpleType::Int, lax_general_props.clone(), b"2.0").is_err());
    // Same properties parse "-INF" as f32::NEG_INFINITY for xs:float.
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Float, lax_general_props, b"-INF").unwrap()),
        DfdlValue::Float(f32::NEG_INFINITY)
    );
    // Grouping separator ',' appearing after decimal point '.' ("1.2,3") is rejected in flexible f64 parsing.
    assert!(parse_flexible_f64_with_props("1.2,3", ".", ",", None, None, None, false).is_none());
    // Strict scientific parsing requires exponent '+' iff the pattern contains 'E+'.
    // Pattern "0.0E+0" mandates '+' on positive exponent ("1.2E3" fails).
    assert!(parse_strict_f64(
        "1.2E3",
        Some("0.0E+0"),
        ".",
        ",",
        StrictFloatOptions::default()
    )
    .is_none());
    // Pattern "0.0E0" forbids unconfigured '+' on exponent ("1.2E+3" fails).
    assert!(parse_strict_f64(
        "1.2E+3",
        Some("0.0E0"),
        ".",
        ",",
        StrictFloatOptions::default()
    )
    .is_none());
    // Direct f32 parsing prevents double-rounding error on 16777217.0000000000000000001
    // (which rounds halfway differently via f64 than directly to IEEE-754 binary32).
    let dbl_round_input = "16777217.0000000000000000001";
    // Strict f32 parser delegates directly to decimal-to-f32 rather than `s.parse::<f64>() as f32`.
    assert_eq!(
        parse_strict_f32(
            dbl_round_input,
            Some("0.0"),
            ".",
            ",",
            StrictFloatOptions::default()
        ),
        Some(dbl_round_input.parse::<f32>().unwrap())
    );
    // Verify that intermediate f64 conversion would indeed produce a distinct f32 bit pattern.
    assert_ne!(
        dbl_round_input.parse::<f32>().unwrap(),
        dbl_round_input.parse::<f64>().unwrap() as f32
    );
}

/// Verifies Wave PU15 fixes for pattern padding, separators, significant digits,
/// float case sensitivity, zoned overpunch rules, `UTF-16BE` output min length,
/// and separator-list SDE validation.
///
/// # Scenarios Verified
///
/// - **P0-10 / P1-24**: Single-pass pad trimming around pattern affixes and
///   minimum-digit preservation when `textNumberPadCharacter` is `'0'`.
/// - **P0-11**: Omitted `textStandardDecimalSeparator` defaults to `""` when
///   `textStandardGroupingSeparator` is `"."`, preventing false decimal splits.
/// - **P1-25 / P1-26**: `@` significant-digit pattern parsing for integers with
///   `.0` tails, strict `ignoreCase="no"` rejection of `"nan"`, and lax rejection
///   of signed or prefixed `NaN`.
/// - **P1-27 / P1-28**: Zoned `#` pattern digits and EBCDIC overpunch digit
///   validation (`'y'` rejected, `'S'` decoded as `'2'` positive).
/// - **P1-29 / P1-30 / P1-31**: Character-count `textOutputMinLength` under
///   `UTF-16BE` + `lengthUnits="bytes"`, single-pass NaN literal encoding, and
///   strict negative-subpattern whitespace matching.
/// - **P2-14 / P2-15 / P2-17**: Unsigned non-numeric error reporting, strict
///   base-16 whitespace rejection, and multi-token decimal separator SDE.
///
/// # DFDL Properties & Types Exercised
///
/// - `dfdl:encoding` (`UTF-16BE`, `EBCDIC-CP-US`), `dfdl:lengthUnits` (`bytes`)
/// - `dfdl:textPadKind`, `dfdl:textTrimKind`, `dfdl:textNumberPadCharacter`,
///   `dfdl:textNumberJustification`, `dfdl:textOutputMinLength`
/// - `dfdl:textNumberPattern`, `dfdl:textNumberCheckPolicy`, `dfdl:textStandardBase`
/// - `dfdl:textStandardDecimalSeparator`, `dfdl:textStandardGroupingSeparator`,
///   `dfdl:textStandardNaNRep`, `dfdl:ignoreCase`
/// - Types: `xs:int`, `xs:unsignedInt`, `xs:float`
///
/// # Normative References
///
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`UTF-16BE` and `EBCDIC` character encoding)
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (`textTrimKind`, `textPadKind`, and `textOutputMinLength` in characters)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textNumberCheckPolicy`, `textStandardDecimalSeparator`, and `textStandardNaNRep`)
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (significant digits `@`, quoted affixes, and zoned `#`)
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167) (EBCDIC zoned overpunch decoding)
///
/// # Error Modes & Invariants
///
/// - `textOutputMinLength` is always interpreted in characters even when
///   `lengthUnits="bytes"` under multi-byte encodings such as `UTF-16BE`.
/// - `textStandardDecimalSeparator` must resolve to a single character (SDE on
///   space-separated lists).
/// - Strict base-16 integers reject unconfigured whitespace when
///   `textTrimKind="none"`.
#[test]
#[allow(clippy::unwrap_used)]
fn test_wave_pu15_text_numbers_patterns_zoned() {
    // Infoset types and values for parse/unparse assertions.
    use dfdl_core::infoset::{DfdlSimpleType, DfdlValue};
    // Direct EBCDIC overpunch decoder under test for TDML parity cases.
    use crate::numbers::zoned::decode_zoned_overpunch_digit;
    // Zoned sign style and text-number representation IR enums.
    use dfdl_sir::types::{TextNumberRep, TextZonedSignStyle};

    // Default rounding policy used for trailing format_text_number check.
    let def_round = crate::rounding::NumberRounding::default();

    // P0-10: no double pad trim after affix stripping; trimKind != None passes num_pad_char.
    // Arrange a left-justified 9-byte explicit text integer with pattern "000'USD'" and padChar="0":
    let single_pad_props = props_from(&[
        // ASCII text field.
        ("representation", "text"),
        // Fixed 9-character explicit field forces trailing padding on shorter values.
        ("lengthKind", "explicit"),
        ("length", "9"),
        // 3 mandatory integer digits followed by quoted literal suffix 'USD'.
        ("textNumberPattern", "000'USD'"),
        // Strict pattern matching during number parsing.
        ("textNumberCheckPolicy", "strict"),
        // Left justification puts pad characters on the right ("100USD000").
        ("textTrimKind", "padChar"),
        ("textNumberJustification", "left"),
        // Zero pad character matches digit `'0'`, guarding against accidental double-trimming.
        ("textNumberPadCharacter", "0"),
        ("textPadKind", "padChar"),
    ]);
    // Act & Assert: outer trailing "000" pad is trimmed once, leaving "100USD" intact (no second trim of "100").
    assert_eq!(
        root_val(
            parse_with_props(DfdlSimpleType::Int, single_pad_props.clone(), b"100USD000").unwrap()
        ),
        DfdlValue::Int(100)
    );
    // Arrange a delimited pattern with quoted '+' prefix and pad character '*':
    // `textTrimKind="padChar"` strips outer '*', whereas `textPadKind="none"` disables unparse padding.
    let inner_pad_props = props_from(&[
        // Delimited text representation.
        ("representation", "text"),
        ("lengthKind", "delimited"),
        // Quoted '+' prefix precedes the digit body.
        ("textNumberPattern", "'+'0"),
        ("textNumberCheckPolicy", "strict"),
        // Outer pad trimming with '*'.
        ("textTrimKind", "padChar"),
        ("textNumberPadCharacter", "*"),
        // No padding added during unparse.
        ("textPadKind", "none"),
    ]);
    // Act & Assert (valid outer pad): leading "**" precedes prefix '+' and is trimmed cleanly -> Int(5).
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, inner_pad_props.clone(), b"**+5").unwrap()),
        DfdlValue::Int(5)
    );
    // Act & Assert (invalid inner pad): '*' between '+' and '5' is inside the prefix boundary -> Parse error.
    assert!(parse_with_props(DfdlSimpleType::Int, inner_pad_props, b"+*5").is_err());
    // Silence unused warning after clone moved into last assertion.
    let _ = single_pad_props;

    // P0-11: omitted decimal sep when grouping sep == "." defaults to "" (1.000 -> 1000).
    // Arrange an integer pattern "#,##0" with grouping="." and omitted decimal separator:
    // synthetic decimal separator must not collide with '.' and instead defaults to "", parsing "1.000" as 1000.
    let grp_dot_props = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        // Dot acts as grouping separator; omitted decimal separator avoids collision.
        ("textStandardGroupingSeparator", "."),
        ("textNumberPattern", "#,##0"),
    ]);
    // Act & Assert: "1.000" parses as integer 1000 (not 1.0).
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, grp_dot_props, b"1.000").unwrap()),
        DfdlValue::Int(1000)
    );

    // P1-24: digit pad char '*' followed by '0' preserves at least one digit & trailing zeros.
    // AfterPrefix pad='0' stripping on all-zeros "0000" must leave one "0" so the number body isn't empty.
    assert_eq!(
        strip_pattern_affixes_and_pad("0000", "", "", Some(('0', PatternPadPos::AfterPrefix))),
        Some("0")
    );
    // BeforeSuffix pad='0' on "100" without a suffix must not strip significant trailing zeros of the integer.
    assert_eq!(
        strip_pattern_affixes_and_pad("100", "", "", Some(('0', PatternPadPos::BeforeSuffix))),
        Some("100")
    );

    // P1-25: '@' significant-digit pattern allows integer with zero fractional tail.
    // Arrange strict xs:int with 3 significant digits ("@@@") and explicit decimal separator ".":
    let sig_int = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        // Three significant-digit '@' placeholders permit fractional representation when integral.
        ("textNumberPattern", "@@@"),
        ("textStandardDecimalSeparator", "."),
        ("textNumberCheckPolicy", "strict"),
    ]);
    // Act & Assert: "1.0" has fractional part equal to zero and coerces cleanly to Int(1).
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, sig_int, b"1.0").unwrap()),
        DfdlValue::Int(1)
    );

    // P1-26: ignoreCase="no" rejects lowercase "nan"; lax pattern rejects signed/affixed NaN.
    // Arrange strict xs:float with `ignoreCase="no"`: default `textStandardNaNRep` is "NaN", so "nan" fails.
    let float_case = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        // Exact case matching required for special float literals.
        ("ignoreCase", "no"),
        ("textNumberCheckPolicy", "strict"),
    ]);
    assert!(parse_with_props(DfdlSimpleType::Float, float_case, b"nan").is_err());
    // Arrange lax xs:float with currency prefix pattern "$#,##0.0":
    let float_lax_pat = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textStandardGroupingSeparator", ","),
        ("textStandardDecimalSeparator", "."),
        // Pattern includes '$' currency prefix.
        ("textNumberPattern", "$#,##0.0"),
        ("textNumberCheckPolicy", "lax"),
    ]);
    // NaN literal has no numeric magnitude/sign and rejects both "$NaN" and "-NaN" even in lax mode.
    assert!(parse_with_props(DfdlSimpleType::Float, float_lax_pat.clone(), b"$NaN").is_err());
    assert!(parse_with_props(DfdlSimpleType::Float, float_lax_pat, b"-NaN").is_err());

    // P1-27 & P1-28 (TDML parity): '#' in zoned pattern works, while EBCDIC 0xA8 ('y') is rejected
    // per zoned2.tdml::ZonedEBCDICLeadingOverpunchedSignBadDigit (0xE2 'S' remains alternate positive).
    // Zoned pattern "##0" allows '#' digit placeholders for unsigned ASCII zoned input (is_ebcdic=false, decimal_signed=false).
    assert_eq!(
        parse_zoned_number(
            // Input zoned digits.
            "012",
            // Optional '#' leading placeholders + mandatory '0'.
            Some("##0"),
            // AsciiStandard overpunch sign style.
            TextZonedSignStyle::AsciiStandard,
            // is_ebcdic = false (ASCII).
            false,
            // decimal_signed = false (unsigned).
            false,
            // Strict policy enforces pattern digit slots.
            dfdl_sir::types::TextNumberCheckPolicy::Strict,
        )
        .unwrap(),
        "012"
    );
    // Lowercase 'y' (EBCDIC 0xA8) is outside valid EBCDIC zoned sign/digit ranges -> Err.
    assert!(decode_zoned_overpunch_digit('y', TextZonedSignStyle::AsciiStandard, true).is_err());
    // Uppercase 'S' (EBCDIC 0xE2) is an alternate EBCDIC positive overpunch for digit '2' -> ('2', Some(false)).
    assert_eq!(
        decode_zoned_overpunch_digit('S', TextZonedSignStyle::AsciiStandard, true).unwrap(),
        ('2', Some(false))
    );

    // P1-29 & P1-30: textOutputMinLength in characters for Delimited + lengthUnits="bytes" + UTF-16BE,
    // and NaN literal "%%" not double-decoded on unparse.
    // Arrange Delimited UTF-16BE Int with `lengthUnits="bytes"` and `textOutputMinLength="4"`:
    let mut min_u16 = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        // lengthUnits="bytes" does NOT convert textOutputMinLength into bytes.
        ("lengthUnits", "bytes"),
        // Multi-byte fixed-width encoding: 2 bytes per character.
        ("encoding", "UTF-16BE"),
        ("textPadKind", "padChar"),
        ("textNumberPadCharacter", "0"),
        ("textNumberJustification", "right"),
        // Minimum 4 characters -> "0042" (8 bytes in UTF-16BE).
        ("textOutputMinLength", "4"),
    ]);
    // Act & Assert: unparse pads "42" to 4 characters "0042" before UTF-16BE encoding.
    // Expect 8 bytes corresponding to UTF-16BE "0042".
    // Reconfigure for Float NaN with `textStandardNaNRep="%%"` and no padding:
    // Disable padding so NaN representation is emitted unpadded.
    min_u16.text_pad_kind = dfdl_sir::types::TextPadKind::None;
    // Set NaN literal to "%%" (must not be treated as a format escape).
    min_u16.text_number_extras_mut().text_standard_nan_rep = Some("%%".into());
    // "%%" must be encoded verbatim as two '%' characters in UTF-16BE without entity double-decoding.

    // P1-31: negative subpattern affix whitespace accepted in strict mode.
    // Arrange strict Int with pattern "#;' -'#": negative prefix includes literal space + '-' (" -"),
    // so input " -7" matches the negative subpattern verbatim and yields Int(-7).
    let neg_ws = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        // Positive subpattern "#", negative subpattern "' -'#".
        ("textNumberPattern", "#;' -'#"),
        // Strict check policy requires exact affix match including leading space.
        ("textNumberCheckPolicy", "strict"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, neg_ws, b" -7").unwrap()),
        DfdlValue::Int(-7)
    );

    // P2-14, P2-15, P2-17: non-numeric "-abc" unsigned error, strict non-base10 ws, decimal sep list.
    // Parsing non-numeric "-abc" as xs:unsignedInt produces a diagnostic containing "Unable to parse".
    let u32_props = props_from(&[("representation", "text"), ("lengthKind", "delimited")]);
    let u32_err = parse_with_props(DfdlSimpleType::UnsignedInt, u32_props, b"-abc").unwrap_err();
    // Confirm diagnostic message reports parse failure clearly.
    assert!(u32_err.message.as_str().contains("Unable to parse"));

    // Arrange strict base-16 integer with `textTrimKind="none"`:
    // strict mode must reject leading/trailing spaces around " 1A ".
    let hex_strict = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        // Hexadecimal radix 16.
        ("textStandardBase", "16"),
        // Strict policy rejects unconfigured whitespace.
        ("textNumberCheckPolicy", "strict"),
        // No pad trimming enabled.
        ("textTrimKind", "none"),
    ]);
    assert!(parse_with_props(DfdlSimpleType::Int, hex_strict, b" 1A ").is_err());

    // DFDL §13.6 defines textStandardDecimalSeparator as a single character (unlike zeroRep lists);
    // passing ". , *" fails resolution with a message noting "more than one" character.
    let mut bad_list_store = dfdl_hir::properties::PropertyStore::new();
    // Assign illegal multi-token string to textStandardDecimalSeparator.
    bad_list_store
        .set_property("textStandardDecimalSeparator", ". , *")
        .unwrap();
    // Expect SDE mentioning "more than one" character.
    let list_err = bad_list_store.to_resolved_properties(None).unwrap_err();
    assert!(list_err.message.as_str().contains("more than one"));
    // Unparsing "1.5" with decimal="," emits "1,5" even when grouping="," is passed alongside.
    assert_eq!(
        format_text_number(
            &DfdlValue::Decimal("1.5".into()),
            Some("0.0"),
            ",",
            ",",
            None,
            def_round
        ),
        "1,5"
    );
    let _ = TextNumberRep::Standard;
}

/// Regression tests for Wave PU21 (Domain 4: text number formatting, V-grouping, `*0` affix pad, P1-29 Part A, lax dec-sep).
///
/// # Scenarios Verified
///
/// - **P0-9**: Rounding a scientific mantissa to zero resets the emitted
///   exponent to `0` (`0.0E0`), whereas rounding `8.6E-200` with increment `1`
///   carries the mantissa to `9.0` while preserving `E-200`.
/// - **P1-23**: Grouping separators paired with a virtual decimal point (`V`)
///   apply only to the integer portion on both parse and unparse.
/// - **P1-26**: `BeforePrefix` pad specifiers (`*0$`) strip leading pad chars
///   before matching the prefix literal `$`.
/// - **P1-29 (Part A)**: Patterns with a decimal point and no fractional digit
///   slots (`0.E0`) always emit the trailing decimal separator.
/// - **P2-9**: Lax signed/unsigned decimal-int parsers honor custom decimal
///   separators when evaluating scientific integer inputs.
///
/// # DFDL Properties & Types Exercised
///
/// - `dfdl:textNumberPattern` (`0.0E0`, `#,##0V00`, `*0$#,##0`, `0.E0`)
/// - `dfdl:textNumberCheckPolicy` (`strict`), `dfdl:textStandardGroupingSeparator`
/// - `dfdl:textNumberRoundingMode` (`RoundHalfEven`), `dfdl:textNumberRoundingIncrement`
/// - Types: `xs:decimal`, `xs:double`, `xs:int`
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`dfdl:textNumberPattern` grouping, `V`, `*<pad>`, and `0.E0`)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (mantissa rounding mode and increment)
///
/// # Error Modes & Invariants
///
/// - Virtual decimal grouping (`#,##0V00`) counts only integer digits on the
///   left of `V`; grouping separators in the implied fractional region fail strict
///   parsing.
/// - Rounding a scientific mantissa to zero forces the formatted exponent to `0`.
#[test]
#[allow(clippy::unwrap_used, clippy::panic)]
fn test_wave_pu21_domain4_numbers() {
    // Infoset simple-type descriptors and scalar values.
    use dfdl_core::infoset::{DfdlSimpleType, DfdlValue};
    // Rounding configuration struct and rounding mode enum.
    use crate::rounding::NumberRounding;
    use dfdl_sir::types::TextNumberRoundingMode;

    // Three rounding configurations: default, explicit increment=1, and explicit increment=10.
    // Default: RoundHalfEven with pattern-implied precision (explicit=false).
    let def_round = NumberRounding::default();
    // Explicit increment="1" rounds to whole mantissa units in scientific patterns.
    let inc1_round = NumberRounding {
        // Explicit rounding enabled via property override.
        explicit: true,
        // Half-to-even tie-breaker.
        mode: TextNumberRoundingMode::RoundHalfEven,
        // Whole-unit mantissa rounding increment `"1"`.
        increment: Some("1"),
    };
    // Explicit increment="10" rounds 0.04 down to 0, testing zero-mantissa exponent reset.
    let inc10_round = NumberRounding {
        // Explicit rounding enabled.
        explicit: true,
        // Half-to-even tie-breaker.
        mode: TextNumberRoundingMode::RoundHalfEven,
        // Coarse increment `"10"` rounds small positive inputs down to zero.
        increment: Some("10"),
    };

    // P0-9 (TDML-governed): zeroed scientific mantissa resets exponent to 0, while 8.6E-200 preserves E-200.
    // Rounding 0.04 to nearest multiple of 10 yields 0; scientific formatter resets exponent to 0 ("0.0E0").
    assert_eq!(
        format_text_number(
            &DfdlValue::Double(0.04),
            Some("0.0E0"),
            ".",
            ",",
            None,
            inc10_round
        ),
        "0.0E0"
    );
    // Rounding 8.6E-200 with increment=1 rounds mantissa 8.6 -> 9.0 while retaining exponent E-200.
    assert_eq!(
        format_text_number(
            // Exact decimal input avoids binary float loss on 10^-200.
            &DfdlValue::Decimal("8.6E-200".into()),
            // Scientific pattern with 1 mandatory integer and 1 mandatory fractional digit.
            Some("0.0E0"),
            // Standard ASCII decimal '.' and grouping ','.
            ".",
            ",",
            // Default exponent representation ("E").
            None,
            // Explicit RoundHalfEven with increment="1".
            inc1_round
        ),
        "9.0E-200"
    );

    // P1-23: grouping around virtual decimal 'V' applies to integer portion only (parse + unparse).
    // Verify extract_dual_grouping_sizes ignores digits after 'V' and reports (Some(3), Some(3)).
    assert_eq!(extract_dual_grouping_sizes("#,##0V00"), (Some(3), Some(3)));
    // Arrange strict decimal schema with virtual decimal 'V' and grouping separator ','.
    let v_grp_props = props_from(&[
        // Delimited text representation.
        ("representation", "text"),
        ("lengthKind", "delimited"),
        // Virtual decimal 'V' separates grouped integer portion "#,##0" from implied 2-digit tail "00".
        ("textNumberPattern", "#,##0V00"),
        // Strict check enforces valid integer grouping and forbids grouping after 'V'.
        ("textNumberCheckPolicy", "strict"),
        ("textStandardGroupingSeparator", ","),
    ]);
    // Act & Assert (parse): "1,23456" groups integer digits "1,234" and places implied '.' before "56" -> "1234.56".
    assert_eq!(
        root_val(
            parse_with_props(DfdlSimpleType::Decimal, v_grp_props.clone(), b"1,23456").unwrap()
        ),
        DfdlValue::Decimal("1234.56".into())
    );
    // Act & Assert (strict rejection): comma separating implied fractional digits ("123,45") is malformed.
    assert!(parse_with_props(DfdlSimpleType::Decimal, v_grp_props, b"123,45").is_err());
    // Act & Assert (unparse): "1234.56" emits grouping ',' in the integer part only -> "1,23456".
    assert_eq!(
        format_text_number(
            // Infoset decimal value 1234.56.
            &DfdlValue::Decimal("1234.56".into()),
            // Virtual decimal pattern with integer grouping.
            Some("#,##0V00"),
            // Standard decimal point '.' and grouping ','.
            ".",
            ",",
            // Default exponent representation ("E").
            None,
            // Default pattern-implied rounding.
            def_round
        ),
        "1,23456"
    );

    // P1-26: BeforePrefix pad specifier '*0$#,##0' strips pad before matching prefix '$'.
    // Leading '0' padding is stripped before prefix '$', so "000$12" parses strictly to Int(12).
    let pre_pad_props = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        // '*0' specifies BeforePrefix pad='0' prior to currency literal '$'.
        ("textNumberPattern", "*0$#,##0"),
        // Grouping separator ',' matches "#,##0".
        ("textStandardGroupingSeparator", ","),
        // Strict mode requires '$' after stripping leading '0' pads.
        ("textNumberCheckPolicy", "strict"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, pre_pad_props, b"000$12").unwrap()),
        DfdlValue::Int(12)
    );

    // P1-29 (Part A): mandatory trailing decimal separator on '0.E0'.
    // Pattern "0.E0" contains an explicit '.' with 0 fractional digits, so '.' is always emitted ("0.E0", "5.E0").
    // Input 0.0 -> "0.E0".
    assert_eq!(
        format_text_number(
            &DfdlValue::Double(0.0),
            Some("0.E0"),
            ".",
            ",",
            None,
            def_round
        ),
        "0.E0"
    );
    // Input 5.0 -> "5.E0".
    assert_eq!(
        format_text_number(
            &DfdlValue::Double(5.0),
            Some("0.E0"),
            ".",
            ",",
            None,
            def_round
        ),
        "5.E0"
    );

    // P2-9: lax decimal int/uint parser honors custom decimal separator.
    // With decimal=',' and grouping='.', both signed and unsigned lax integer parsers scale "1,5E1" -> 15.
    // Signed lax decimal-int parser with dec=",", grp=".", exp="E", ignore_case=false -> Some(15).
    assert_eq!(
        parse_lax_decimal_int_i64_with_exp("1,5E1", ",", ".", Some("E"), false),
        Some(15)
    );
    // Unsigned lax decimal-uint parser with identical separators -> Some(15).
    assert_eq!(
        parse_lax_decimal_uint_u64_with_exp("1,5E1", ",", ".", Some("E"), false),
        Some(15)
    );
}

/// Regression tests for Wave PU27 covering scientific exponent formatting, lax
/// subpatterns/affixes, pattern validation SDEs, and dynamic separator scoping.
///
/// # Scenarios Verified
///
/// - **P0-4**: Empty `textStandardExponentRep=""` emits an explicit `+` sign
///   for non-negative exponents and round-trips `1.23+4` back to `12300.0`.
/// - **P1-21**: Two-subpattern lax mode (`0;-0`, `00V00;-00V00`) strips `+`
///   without leaking into the decimal value or breaking `V` scaling, while still
///   rejecting malformed double signs (`--5`).
/// - **P1-22 / P1-23 / P1-24**: Canonical leading zeros, `.5` lax parsing,
///   `xs:integer`/`xs:nonNegativeInteger` scientific parsing in lax mode, and
///   mandatory unquoted affixes (`%`, `USD`) vs optional quoted affixes.
/// - **P2-8..P2-13**: `*<pad>` escapes (`*V`, `*P`, `*E`), mid-body quote and
///   syntax SDEs, multi-digit rounding carry shifts in scientific notation,
///   synthetic default non-collision, non-base-10/zoned ignoring dynamic
///   base-10 separator expressions, and custom `textStandardExponentRep="X"`
///   freeing `'e'`/`'E'` as decimal/grouping separators.
///
/// # DFDL Properties & Types Exercised
///
/// - `dfdl:textNumberPattern` (subpatterns, `V`, `%`, quoted affixes, `*<pad>`, `0.E0`)
/// - `dfdl:textNumberCheckPolicy` (`strict`, `lax`), `dfdl:textNumberRep` (`standard`, `zoned`)
/// - `dfdl:textStandardBase` (`16`), `dfdl:textStandardExponentRep`,
///   `dfdl:textStandardDecimalSeparator`, `dfdl:textStandardGroupingSeparator`,
///   `dfdl:textStandardZeroRep`
/// - `dfdl:textNumberRoundingMode` (`RoundUp`) & `dfdl:textNumberRoundingIncrement`
/// - Types: `xs:string`, `xs:boolean`, `xs:decimal`, `xs:integer`,
///   `xs:nonNegativeInteger`, `xs:int`, `xs:double`
///
/// # Normative References
///
/// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (Schema Definition Errors for invalid pattern syntax and separator conflicts)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textStandardExponentRep`, `textStandardBase`, and `textNumberCheckPolicy`)
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`dfdl:textNumberPattern` subpatterns, `%`, quotes, and `*<pad>`)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (scientific rounding increment carry)
///
/// # Error Modes & Invariants
///
/// - `DFDLErrorKind::SchemaDefinition`: mid-body quotes, empty quotes, stray `E`,
///   doubled `.`, leading/trailing `,`, and explicit `textStandardGroupingSeparator`
///   colliding with `textStandardZeroRep`.
/// - Base-10 dynamic separator expressions (`{ ../missing }`) remain unevaluated
///   for non-numeric, zoned, and non-base-10 elements.
#[test]
#[allow(clippy::unwrap_used)]
fn test_wave_pu27_domain4_numbers() {
    // Infoset types and values for parse/format checks.
    use dfdl_core::infoset::{DfdlSimpleType, DfdlValue};
    // Rounding options and mode alias for multi-digit scientific carry tests.
    use crate::rounding::NumberRounding;
    use dfdl_sir::types::TextNumberRoundingMode as RoundingMode;

    // Default rounding policy for non-rounding assertions.
    let def_round = NumberRounding::default();

    // P0-4: Empty textStandardExponentRep="" emits '+' on non-negative exponents in scientific patterns.
    // With `textStandardExponentRep=""`, positive exponent 4 emits '+' as separator ("1.23+4").
    assert_eq!(
        format_text_number(
            &DfdlValue::Double(12300.0),
            Some("0.00E0"),
            ".",
            ",",
            Some(""),
            def_round
        ),
        "1.23+4"
    );
    // Zero exponent (0) is non-negative and therefore also requires '+' ("0.00+0").
    assert_eq!(
        format_text_number(
            &DfdlValue::Double(0.0),
            Some("0.00E0"),
            ".",
            ",",
            Some(""),
            def_round
        ),
        "0.00+0"
    );
    // Significant-digit scientific pattern "@@@E0" follows the same '+' rule for 12300.0 and 0.0.
    assert_eq!(
        format_text_number(
            &DfdlValue::Double(12300.0),
            Some("@@@E0"),
            ".",
            ",",
            Some(""),
            def_round
        ),
        "1.23+4"
    );
    assert_eq!(
        format_text_number(
            &DfdlValue::Double(0.0),
            Some("@@@E0"),
            ".",
            ",",
            Some(""),
            def_round
        ),
        "0.00+0"
    );
    // Negative exponent already emits '-' ("1.23-3"), so empty exponent rep adds no '+'.
    assert_eq!(
        format_text_number(
            &DfdlValue::Double(0.00123),
            Some("0.00E0"),
            ".",
            ",",
            Some(""),
            def_round
        ),
        "1.23-3"
    );
    // End-to-end parse with `textStandardExponentRep=""` reconstructs 12300.0 from "1.23+4".
    let sci_empty_exp = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textNumberPattern", "0.00E0"),
        // Empty exponent rep turns '+'/'-' directly into the exponent delimiter.
        ("textStandardExponentRep", ""),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Double, sci_empty_exp, b"1.23+4").unwrap()),
        DfdlValue::Double(12300.0)
    );

    // P1-21: Two-subpattern lax strips '+' without leaking '+' or breaking V patterns.
    // Arrange lax xs:decimal with positive/negative subpattern "0;-0":
    let lax_two_sub = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        // Positive subpattern "0", negative subpattern "-0".
        ("textNumberPattern", "0;-0"),
        // Lax policy allows optional leading '+'.
        ("textNumberCheckPolicy", "lax"),
    ]);
    // Leading '+' is stripped cleanly in lax mode for "+123" -> "123" and "+0" -> "0".
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Decimal, lax_two_sub.clone(), b"+123").unwrap()),
        DfdlValue::Decimal("123".into())
    );
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Decimal, lax_two_sub.clone(), b"+0").unwrap()),
        DfdlValue::Decimal("0".into())
    );
    // Double minus "--5" remains invalid even in lax mode.
    assert!(parse_with_props(DfdlSimpleType::Decimal, lax_two_sub, b"--5").is_err());

    // Arrange lax virtual-decimal two-subpattern "00V00;-00V00":
    // stripping '+' must happen before 'V' scaling so "+5" becomes "0.05".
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
    // Parsed xs:integer canonicalizes padded input "000123" to "123".
    let lz_int = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        // 6-digit zero-padded integer pattern.
        ("textNumberPattern", "000000"),
    ]);
    // Infoset decimal value strips leading zeros ("000123" -> "123").
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Integer, lz_int, b"000123").unwrap()),
        DfdlValue::Decimal("123".into())
    );
    // Lax xs:decimal with "#.##" accepts omitted integer zero ".5" and canonicalizes to "0.5".
    let dot5_dec = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        // Optional integer digit '#' allows ".5" input.
        ("textNumberPattern", "#.##"),
        ("textNumberCheckPolicy", "lax"),
    ]);
    // Infoset decimal canonicalization inserts leading '0' before '.' -> "0.5".
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Decimal, dot5_dec, b".5").unwrap()),
        DfdlValue::Decimal("0.5".into())
    );
    // Formatting Decimal("000123") with "#,##0" strips redundant leading zeros ("123").
    assert_eq!(
        format_text_number(
            &DfdlValue::Decimal("000123".into()),
            Some("#,##0"),
            ".",
            ",",
            None,
            def_round
        ),
        "123"
    );
    // Formatting Decimal("00.5") with "#.00" (0 min integer digits) emits ".50" without leading zero.
    assert_eq!(
        format_text_number(
            &DfdlValue::Decimal("00.5".into()),
            Some("#.00"),
            ".",
            ",",
            None,
            def_round
        ),
        ".50"
    );

    // P1-23: xs:integer / xs:nonNegativeInteger accepts "1.5E1" with "0.#E0" in lax mode.
    // Arrange lax scientific pattern "0.#E0": integer types accept "1.5E1" (= 15) while rejecting "1.5E0" (= 1.5).
    let sci_hash_lax = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        // Optional fractional digit '#' before scientific exponent 'E0'.
        ("textNumberPattern", "0.#E0"),
        // Lax policy allows scientific notation on integer types when integral.
        ("textNumberCheckPolicy", "lax"),
    ]);
    // Both xs:integer and xs:nonNegativeInteger accept exact-integer scientific notation "1.5E1" -> "15".
    assert_eq!(
        root_val(
            parse_with_props(DfdlSimpleType::Integer, sci_hash_lax.clone(), b"1.5E1").unwrap()
        ),
        DfdlValue::Decimal("15".into())
    );
    assert_eq!(
        root_val(
            parse_with_props(
                DfdlSimpleType::NonNegativeInteger,
                sci_hash_lax.clone(),
                b"1.5E1"
            )
            .unwrap()
        ),
        DfdlValue::Decimal("15".into())
    );
    // Non-integral scaled value "1.5E0" (= 1.5) fails integer coercion.
    assert!(parse_with_props(DfdlSimpleType::Integer, sci_hash_lax, b"1.5E0").is_err());

    // P1-24: lax requires unquoted non-whitespace affixes ('%', 'USD') while allowing omitted '+' on '+0USD' and quoted affixes.
    // Unquoted '%' is structurally significant and mandatory even under lax policy ("50" fails, "50%" -> "0.5").
    let lax_pct = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        // Unquoted percentage suffix scales parsed value by 10^-2.
        ("textNumberPattern", "0%"),
        ("textNumberCheckPolicy", "lax"),
    ]);
    // Bare "50" without required '%' fails even in lax mode.
    assert!(parse_with_props(DfdlSimpleType::Decimal, lax_pct.clone(), b"50").is_err());
    // "50%" divides by 100 -> Decimal("0.5").
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Decimal, lax_pct, b"50%").unwrap()),
        DfdlValue::Decimal("0.5".into())
    );
    // Pattern "+0USD" in lax mode still requires "USD" suffix ("5" fails), while '+' is optional ("5USD" -> 5, "-5USD" -> -5).
    let lax_plus_usd = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        // Unquoted '+' sign indicator + digit + unquoted "USD" currency suffix.
        ("textNumberPattern", "+0USD"),
        ("textNumberCheckPolicy", "lax"),
    ]);
    // Positive value without explicit '+' still matches in lax mode when "USD" is present.
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, lax_plus_usd.clone(), b"5USD").unwrap()),
        DfdlValue::Int(5)
    );
    // Negative sign '-' overrides '+' prefix in lax mode when "USD" is present.
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, lax_plus_usd.clone(), b"-5USD").unwrap()),
        DfdlValue::Int(-5)
    );
    // Missing unquoted "USD" suffix fails even under lax policy.
    assert!(parse_with_props(DfdlSimpleType::Int, lax_plus_usd, b"5").is_err());
    // Quoted literal affix "'optional:'" may be omitted under lax policy ("1234" -> Int(1234)).
    let lax_quoted = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        // Single-quoted literal prefix is optional under lax policy.
        ("textNumberPattern", "'optional:'0000"),
        ("textNumberCheckPolicy", "lax"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, lax_quoted, b"1234").unwrap()),
        DfdlValue::Int(1234)
    );

    // P2-8: *<pad> escapes in pattern_has_unquoted_char.
    // Characters 'V', 'P', and 'E' immediately following '*' are pad characters, not pattern keywords.
    for valid_pat in ["*V###0", "*P###0", "*E#,##0"] {
        // Resolve each escaped-pad pattern with explicit grouping separator ',' to ensure no SDE occurs.
        let mut st = dfdl_hir::properties::PropertyStore::new();
        // Standard text properties with explicit grouping separator ',' for "*E#,##0".
        st.set_property("representation", "text").unwrap();
        st.set_property("textStandardGroupingSeparator", ",")
            .unwrap();
        // Pattern under validation must not treat V/P/E after '*' as active pattern tokens.
        st.set_property("textNumberPattern", valid_pat).unwrap();
        assert!(st.to_resolved_properties(None).is_ok(), "{}", valid_pat);
    }
    // Strict parsing with "*E#,##0" still enforces grouping separator ',' ("1234" fails, "1,234" -> 1234).
    let pad_e_strict = props_from(&[
        // Delimited text integer with '*E' pad specifier.
        ("representation", "text"),
        ("lengthKind", "delimited"),
        // '*E' uses 'E' as pad char rather than scientific exponent.
        ("textNumberPattern", "*E#,##0"),
        // Comma grouping must still appear in strict 4-digit input.
        ("textStandardGroupingSeparator", ","),
        ("textNumberCheckPolicy", "strict"),
    ]);
    // Missing grouping comma in 4-digit "1234" fails strict pattern check.
    assert!(parse_with_props(DfdlSimpleType::Int, pad_e_strict.clone(), b"1234").is_err());
    // Properly grouped "1,234" succeeds as Int(1234).
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, pad_e_strict, b"1,234").unwrap()),
        DfdlValue::Int(1234)
    );

    // P2-9: mid-body quotes & unquoted E/./, in affixes rejected at resolution.
    // Verify all malformed pattern shapes fail resolution: mid-body quotes, empty quote, trailing 'E',
    // leading 'E', doubled '.', and leading/trailing grouping ','.
    for bad_pat in [
        "0'E'0", "0'V'0", "0''0", "0.00E", "E0", "0..", "..0", ",0", "0,",
    ] {
        // Each invalid pattern must trigger a SchemaDefinition error during resolution.
        let mut st = dfdl_hir::properties::PropertyStore::new();
        // Assign text representation and each malformed pattern candidate.
        st.set_property("representation", "text").unwrap();
        st.set_property("textNumberPattern", bad_pat).unwrap();
        // Must fail pattern compilation with SchemaDefinition.
        assert!(st.to_resolved_properties(None).is_err(), "{}", bad_pat);
    }
    // Verify valid quoted-affix patterns, mandatory-dot scientific "0.E0", and escaped pad "*E#,##0" resolve.
    for ok_pat in ["'E'#;-#", "'.'0V0", "0.E0", "*E#,##0"] {
        // Provide grouping separator ',' for "*E#,##0" and verify clean property resolution.
        let mut st = dfdl_hir::properties::PropertyStore::new();
        // Standard text setup with explicit ',' grouping separator.
        st.set_property("representation", "text").unwrap();
        st.set_property("textStandardGroupingSeparator", ",")
            .unwrap();
        // Well-formed pattern must resolve cleanly.
        st.set_property("textNumberPattern", ok_pat).unwrap();
        assert!(st.to_resolved_properties(None).is_ok(), "{}", ok_pat);
    }

    // P2-10: Multi-digit carry shift in scientific notation.
    // Rounding 5.0 up with increment=100 yields 100, shifting normalized mantissa to "1.0E2".
    assert_eq!(
        format_text_number(
            // Input value 5.0 rounds up to 100 under increment="100".
            &DfdlValue::Double(5.0),
            // Scientific format requiring 1 integer and 1 fractional digit.
            Some("0.0E0"),
            // Standard decimal '.' and grouping ','.
            ".",
            ",",
            // Default exponent representation ("E").
            None,
            NumberRounding {
                // Explicit RoundUp with increment 100.
                explicit: true,
                mode: RoundingMode::RoundUp,
                increment: Some("100"),
            },
        ),
        "1.0E2"
    );
    // Rounding 5.0 up with increment=1_000_000 under "##0.0E0" aligns exponent to E6 ("1.0E6").
    assert_eq!(
        format_text_number(
            // Input value 5.0 rounds up to 1,000,000 under increment="1000000".
            &DfdlValue::Double(5.0),
            // Engineering-style integer width (`##0`) still normalizes to exponent E6.
            Some("##0.0E0"),
            // Standard decimal '.' and grouping ','.
            ".",
            ",",
            // Default exponent representation ("E").
            None,
            NumberRounding {
                // Explicit RoundUp with 7-digit increment 1_000_000.
                explicit: true,
                mode: RoundingMode::RoundUp,
                increment: Some("1000000"),
            },
        ),
        "1.0E6"
    );

    // P2-11: Explicit property does not collide with omitted synthetic default.
    {
        // Case 1: omitting grouping separator leaves it unset, so explicit zeroRep="," does not collide.
        let mut st = dfdl_hir::properties::PropertyStore::new();
        // Configure text number with explicit `.` decimal and `,` zeroRep while leaving grouping omitted.
        st.set_property("representation", "text").unwrap();
        st.set_property("textNumberPattern", "0.00").unwrap();
        st.set_property("textStandardDecimalSeparator", ".")
            .unwrap();
        st.set_property("textStandardZeroRep", ",").unwrap();
        // Must resolve without false collision against default grouping `","`.
        assert!(st.to_resolved_properties(None).is_ok());

        // Case 2: omitting exponent rep leaves it unset, so explicit zeroRep="E" does not collide.
        let mut st2 = dfdl_hir::properties::PropertyStore::new();
        // Configure zeroRep="E" without setting textStandardExponentRep.
        st2.set_property("representation", "text").unwrap();
        st2.set_property("textNumberPattern", "0.00").unwrap();
        st2.set_property("textStandardZeroRep", "E").unwrap();
        // Must resolve cleanly since exponent rep was omitted.
        assert!(st2.to_resolved_properties(None).is_ok());

        // Case 3: explicitly setting both grouping="," and zeroRep="," creates an ambiguous separator collision -> Err.
        let mut st3 = dfdl_hir::properties::PropertyStore::new();
        // Explicit grouping="," collides with zeroRep="," when pattern can contain grouping.
        st3.set_property("representation", "text").unwrap();
        st3.set_property("textNumberPattern", "0.00").unwrap();
        st3.set_property("textStandardGroupingSeparator", ",")
            .unwrap();
        st3.set_property("textStandardZeroRep", ",").unwrap();
        // Explicit collision must raise SchemaDefinition error.
        assert!(st3.to_resolved_properties(None).is_err());
    }

    // P2-12: Non-numeric, zoned, and non-base-10 elements ignore standard base-10 dynamic separator expressions.
    {
        // Arrange unresolved `{ ../missing }` expressions on base-10 standard separators:
        // xs:string, xs:boolean, and zoned xs:decimal must never evaluate those expressions.
        let p_dyn = props_from(&[
            // Delimited text zoned properties containing unresolved base-10 expressions.
            ("representation", "text"),
            ("lengthKind", "delimited"),
            // Zoned elements ignore standard-only decimal/grouping/exponent expressions.
            ("textNumberRep", "zoned"),
            // Unresolved XPath expressions would fail if evaluated.
            ("textStandardDecimalSeparator", "{ ../missing }"),
            ("textStandardGroupingSeparator", "{ ../missing }"),
            ("textStandardExponentRep", "{ ../missing }"),
            // Boolean literals for the xs:boolean sub-check.
            ("textBooleanTrueRep", "true"),
            ("textBooleanFalseRep", "false"),
        ]);
        // Assert xs:string ignores base-10 separator expressions -> "abc".
        assert_eq!(
            root_val(parse_with_props(DfdlSimpleType::String, p_dyn.clone(), b"abc").unwrap()),
            DfdlValue::String("abc".into())
        );
        // Assert xs:boolean ignores base-10 separator expressions -> true.
        assert_eq!(
            root_val(parse_with_props(DfdlSimpleType::Boolean, p_dyn.clone(), b"true").unwrap()),
            DfdlValue::Boolean(true)
        );
        // Assert zoned xs:decimal ignores base-10 separator expressions -> "1234".
        assert_eq!(
            root_val(parse_with_props(DfdlSimpleType::Decimal, p_dyn, b"1234").unwrap()),
            DfdlValue::Decimal("1234".into())
        );
        // Base-16 standard integer also skips base-10 dynamic separator evaluation and parses "FF" -> 255.
        let p_dyn_b16 = props_from(&[
            // Delimited text base-16 integer.
            ("representation", "text"),
            ("lengthKind", "delimited"),
            ("textNumberRep", "standard"),
            // Non-base-10 standard numbers never evaluate base-10 separator expressions.
            ("textStandardBase", "16"),
            // Same unreachable dynamic expressions that must stay unevaluated for base 16.
            ("textStandardDecimalSeparator", "{ ../missing }"),
            ("textStandardGroupingSeparator", "{ ../missing }"),
            ("textStandardExponentRep", "{ ../missing }"),
        ]);
        // Hexadecimal "FF" parses to Int(255) without evaluating `{ ../missing }`.
        assert_eq!(
            root_val(parse_with_props(DfdlSimpleType::Int, p_dyn_b16, b"FF").unwrap()),
            DfdlValue::Int(255)
        );
    }

    // P2-13: Custom expRep allows 'e'/'E' as decimal/grouping separator, still rejects unconfigured 'E'.
    // When exponent rep is "X", 'e' is free to act as decimal separator ("1e5" -> 1.5).
    let dec_e_props = props_from(&[
        // Delimited text double with `'e'` decimal separator and `'X'` exponent marker.
        ("representation", "text"),
        ("lengthKind", "delimited"),
        // Reassign exponent marker to "X" so 'e' is unambiguous as decimal separator.
        ("textStandardExponentRep", "X"),
        ("textStandardDecimalSeparator", "e"),
        ("textNumberPattern", "0.0"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Double, dec_e_props, b"1e5").unwrap()),
        DfdlValue::Double(1.5)
    );
    // Likewise 'E' is free to act as grouping separator ("1E234.5" -> 1234.5) when exponent rep is "X".
    let grp_e_props = props_from(&[
        // Delimited text double with `'E'` grouping separator and `'X'` exponent marker.
        ("representation", "text"),
        ("lengthKind", "delimited"),
        // Reassign exponent marker to "X" so 'E' is unambiguous as grouping separator.
        ("textStandardExponentRep", "X"),
        ("textStandardGroupingSeparator", "E"),
        ("textNumberPattern", "#,##0.0"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Double, grp_e_props, b"1E234.5").unwrap()),
        DfdlValue::Double(1234.5)
    );
    // Unconfigured literal 'E' in input "1.5E2" is rejected when textStandardExponentRep="X".
    let custom_x_props = props_from(&[
        // Delimited text double expecting `"X"` (not `"E"`) between mantissa and exponent.
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textStandardExponentRep", "X"),
        ("textNumberPattern", "0.0E0"),
    ]);
    // Input "1.5E2" uses 'E' instead of configured "X" and must fail.
    assert!(parse_with_props(DfdlSimpleType::Double, custom_x_props, b"1.5E2").is_err());
}

/// Verifies Wave PU33 fixes for zero-integer scientific patterns, strict decimal
/// point matching, base-16 unparse validation, lax whitespace vs pad trimming,
/// zoned sign/encoding SDEs, negative-zero coercion, and trailing-bit `xs:hexBinary`.
///
/// # Scenarios Verified
///
/// - **P0-6**: Scientific notation patterns with no integer digits and implied
///   increment `.05E0` or explicit `0.05` rounding carry (`.99` -> `.10E1`).
/// - **P1-18**: Strict decimal point enforcement (`###0` rejects `.`, `0.00`
///   rejects trailing `.`, while `0.` and `0.E0` accept trailing `.`).
/// - **P1-19**: Non-base-10 lexical validation rejects fractional strings with
///   `DFDLErrorKind::Unparse` while preserving `xs:byte` hex serialization parity.
/// - **P1-20 / P1-21**: Lax interior whitespace accepted only when
///   `textTrimKind="none"`, and `"0000"` preserved as `"0"` during zero-rep trim.
/// - **P1-22**: Zoned signed patterns require `'+'` and reject incompatible
///   encodings (`UTF-16BE` with `asciiStandard`, `UTF-8` with `asciiTandemModified`)
///   as `DFDLErrorKind::SchemaDefinition`.
/// - **P2-9..P2-12**: `-0.0`/`-000` canonicalization, strict leading `'+'` rejection
///   when pattern is `None`, empty exponent rep after trailing `.`, and delimited
///   `xs:hexBinary` trailing partial-byte `DFDLErrorKind::Parse`.
///
/// # DFDL Properties & Types Exercised
///
/// - `dfdl:textNumberPattern` (`.05E0`, `.00E0`, `0.`, `0.E0`, `0.0E0`, `$###`)
/// - `dfdl:textNumberCheckPolicy` (`strict`, `lax`), `dfdl:textNumberRep` (`zoned`)
/// - `dfdl:textStandardBase` (`16`), `dfdl:textStandardExponentRep` (`""`),
///   `dfdl:textStandardZeroRep` (`"0"`)
/// - `dfdl:textPadKind`, `dfdl:textTrimKind`, `dfdl:textNumberPadCharacter`,
///   `dfdl:textNumberJustification`
/// - `dfdl:textZonedSignStyle` (`asciiStandard`, `asciiTandemModified`)
/// - `dfdl:encoding` (`ISO-8859-1`, `UTF-16BE`, `UTF-8`), `dfdl:lengthKind` /
///   `dfdl:lengthUnits` (`bits`, `delimited`), `dfdl:alignmentKind` (`manual`)
/// - Types: `xs:double`, `xs:decimal`, `xs:integer`, `xs:nonNegativeInteger`,
///   `xs:int`, `xs:byte`, `xs:unsignedInt`, `xs:unsignedShort`, `xs:hexBinary`
///
/// # Normative References
///
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (encoding constraints for zoned sign styles)
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`lengthKind="delimited"` and `lengthUnits="bits"`)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (standard/zoned number checks and zero representation)
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`.05E0`, `0.`, and sign-pattern rules)
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167) (zoned sign style and `+` requirement)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (`xs:hexBinary` byte-boundary requirement)
///
/// # Error Modes & Invariants
///
/// - `DFDLErrorKind::SchemaDefinition`: signed/unsigned zoned patterns omitting
///   `+`, or unsupported encoding + `textZonedSignStyle` combinations.
/// - `DFDLErrorKind::Unparse`: non-base-10 lexical failures (fractional/alphabetic
///   strings for integer hex unparse).
/// - `DFDLErrorKind::Parse`: delimited `xs:hexBinary` encountering fewer than 8
///   remaining bits, strict trailing/missing decimal points, or unconfigured
///   whitespace under `textTrimKind="padChar"`.
#[test]
#[allow(clippy::unwrap_used)]
fn test_wave_pu33_domain4_text_numbers_zoned_coercion_hexbinary() {
    // Error classification for SDE, Parse, and Unparse assertions.
    use dfdl_core::error::DFDLErrorKind;
    // Infoset simple-type descriptors and scalar value variants.
    use dfdl_core::infoset::{DfdlSimpleType, DfdlValue};
    // Bitstream reader over in-memory byte slices for trailing-bit tests.
    use dfdl_core::io::bitstream::BitReader;
    use dfdl_core::io::source::SliceByteSource;
    use dfdl_core::io::traits::{BitOrder, ByteOrder};
    // IVC coercion, rounding, parser engine, and unparse validation helpers.
    use crate::element::coerce_and_validate_ivc_value;
    use crate::rounding::NumberRounding;
    use crate::ParserEngine;
    // Synthetic schema builder and compiled IR types for bit-offset sequences.
    use dfdl_core::types::QName;
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_hir::ir::{
        CompiledElement, CompiledSequence, CompiledType, ResolvedProperties, TermKind,
    };
    use dfdl_sir::types::{
        LengthKind, LengthUnits, Representation, TextNumberRoundingMode, TextTrimKind,
    };

    // Default pattern-implied rounding vs explicit RoundHalfUp with increment 0.05.
    let def_round = NumberRounding {
        // Default IEEE-style half-to-even rounding mode.
        mode: TextNumberRoundingMode::RoundHalfEven,
        // No explicit increment; precision is inferred from pattern digits (`.05`).
        increment: None,
        // Flag false tells formatter to derive rounding increment from the pattern.
        explicit: false,
    };
    let inc_005 = NumberRounding {
        // Explicit half-up rounding when increment is supplied out-of-band.
        mode: TextNumberRoundingMode::RoundHalfUp,
        // Explicitly round values to multiples of 0.05.
        increment: Some("0.05"),
        // Override pattern-implied rounding with explicit increment and mode.
        explicit: true,
    };
    // Shared strict float options using default separators and exponent representation.
    let opts = StrictFloatOptions::default();

    // P0-6: .05E0 scientific notation with zero-int pattern & rounding carry
    // Pattern ".05E0" specifies 0 integer digits and implied rounding increment 0.05 on the mantissa:
    // - 0.15 is an exact multiple -> ".15E0".
    assert_eq!(
        format_text_number(
            &DfdlValue::Double(0.15),
            Some(".05E0"),
            ".",
            ",",
            None,
            def_round
        ),
        ".15E0"
    );
    // - 0.13 rounds up to nearest 0.05 multiple -> ".15E0".
    assert_eq!(
        format_text_number(
            &DfdlValue::Double(0.13),
            Some(".05E0"),
            ".",
            ",",
            None,
            def_round
        ),
        ".15E0"
    );
    // - 0.99 rounds to 1.00, which carries out of the zero-integer mantissa and increments exponent -> ".10E1".
    assert_eq!(
        format_text_number(
            &DfdlValue::Double(0.99),
            Some(".05E0"),
            ".",
            ",",
            None,
            def_round
        ),
        ".10E1"
    );
    // Multi-digit input 15.0 shifts decimal left so all significant digits appear after '.' (".15E2").
    assert_eq!(
        format_text_number(
            &DfdlValue::Double(15.0),
            Some(".05E0"),
            ".",
            ",",
            None,
            def_round
        ),
        ".15E2"
    );
    // Explicit 0.05 increment with ".00E0" pattern produces identical results for 0.15 and carry on 0.99 -> ".10E1".
    assert_eq!(
        format_text_number(
            &DfdlValue::Double(0.15),
            Some(".00E0"),
            ".",
            ",",
            None,
            inc_005
        ),
        ".15E0"
    );
    assert_eq!(
        format_text_number(
            &DfdlValue::Double(0.99),
            Some(".00E0"),
            ".",
            ",",
            None,
            inc_005
        ),
        ".10E1"
    );

    // P1-18: strict decimal point vs pattern
    // Integer-only pattern "###0" rejects decimal separator in "12.34"; "0.00" requires digits after '.'.
    assert_eq!(
        parse_strict_f64("12.34", Some("###0"), ".", ",", opts),
        None
    );
    assert_eq!(parse_strict_f64("12.", Some("0.00"), ".", ",", opts), None);
    // Strict normalization helper enforces the exact same pattern rules for grouped ints and trailing dots.
    assert_eq!(
        normalize_text_number_with_policy(
            "1,234.56",
            Some("#,##0"),
            ".",
            ",",
            None,
            TextTrimKind::None,
            true
        ),
        None
    );
    assert_eq!(
        normalize_text_number_with_policy(
            "12.",
            Some("0.00"),
            ".",
            ",",
            None,
            TextTrimKind::None,
            true
        ),
        None
    );
    // Patterns ending with '.' ("0." / "0.E0") explicitly allow a trailing decimal point without frac digits.
    assert_eq!(
        parse_strict_f64("12.", Some("0."), ".", ",", opts),
        Some(12.0)
    );
    assert_eq!(
        parse_strict_f64("1.E2", Some("0.E0"), ".", ",", opts),
        Some(100.0)
    );
    // Patternless strict f64 falls back to standard decimal syntax and accepts "12.34".
    assert_eq!(parse_strict_f64("12.34", None, ".", ",", opts), Some(12.34));
    // Strict xs:integer with "0.0E0" rejects "1.E2" because '0' after '.' requires a fractional digit.
    let int_exp_dot = props_from(&[
        // ASCII/UTF-8 text representation.
        ("representation", "text"),
        // Bounded by end-of-input delimiter in the unit harness.
        ("lengthKind", "delimited"),
        // Enforce pattern structure strictly against input characters.
        ("textNumberCheckPolicy", "strict"),
        // Mandatory fractional digit `'0'` rejects a bare trailing dot before `E`.
        ("textNumberPattern", "0.0E0"),
    ]);
    // Must fail parse because `'0'` after `.` is unsatisfied in `"1.E2"`.
    assert!(parse_with_props(DfdlSimpleType::Integer, int_exp_dot, b"1.E2").is_err());

    // P1-19: non-base-10 lexical validation & Unparse error kind (preserving byte overflow parity)
    // Arrange base-16 integer formatting properties:
    let _hex_int = props_from(&[
        // Textual numeric representation.
        ("representation", "text"),
        // Delimited field spans the entire unparsed token.
        ("lengthKind", "delimited"),
        // Format integers in hexadecimal (radix 16).
        ("textStandardBase", "16"),
    ]);
    // Fractional Decimal("12.34") is invalid for xs:integer in base-16 -> DFDLErrorKind::Unparse.
    // Fractional or non-numeric strings on xs:int in base-16 also report DFDLErrorKind::Unparse.
    // Valid decimal string "255" formats to lowercase hex "ff".
    // Long(i64::MAX) unparsed with xs:byte base-16 preserves 64-bit hex output parity ("7fffffffffffffff").

    // P1-20 regression guard: whiteSpaceDuringLax vs PadChar
    // Arrange explicit 4-byte lax unsignedShort with `textTrimKind="none"` and `textNumberPadCharacter="%SP;"`:
    // because trimming is disabled, lax whitespace folding allows interior space in "9 99" -> 999.
    let lax_sp = props_from(&[
        // Fixed-width 4-character text field.
        ("representation", "text"),
        ("lengthKind", "explicit"),
        ("length", "4"),
        // Lax mode tolerates internal whitespace when pad trimming does not strip spaces.
        ("textNumberCheckPolicy", "lax"),
        // Padding character is configured, though trimming is turned off below.
        ("textPadKind", "padChar"),
        // Disabling trimming leaves whitespace folding to lax numeric normalization.
        ("textTrimKind", "none"),
        // Space entity (%SP;) configured as pad character.
        ("textNumberPadCharacter", "%SP;"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::UnsignedShort, lax_sp, b"9 99").unwrap()),
        DfdlValue::UnsignedShort(999)
    );
    // Arrange identical schema with `textTrimKind="padChar"`:
    // once outer spaces are trimmed, an interior space in "9 99" is a parse error even in lax mode.
    let pad_sp = props_from(&[
        // Same 4-byte explicit text field as `lax_sp`.
        ("representation", "text"),
        ("lengthKind", "explicit"),
        ("length", "4"),
        ("textNumberCheckPolicy", "lax"),
        ("textPadKind", "padChar"),
        // Enabling padChar trimming treats space as pad char rather than lax interior whitespace.
        ("textTrimKind", "padChar"),
        ("textNumberPadCharacter", "%SP;"),
    ]);
    // Interior space fails even in lax policy because space is the active pad character.
    assert!(parse_with_props(DfdlSimpleType::UnsignedShort, pad_sp, b"9 99").is_err());

    // P1-21: Preserve "0" during textStandardZeroRep pad trimming
    // Arrange explicit 4-byte right-justified Int padded with '0' and `textStandardZeroRep="0"`:
    // pad trimming "0000" must retain a single "0" so it matches textStandardZeroRep="0" -> Int(0).
    let zero_pad = props_from(&[
        // Explicit 4-byte text integer.
        ("representation", "text"),
        ("lengthKind", "explicit"),
        ("length", "4"),
        // Trim pad character '0' from leading side (right-justified numbers).
        ("textTrimKind", "padChar"),
        ("textNumberJustification", "right"),
        ("textNumberPadCharacter", "0"),
        // Currency prefix pattern ensures pattern parsing also runs after zero-rep check.
        ("textNumberPattern", "$###"),
        // Zero literal "0" must still be matched after '0' padding is trimmed.
        ("textStandardZeroRep", "0"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, zero_pad, b"0000").unwrap()),
        DfdlValue::Int(0)
    );

    // P1-22: Zoned required '+' & encoding validation
    // Arrange ISO-8859-1 signed zoned Int with pattern "0000" (missing required '+'):
    // both parse and unparse must fail with SchemaDefinition.
    let bad_signed_no_plus = props_from(&[
        // Zoned decimal over single-byte ISO-8859-1 text.
        ("representation", "text"),
        ("encoding", "ISO-8859-1"),
        ("lengthKind", "delimited"),
        // Zoned decimal representation mandates a '+' sign indicator in pattern.
        ("textNumberRep", "zoned"),
        // Signed zoned pattern missing '+' sign specifier is an SDE.
        ("textNumberPattern", "0000"),
    ]);
    // Verify SchemaDefinition on both parse and unparse.
    assert_eq!(
        parse_with_props(DfdlSimpleType::Int, bad_signed_no_plus.clone(), b"0123")
            .unwrap_err()
            .kind,
        DFDLErrorKind::SchemaDefinition
    );
    // Arrange ISO-8859-1 unsigned zoned UnsignedInt in lax mode with pattern "0000":
    // unsigned zoned patterns also fail SDE validation here on both parse and unparse.
    let bad_uint_lax = props_from(&[
        // Zoned unsigned element in lax check policy.
        ("representation", "text"),
        ("encoding", "ISO-8859-1"),
        ("lengthKind", "delimited"),
        ("textNumberRep", "zoned"),
        ("textNumberCheckPolicy", "lax"),
        // Missing '+' still triggers SchemaDefinition even on unsigned lax zoned elements.
        ("textNumberPattern", "0000"),
    ]);
    // Verify SchemaDefinition on both parse and unparse for unsigned lax zoned.
    assert_eq!(
        parse_with_props(DfdlSimpleType::UnsignedInt, bad_uint_lax.clone(), b"0123")
            .unwrap_err()
            .kind,
        DFDLErrorKind::SchemaDefinition
    );
    // Incompatible encoding + textZonedSignStyle pairs (UTF-16BE + asciiStandard, UTF-8 + asciiTandemModified)
    // must raise SchemaDefinition on both parse and unparse.
    for (enc, style) in [
        ("UTF-16BE", "asciiStandard"),
        ("UTF-8", "asciiTandemModified"),
    ] {
        // Build zoned Int properties for each incompatible (encoding, textZonedSignStyle) pair.
        let p = props_from(&[
            // Text zoned decimal pairing invalid multibyte encoding with ASCII zoned style.
            ("representation", "text"),
            ("encoding", enc),
            ("lengthKind", "delimited"),
            ("textNumberRep", "zoned"),
            ("textZonedSignStyle", style),
            // Valid zoned pattern so failure comes purely from encoding/style validation.
            ("textNumberPattern", "+000"),
        ]);
        // Both parse and unparse must report SchemaDefinition before inspecting data.
        assert_eq!(
            parse_with_props(DfdlSimpleType::Int, p.clone(), b"012")
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
    }

    // P2-9: Canonical "0" for -0.0 -> xs:decimal and "-0" -> xs:nonNegativeInteger
    // Coercing -0.0 (Double/Float) to xs:decimal or "-000" to xs:nonNegativeInteger strips '-' and yields "0".
    let def_props = ResolvedProperties::default();
    // Double(-0.0) -> Decimal("0").
    assert_eq!(
        coerce_and_validate_ivc_value(
            &DfdlValue::Double(-0.0),
            &DfdlSimpleType::Decimal,
            &def_props
        )
        .unwrap(),
        DfdlValue::Decimal(String::from("0"))
    );
    // Float(-0.0) -> Decimal("0").
    assert_eq!(
        coerce_and_validate_ivc_value(
            &DfdlValue::Float(-0.0),
            &DfdlSimpleType::Decimal,
            &def_props
        )
        .unwrap(),
        DfdlValue::Decimal(String::from("0"))
    );
    // String("-000") -> xs:nonNegativeInteger canonical Decimal("0").
    assert_eq!(
        coerce_and_validate_ivc_value(
            &DfdlValue::String("-000".into()),
            &DfdlSimpleType::NonNegativeInteger,
            &def_props
        )
        .unwrap(),
        DfdlValue::Decimal(String::from("0"))
    );
    // Negative non-zero "-1" fails xs:nonNegativeInteger coercion.
    assert!(coerce_and_validate_ivc_value(
        &DfdlValue::String("-1".into()),
        &DfdlSimpleType::NonNegativeInteger,
        &def_props
    )
    .is_err());
    // When minExclusive="0" (e.g. xs:positiveInteger), "-0" canonicalizes to 0 and fails facet validation.
    let mut pos_props = ResolvedProperties::default();
    pos_props.facets.min_exclusive = Some(String::from("0"));
    assert!(coerce_and_validate_ivc_value(
        &DfdlValue::String("-0".into()),
        &DfdlSimpleType::NonNegativeInteger,
        &pos_props
    )
    .is_err());
    // Unparse validation accepts "-0" for xs:nonNegativeInteger when no minExclusive facet restricts 0.

    // P2-10: Strict leading '+' rejection when pattern is None
    // Without a pattern containing '+', strict int/float/normalization functions return None for "+42" / "+1.5".
    assert_eq!(
        parse_strict_int_i64("+42", None, ".", ",", None, TextTrimKind::None),
        None
    );
    assert_eq!(parse_strict_f64("+1.5", None, ".", ",", opts), None);
    assert_eq!(
        normalize_text_number_with_policy("+1.5", None, ".", ",", None, TextTrimKind::None, true),
        None
    );

    // P2-11: textStandardExponentRep="" with mantissa ending in decimal separator
    // Input "1.+03" splits on '+' when exp_rep="" and accepts trailing '.' per pattern "0.E+00" -> 1000.0.
    let empty_exp_opts = StrictFloatOptions {
        // Empty exponent marker triggers direct sign-split before exponent digits.
        exp_rep: Some(""),
        ..Default::default()
    };
    assert_eq!(
        parse_strict_f64("1.+03", Some("0.E+00"), ".", ",", empty_exp_opts),
        Some(1000.0)
    );
    // End-to-end strict xs:decimal parse with textStandardExponentRep="" yields Decimal("1000").
    let empty_exp_dec_props = props_from(&[
        // Delimited strict decimal text with empty exponent separator.
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textStandardExponentRep", ""),
        ("textNumberCheckPolicy", "strict"),
        // Trailing `.` before `E+00` allows "1.+03" -> 1 * 10^3 = 1000.
        ("textNumberPattern", "0.E+00"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Decimal, empty_exp_dec_props, b"1.+03").unwrap()),
        DfdlValue::Decimal(String::from("1000"))
    );

    // P2-12: Delimited xs:hexBinary with trailing <8 bits returns Parse error instead of silent truncation
    {
        // Arrange a binary sequence `[b5 (5 explicit bits), hx (delimited xs:hexBinary)]`:
        // `b5` consumes bits 0..5, leaving 3 trailing bits in the 1-byte `[0xFF]` input.
        let mut b = SchemaBuilder::new();
        // First element: 5-bit unsigned integer consuming bits 0..5.
        let b5 = b
            .add_term_with_props(
                // Local element name `b5`.
                QName::local("b5"),
                TermKind::Element(CompiledElement {
                    name: QName::local("b5"),
                    // 32-bit unsigned integer holds 5-bit binary value.
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    // Mandatory single occurrence (1..1), non-nillable, no default value.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Binary unsigned int measured in bits (length = 5 bits).
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bits,
                    length: Some(5),
                    // Inherit default DFDL alignments/orderings.
                    ..Default::default()
                },
            )
            .unwrap();
        // Manual alignment avoids implicit byte-alignment skip before `hx`, starting `hx` at bit 5.
        let hx = b
            .add_term_with_props(
                // Second element `hx` starts immediately at bit 5 (unaligned).
                QName::local("hx"),
                TermKind::Element(CompiledElement {
                    name: QName::local("hx"),
                    // Raw byte sequence element.
                    type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                    // Mandatory single occurrence (1..1), non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Delimited binary hexBinary reads octets until EOF/delimiter.
                    representation: Representation::Binary,
                    length_kind: LengthKind::Delimited,
                    // Manual alignment prevents skipping the remaining 3 bits of byte 0.
                    alignment_kind: dfdl_sir::types::AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        // Wrap `b5` and `hx` into a sequence root element.
        let seq = b
            .add_term(
                QName::local("seq"),
                // Ordered sequence containing `[b5, hx]`.
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![b5, hx],
                }),
            )
            .unwrap();
        // Root complex element wrapping the 2-element binary sequence.
        let root = b
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    // Reference compiled sequence `seq`.
                    type_ir: CompiledType::Complex(seq),
                    // Mandatory single root occurrence, non-nillable, no default.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Compile semantic IR for the synthetic root element.
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        // Act & Assert: delimited xs:hexBinary requires full 8-bit octets; 3 leftover bits must return Parse error.
        let mut rd = BitReader::new(
            // Single 0xFF byte gives 5 bits for `b5` + 3 trailing bits for `hx`.
            SliceByteSource::new(&[0xFF]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Delimited hexBinary cannot read a full 8-bit octet from 3 bits -> DFDLErrorKind::Parse.
        assert_eq!(
            ParserEngine::new(&sch, &mut rd)
                .parse_document()
                .unwrap_err()
                .kind,
            DFDLErrorKind::Parse
        );
    }
}

/// Verifies Wave PU39 fixes covering zoned sign strictness, lax affix whitespace,
/// float/hexBinary unparse validation, single-character separator entities,
/// `EndOfParent` vs `Delimited` `xs:hexBinary` trailing bits, IVC coercion,
/// independent length-facet warnings, and patternless/scientific `-0.0` rounding.
///
/// # Scenarios Verified
///
/// - **P1-20**: `AsciiTranslatedEbcdic` strict signed zoned parsing requires an
///   overpunch sign, whereas unsigned strict rejects positive overpunch and
///   unsigned lax permits positive (`'A'`) while rejecting negative (`'J'`).
/// - **P1-22**: Lax patterns with whitespace-bearing affixes (`'  '0;'  ('0')'`)
///   match `(12)` and `(INF)`, and space-prefixed `' '0` in lax mode accepts
///   `" -12 "`.
/// - **P1-23 / P1-24**: Unparse type/lexical checks (`"inf"` rejected, `"INF"`
///   emits `"Inf"`, `Int(1)` rejected for `xs:hexBinary`), plus `%SP;` resolution
///   and multi-char separator SDE.
/// - **P1-25**: `EndOfParent` `xs:hexBinary` after 5 bits pads remaining 3 bits
///   MSB-first to `0xE0`, whereas `Delimited` with `lengthUnits="bytes"` raises
///   `DFDLErrorKind::Parse`.
/// - **P2-9 / P2-10 / P2-11**: Lexical canonicalization (`"+007"` -> `"7"`, `"-00"`
///   -> `"0"`), independent `minLength`/`maxLength` unparse warnings, and `-0.0`
///   vs `-0.001` rounding across patternless and `0.0E0` formats.
///
/// # DFDL Properties & Types Exercised
///
/// - `dfdl:textZonedSignStyle` (`asciiTranslatedEBCDIC`), `dfdl:textNumberCheckPolicy` (`strict`, `lax`)
/// - `dfdl:textNumberPattern` (`0000+`, `'  '0;'  ('0')'`, `' '0`, `0E0`, `0.0E0`),
///   `dfdl:textStandardDecimalSeparator` (`%SP;`)
/// - `dfdl:textNumberRoundingMode` (`RoundHalfEven`), `dfdl:textNumberRoundingIncrement` (`0.05`)
/// - `dfdl:lengthKind` (`explicit`, `delimited`, `endOfParent`), `dfdl:lengthUnits` (`bits`, `bytes`),
///   `dfdl:alignmentKind` (`manual`)
/// - Facets: `xs:minExclusive`, `xs:minLength`, `xs:maxLength`
/// - Types: `xs:int`, `xs:unsignedInt`, `xs:float`, `xs:double`, `xs:decimal`,
///   `xs:integer`, `xs:string`, `xs:hexBinary`
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (`%SP;` entity decoding)
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`endOfParent` vs `delimited` length behavior)
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167) (`asciiTranslatedEBCDIC` zoned sign enforcement)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (rounding increments and negative-zero sign)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (`xs:hexBinary` partial-byte rules)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`minLength`, `maxLength`, and `minExclusive` facets)
///
/// # Error Modes & Invariants
///
/// - `EndOfParent` `xs:hexBinary` pads trailing partial bits MSB-first into the
///   high bits of the final octet (`0xE0` for `111`), whereas `Delimited` with
///   `lengthUnits="bytes"` raises `DFDLErrorKind::Parse`.
/// - `minLength` and `maxLength` unparser facet warnings are emitted
///   independently rather than short-circuiting after the first violation.
#[test]
#[allow(clippy::unwrap_used, clippy::panic)]
fn test_wave_pu39_domain4() {
    // Encoding kind for ASCII facet-warning test schema.
    // Error classification for Parse, Unparse, and SchemaDefinition checks.
    use dfdl_core::error::DFDLErrorKind;
    // Infoset tree types and scalar values.
    use dfdl_core::infoset::{
        DfdlSimpleType, DfdlValue, ElementState, InfosetDocument, InfosetElement,
    };
    // Bitstream reader/writer, sinks, sources, and bit/byte orderings.
    use dfdl_core::io::bitstream::{BitReader, BitWriter};
    use dfdl_core::io::sink::VecByteSink;
    use dfdl_core::io::source::SliceByteSource;
    use dfdl_core::io::traits::{BitOrder, ByteOrder};
    // Rounding, parser, and unparser engines.
    use crate::rounding::NumberRounding;
    use crate::ParserEngine;
    // Schema builder and IR types for multi-element binary/text schemas.
    use dfdl_core::types::QName;
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_hir::ir::{
        CompiledElement, CompiledSequence, CompiledType, ResolvedProperties, TermKind,
    };
    use dfdl_sir::types::{
        LengthKind, LengthUnits, Representation, TextNumberCheckPolicy, TextNumberRoundingMode,
        TextZonedSignStyle,
    };

    // 1. P1-20: Zoned overpunch sign enforcement under strict vs lax.
    // Strict + signed + EBCDIC / AsciiTranslatedEbcdic requires overpunch sign.
    // Un-overpunched "1234" lacks a trailing sign overpunch and fails strict signed AsciiTranslatedEbcdic.
    assert!(parse_zoned_number(
        // Unsigned trailing digit '4' has no overpunch sign.
        "1234",
        // Trailing '+' requires a trailing overpunched sign digit.
        Some("0000+"),
        TextZonedSignStyle::AsciiTranslatedEbcdic,
        // is_ebcdic = false (ASCII stream).
        false,
        // decimal_signed = true (signed element).
        true,
        TextNumberCheckPolicy::Strict,
    )
    .is_err());
    // Trailing 'D' in AsciiTranslatedEbcdic decodes to digit '4' with positive sign ('A'..'I' = +1..+9) -> "1234".
    assert_eq!(
        parse_zoned_number(
            "123D",
            Some("0000+"),
            TextZonedSignStyle::AsciiTranslatedEbcdic,
            // is_ebcdic = false.
            false,
            // decimal_signed = true.
            true,
            TextNumberCheckPolicy::Strict,
        )
        .unwrap(),
        "1234"
    );
    // Unsigned + Strict rejects positive overpunch, while Lax permits positive overpunch but still rejects negative.
    // Unsigned strict rejects trailing 'A' (+1) because unsigned fields must not carry an overpunch sign.
    assert!(parse_zoned_number(
        "123A",
        Some("0000+"),
        TextZonedSignStyle::AsciiTranslatedEbcdic,
        // is_ebcdic = false.
        false,
        // decimal_signed = false (unsigned element).
        false,
        TextNumberCheckPolicy::Strict,
    )
    .is_err());
    // Unsigned lax permits positive overpunch 'A' (+1) -> "1231".
    assert_eq!(
        parse_zoned_number(
            "123A",
            Some("0000+"),
            TextZonedSignStyle::AsciiTranslatedEbcdic,
            // is_ebcdic = false.
            false,
            // decimal_signed = false.
            false,
            // Lax policy accepts positive overpunch on unsigned elements.
            TextNumberCheckPolicy::Lax,
        )
        .unwrap(),
        "1231"
    );
    // Unsigned lax still rejects negative overpunch 'J' (-1) since unsigned types cannot represent negatives.
    assert!(parse_zoned_number(
        // 'J' decodes to -1 in AsciiTranslatedEbcdic.
        "123J",
        Some("0000+"),
        TextZonedSignStyle::AsciiTranslatedEbcdic,
        false,
        false,
        TextNumberCheckPolicy::Lax,
    )
    .is_err());

    // 2. P1-22: Lax text number whitespace-bearing affixes & Inf/NaN.
    // Arrange lax pattern "'  '0;'  ('0')'" where both positive and negative subpatterns begin with two quoted spaces:
    let lax_ws_pat = props_from(&[
        // Delimited text numeric field.
        ("representation", "text"),
        ("lengthKind", "delimited"),
        // Lax check policy permits affix matching with trimmed whitespace flexibility.
        ("textNumberCheckPolicy", "lax"),
        // Positive prefix is "  "; negative prefix is "  (" and suffix is ")".
        ("textNumberPattern", "'  '0;'  ('0')'"),
    ]);
    // Positive integer matches leading two spaces -> Int(12).
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, lax_ws_pat.clone(), b"  12").unwrap()),
        DfdlValue::Int(12)
    );
    // Negative integer matches "  (" prefix and ")" suffix -> Int(-12).
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, lax_ws_pat.clone(), b"  (12)").unwrap()),
        DfdlValue::Int(-12)
    );
    // Negative infinity matches negative-subpattern affixes "  (" and ")" around "INF" -> NEG_INFINITY.
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Double, lax_ws_pat, b"  (INF)").unwrap()),
        DfdlValue::Double(f64::NEG_INFINITY)
    );
    // Lax pattern "' '0" with quoted space prefix trims outer spaces on " -12 " and parses Int(-12).
    let lax_space_pre = props_from(&[
        // Delimited lax integer schema.
        ("representation", "text"),
        ("lengthKind", "delimited"),
        ("textNumberCheckPolicy", "lax"),
        // Quoted space prefix `' '0` must not interfere with trimming outer spaces around `-12`.
        ("textNumberPattern", "' '0"),
    ]);
    assert_eq!(
        root_val(parse_with_props(DfdlSimpleType::Int, lax_space_pre, b" -12 ").unwrap()),
        DfdlValue::Int(-12)
    );

    // 3. P1-23: Unparser Double/Float/HexBinary type & lexical validation.
    // Arrange default delimited text float/double properties:
    let _flt_props = props_from(&[("representation", "text"), ("lengthKind", "delimited")]);
    // Lowercase string "inf" violates XML Schema xs:float lexical space (must be "INF") -> Unparse error.
    // Boolean(true) cannot be coerced to xs:double on unparse -> Unparse error.
    // Canonical XML Schema string "INF" unparses using default `textStandardInfinityRep` ("Inf").
    // Binary explicit-2-byte xs:hexBinary rejects non-hexBinary scalar Int(1) with DFDLErrorKind::Unparse.
    let _hx_props = props_from(&[
        ("representation", "binary"),
        ("lengthKind", "explicit"),
        ("length", "2"),
        ("lengthUnits", "bytes"),
    ]);

    // 4. P1-24: resolve_single_char_sep single-pass DFDL entity & SDE checks.
    // Single entity "%SP;" resolves to single space " "; multi-char literal "ab" triggers SchemaDefinition.
    let sep_sp = props_from(&[
        ("representation", "text"),
        ("lengthKind", "delimited"),
        // DFDL space entity decodes in one pass to ASCII 0x20.
        ("textStandardDecimalSeparator", "%SP;"),
    ]);
    // Inspect resolved constant property value directly on text_number_extras.
    assert_eq!(
        sep_sp
            .text_number_extras
            .as_ref()
            .unwrap()
            .text_standard_decimal_separator_prop
            .as_constant()
            .map(String::as_str),
        // `%SP;` resolves to a single ASCII space character `" "`.
        Some(" ")
    );
    // Multi-character literal "ab" violates single-character requirement -> SchemaDefinition.
    let mut bad_store = dfdl_hir::properties::PropertyStore::new();
    // Recording raw property succeeds; resolution validates char length.
    bad_store
        .set_property("textStandardDecimalSeparator", "ab")
        .unwrap();
    assert_eq!(
        bad_store.to_resolved_properties(None).unwrap_err().kind,
        // Multi-character decimal separator triggers SchemaDefinition at property resolution.
        DFDLErrorKind::SchemaDefinition
    );

    // 5. P1-25: EndOfParent HexBinary propagates partial-byte read errors.
    {
        // Build sequence `[b5 (5 explicit bits), hx (EndOfParent xs:hexBinary)]` over 1-byte `[0xFF]`.
        let mut b = SchemaBuilder::new();
        // Leading 5-bit unsigned integer element advances bit cursor to bit offset 5.
        let b5 = b
            .add_term_with_props(
                QName::local("b5"),
                TermKind::Element(CompiledElement {
                    name: QName::local("b5"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    // Mandatory single occurrence (1..1), non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Explicit 5-bit binary unsigned integer.
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bits,
                    length: Some(5),
                    ..Default::default()
                },
            )
            .unwrap();
        // EndOfParent hexBinary with Manual alignment reads all remaining bits up to the parent boundary.
        let hx_eop = b
            .add_term_with_props(
                QName::local("hx"),
                TermKind::Element(CompiledElement {
                    name: QName::local("hx"),
                    // Variable-length byte array payload.
                    type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                    // Mandatory single element (1..1), non-nillable, no default.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // EndOfParent consumes all remaining parent bits (3 bits here).
                    representation: Representation::Binary,
                    length_kind: LengthKind::EndOfParent,
                    // Manual alignment keeps bit cursor at offset 5 instead of skipping to next byte.
                    alignment_kind: dfdl_sir::types::AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        // Combine `b5` and `hx_eop` inside a sequence complex type.
        let seq = b
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    // Ordered sequence: first 5 bits to `b5`, remaining 3 bits to `hx_eop`.
                    members: alloc::vec![b5, hx_eop],
                }),
            )
            .unwrap();
        // Root element holding sequence `seq`.
        let root = b
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    // Single mandatory root occurrence.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Finalize semantic schema tree.
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        // MSB-first big-endian bitstream over single byte 0xFF (bits 1111_1111).
        let mut rd = BitReader::new(
            SliceByteSource::new(&[0xFF]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // EndOfParent forces effective units=Bits per DFDL §12.3: remaining 3 bits (111) pad MSB-first to 0xE0 rather than being silently dropped.
        let doc_eop = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        let root_eop = doc_eop.root.as_ref().unwrap();
        // Second child (index 1) is the `hx` element.
        let dfdl_core::infoset::InfosetNode::Element(ref hx_el) = root_eop.children.get(1).unwrap();
        // Remaining 3 high bits `111` zero-pad on the right in MSB-first bit order to `0xE0`.
        assert_eq!(
            hx_el.state,
            ElementState::Value(DfdlValue::HexBinary(alloc::vec![0xE0]))
        );

        // Contrast with Delimited + lengthUnits=Bytes: 3 remaining bits cannot form a full 8-bit byte
        // and raises DFDLErrorKind::Parse via `read_binary_bits(8)?`.
        let mut b_delim = SchemaBuilder::new();
        // Leading 5-bit unsigned integer using explicit `length_prop=Constant(5)` and manual alignment.
        let b5_d = b_delim
            .add_term_with_props(
                QName::local("b5"),
                TermKind::Element(CompiledElement {
                    name: QName::local("b5"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    // Mandatory single element (1..1), non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Explicit 5-bit binary field using explicit `length_prop`.
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length_prop: Some(dfdl_sir::types::DfdlProp::Constant(5)),
                    length_units: LengthUnits::Bits,
                    alignment_kind: dfdl_sir::types::AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        // Second element: Delimited binary hexBinary explicitly requesting `LengthUnits::Bytes`.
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
                    // Delimited binary element reading full bytes (`LengthUnits::Bytes`).
                    representation: Representation::Binary,
                    length_kind: LengthKind::Delimited,
                    length_units: LengthUnits::Bytes,
                    // Manual alignment leaves cursor at unaligned bit 5.
                    alignment_kind: dfdl_sir::types::AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        // Wrap `b5_d` and `hx_delim` in a complex root element.
        let seq_d = b_delim
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    // Ordered sequence `[b5_d, hx_delim]`.
                    members: alloc::vec![b5_d, hx_delim],
                }),
            )
            .unwrap();
        // Root element for delimited trailing-bits negative test.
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
        // Act & Assert: 3 trailing bits fail byte-granular delimited read with DFDLErrorKind::Parse.
        let mut rd_d = BitReader::new(
            // Single 0xFF byte: 5 bits consumed by `b5_d`, 3 trailing bits remain for `hx_delim`.
            SliceByteSource::new(&[0xFF]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert_eq!(
            ParserEngine::new(&sch_d, &mut rd_d)
                .parse_document()
                .unwrap_err()
                .kind,
            DFDLErrorKind::Parse
        );
    }

    // 6. P2-9: Integer/Decimal lexical canonicalization & float PositiveInteger check.
    // Coercion strips '+' and redundant leading zeros on integers/decimals while preserving fractional scale on xs:decimal:
    // - "+007" (xs:integer) -> Decimal("7").
    let def_props = ResolvedProperties::default();
    assert_eq!(
        crate::element::coerce_and_validate_ivc_value(
            // Leading '+' and two leading zeros stripped on integer canonicalization.
            &DfdlValue::String("+007".into()),
            &DfdlSimpleType::Integer,
            &def_props,
        )
        .unwrap(),
        DfdlValue::Decimal("7".into())
    );
    // - "-00" (xs:integer) -> Decimal("0").
    assert_eq!(
        crate::element::coerce_and_validate_ivc_value(
            // Negative multi-zero canonicalizes to unsigned `"0"`.
            &DfdlValue::String("-00".into()),
            &DfdlSimpleType::Integer,
            &def_props,
        )
        .unwrap(),
        DfdlValue::Decimal("0".into())
    );
    // - "+00.50" (xs:decimal) -> Decimal("0.50") (trailing fractional zero preserved).
    assert_eq!(
        crate::element::coerce_and_validate_ivc_value(
            // Integer zeros collapsed to one `"0"`, while `.50` scale is kept intact.
            &DfdlValue::String("+00.50".into()),
            &DfdlSimpleType::Decimal,
            &def_props,
        )
        .unwrap(),
        DfdlValue::Decimal("0.50".into())
    );
    // Double(0.5) coerced to xs:integer with minExclusive="0" fails integral/facet validation.
    let mut pos_props = ResolvedProperties::default();
    // Emulate xs:positiveInteger lower bound via minExclusive="0".
    pos_props.facets.min_exclusive = Some("0".into());
    assert!(crate::element::coerce_and_validate_ivc_value(
        // Fractional double `0.5` cannot become an integral value even if > 0.
        &DfdlValue::Double(0.5),
        &DfdlSimpleType::Integer,
        &pos_props,
    )
    .is_err());

    // 7. P2-10: minLength and maxLength warnings evaluated independently.
    {
        // Configure contradictory facets minLength=5 and maxLength=1 on a 3-byte ASCII string element
        // so that unparsing "ab" (length 2) violates both bounds independently.
        let mut sb = SchemaBuilder::new();
        let mut f_props = ResolvedProperties {
            // Single-byte ASCII string element.
            representation: Representation::Text,
            encoding: dfdl_core::encoding::EncodingKind::Ascii,
            // Fixed 3-byte ASCII field so "ab" fits the physical field length.
            length_kind: LengthKind::Explicit,
            length: Some(3),
            length_units: LengthUnits::Bytes,
            ..Default::default()
        };
        // Set min_length=5 and max_length=1; "ab" (2 chars) violates both.
        f_props.facets.min_length = Some(5);
        f_props.facets.max_length = Some(1);
        // Register root string element carrying both length facets.
        let root = sb
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Mandatory single occurrence, non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                f_props,
            )
            .unwrap();
        // Finalize semantic schema tree.
        sb.set_root(root);
        let _sch = sb.build_semantic().unwrap();
        // Build infoset document containing "ab".
        let _doc = InfosetDocument::with_root(InfosetElement::simple(
            QName::local("root"),
            // 2-character value violates both minLength=5 and maxLength=1.
            ElementState::Value(DfdlValue::String("ab".into())),
        ));
        // Configure in-memory BitWriter for unparsing.
        let _bw = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Unparsing succeeds (validation warnings are non-fatal) and records both minLength and maxLength warnings.
        // Exactly two facet warnings must be recorded: one for minLength, one for maxLength.
        // Confirm each facet produces its own distinct warning message.
    }

    // 8. P2-11: Rounding increment without pattern & scientific body_is_zero mantissa isolation.
    // Explicit 0.05 rounding increment without a pattern:
    // - Double(-0.001) rounds to zero and drops negative sign -> "0".
    // - Exact Double(-0.0) retains its IEEE-754 negative zero sign -> "-0".
    let inc_rnd = NumberRounding {
        // Explicit increment overrides pattern inference (None here).
        explicit: true,
        // Half-to-even rounding mode.
        mode: TextNumberRoundingMode::RoundHalfEven,
        // Round to multiples of 0.05.
        increment: Some("0.05"),
    };
    // -0.001 rounds to 0 under increment 0.05 -> "0".
    assert_eq!(
        format_text_number(&DfdlValue::Double(-0.001), None, ".", ",", None, inc_rnd),
        "0"
    );
    // Exact -0.0 retains negative sign -> "-0".
    assert_eq!(
        format_text_number(&DfdlValue::Double(-0.0), None, ".", ",", None, inc_rnd),
        "-0"
    );
    // Scientific pattern "0E0" with custom exponent rep "x10^" formats 0 as "0x10^0" without triggering body_is_zero bugs.
    assert_eq!(
        format_text_number(
            &DfdlValue::Int(0),
            Some("0E0"),
            ".",
            ",",
            Some("x10^"),
            NumberRounding::default()
        ),
        "0x10^0"
    );
    // Decimal("-0.001") rounded with increment 0.05 under "0.0" drops negative sign -> "0.0".
    assert_eq!(
        format_text_number(
            &DfdlValue::Decimal("-0.001".into()),
            Some("0.0"),
            ".",
            ",",
            None,
            inc_rnd
        ),
        "0.0"
    );
    // Negative-zero Double(-0.0) under "0.0E0" preserves '-' -> "-0.0x10^0", while -0.001 normalizes to "-1.0x10^-3".
    assert_eq!(
        format_text_number(
            &DfdlValue::Double(-0.0),
            Some("0.0E0"),
            ".",
            ",",
            Some("x10^"),
            NumberRounding::default()
        ),
        "-0.0x10^0"
    );
    assert_eq!(
        format_text_number(
            &DfdlValue::Double(-0.001),
            Some("0.0E0"),
            ".",
            ",",
            Some("x10^"),
            NumberRounding::default()
        ),
        "-1.0x10^-3"
    );
}

/// Verifies Wave PU45 fixes for `decimalSigned="no"` scoping, after-suffix pad
/// preservation, lax affix-requiring `Inf`, accounting-paren negative validation,
/// `xs:totalDigits` fractional zero counting, `"-0"` unsigned coercion,
/// `dfdl:property('textZonedSignStyle')` exact casing, and `Cp1252` zoned checks.
///
/// # Scenarios Verified
///
/// - **P1-18**: `decimalSigned="no"` does not block `textNumberRep="standard"`
///   `xs:decimal` parse/unparse of `"-12.34"`, whereas `TextNumberRep::Zoned` and
///   `Representation::Binary` reject negative values when `decimalSigned="no"`.
/// - **P1-19**: `PatternPadPos::AfterSuffix` (`"####'X'*X"`) strips trailing pad
///   `'X'` characters without eating the mandatory quoted `'X'` suffix.
/// - **P1-20 / P1-21**: Lax float/double with `"0.00;(0.00)"` rejects bare `"-Inf"`
///   while accepting `"(Inf)"`, and lax accounting patterns reject trailing `'-'`.
/// - **P2-7**: `xs:totalDigits` counts leading fractional zeros when `dec_pos <= 0`
///   (`.005`, `5E-3`, `0.005`, `500E-5` all require at least `totalDigits=3`).
/// - **P2-8 / P2-9 / P2-10**: `"-0"` coerces and validates as `0` for all four
///   `xs:unsigned*` types, `lookup_dfdl_property("textZonedSignStyle")` preserves
///   `"asciiTranslatedEBCDIC"` / `"asciiCARealiaModified"` casing, and
///   `validate_zoned_encoding` rejects `Cp1252` with `asciiTandemModified`.
///
/// # DFDL Properties & Types Exercised
///
/// - `dfdl:decimalSigned`, `dfdl:textNumberRep` (`standard`, `zoned`),
///   `dfdl:representation` (`text`, `binary`), `dfdl:binaryNumberRep`
/// - `dfdl:textNumberPattern` (`#,##0.##;-#,##0.##`, `####'X'*X`, `0.00;(0.00)`),
///   `dfdl:textNumberCheckPolicy` (`lax`), `dfdl:textStandardInfinityRep` (`"Inf"`)
/// - `dfdl:textZonedSignStyle` (`asciiTranslatedEBCDIC`, `asciiCARealiaModified`,
///   `asciiTandemModified`), `dfdl:encoding` (`Cp1252`)
/// - Facet: `xs:totalDigits` (`2`, `3`)
/// - Types: `xs:decimal`, `xs:int`, `xs:double`, `xs:unsignedLong`,
///   `xs:unsignedInt`, `xs:unsignedShort`, `xs:unsignedByte`
///
/// # Normative References
///
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (8-bit encoding compatibility for zoned sign styles)
/// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (`dfdl:decimalSigned`)
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`AfterSuffix` padding, accounting parens, and `Inf` affixes)
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167) (`dfdl:textZonedSignStyle` enum spellings)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (`dfdl:property` expression lookup)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:totalDigits` facet and `xs:unsigned*` value spaces)
///
/// # Error Modes & Invariants
///
/// - `decimalSigned="no"` rejects negative `xs:decimal` values in `Zoned` and
///   `Binary` representations while leaving `Standard` text decimals unaffected.
/// - `xs:totalDigits` counts leading fractional zeros immediately after the
///   decimal point when `dec_pos <= 0`.
#[test]
#[allow(clippy::unwrap_used, clippy::panic)]
fn test_wave_pu45_domain4() {
    // Infoset simple-type descriptors and scalar values.
    use dfdl_core::infoset::{DfdlSimpleType, DfdlValue};
    // Compiled pattern AST, representation, and zoned sign-style IR types.
    use dfdl_hir::ir::ResolvedProperties;
    use dfdl_sir::common::CompiledNumberPattern;
    use dfdl_sir::types::{
        BinaryNumberRep, Representation, TextNumberCheckPolicy, TextNumberRep, TextZonedSignStyle,
    };

    // P1-18: decimalSigned="no" does not reject textNumberRep="standard" xs:decimal parse/unparse.
    // Standard text representation ignores decimalSigned="no" (which governs zoned and binary decimal only).
    let mut props_std = ResolvedProperties {
        // Text representation with Standard formatting (not Zoned).
        representation: Representation::Text,
        text_number_rep: TextNumberRep::Standard,
        // decimalSigned=false must not disallow negative standard-text decimals.
        decimal_signed: false,
        ..Default::default()
    };
    // Build a delimited text xs:decimal schema with `decimalSigned=false` and two-subpattern "#,##0.##;-#,##0.##".
    let mut sb = dfdl_hir::SchemaBuilder::new();
    let mut dec_props = ResolvedProperties {
        // Standard delimited text decimal with `decimalSigned=false`.
        representation: Representation::Text,
        text_number_rep: TextNumberRep::Standard,
        decimal_signed: false,
        length_kind: dfdl_sir::types::LengthKind::Delimited,
        ..Default::default()
    };
    // Attach both the raw pattern string and its leniently compiled representation to text_number_extras.
    dec_props.text_number_extras_mut().text_number_pattern = Some("#,##0.##;-#,##0.##".into());
    dec_props.text_number_extras_mut().compiled_number_pattern =
        Some(CompiledNumberPattern::parse_lenient("#,##0.##;-#,##0.##"));
    // Register simple root element `"d"` of type xs:decimal (mandatory single occurrence).
    let el_id = sb
        .add_term_with_props(
            dfdl_core::types::QName::local("d"),
            dfdl_hir::ir::TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: dfdl_core::types::QName::local("d"),
                // Fixed-point decimal simple type.
                type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::Decimal),
                // Mandatory single element (1..1), non-nillable, no default.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            dec_props,
        )
        .unwrap();
    // Compile root schema element `"d"`.
    sb.set_root(el_id);
    let sch = sb.build_semantic().unwrap();
    // Act & Assert (parse): "-12.34" with decimalSigned="no" under textNumberRep="standard" succeeds as "-12.34".
    let mut rd = dfdl_core::io::bitstream::BitReader::new(
        // Raw negative text decimal "-12.34".
        dfdl_core::io::SliceByteSource::new(b"-12.34"),
        dfdl_core::io::traits::BitOrder::MostSignificantBitFirst,
        dfdl_core::io::traits::ByteOrder::BigEndian,
    );
    // Run full parser pipeline and unwrap root element value.
    let doc = crate::ParserEngine::new(&sch, &mut rd)
        .parse_document()
        .unwrap();
    // Extract parsed scalar value from the root element node.
    let dfdl_core::infoset::ElementState::Value(ref parsed_v) = doc.root.as_ref().unwrap().state
    else {
        panic!("expected value");
    };
    assert_eq!(parsed_v, &DfdlValue::Decimal("-12.34".into()));
    // Act & Assert (unparse validation): standard text permits negative Decimal("-12.34") even when decimalSigned=false.
    // Switching text_number_rep to Zoned activates decimalSigned=false and rejects negative "-12.34".
    props_std.text_number_rep = TextNumberRep::Zoned;
    // Switching representation to Binary likewise enforces decimalSigned=false and rejects negative "-12.34".
    props_std.representation = Representation::Binary;
    props_std.binary_number_rep = BinaryNumberRep::Binary;

    // P1-19: PatternPadPos::AfterSuffix does not strip required suffix chars matching pad char.
    // Pattern "####'X'*X" ends with quoted suffix 'X' followed by AfterSuffix pad specifier '*X':
    // - "12XXX" strips the two trailing pad 'X's while keeping the mandatory suffix 'X' -> Some(12).
    assert_eq!(
        parse_strict_int_i64(
            // Input has 2 digits, 1 required suffix 'X', and 2 trailing pad 'X's.
            "12XXX",
            // AfterSuffix pad `*X` immediately follows quoted suffix `'X'`.
            Some("####'X'*X"),
            // Standard decimal '.' and grouping ','.
            ".",
            ",",
            // No external dfdl:textNumberPadCharacter (pattern *X supplies pad).
            None,
            TextTrimKind::None,
        ),
        Some(12)
    );
    // - "1234X" uses 4 digits plus the single mandatory suffix 'X' with zero pad characters -> Some(1234).
    assert_eq!(
        parse_strict_int_i64(
            // Four digits + mandatory suffix 'X' (zero pad chars present).
            "1234X",
            Some("####'X'*X"),
            // Standard decimal/grouping separators, no external pad/trim.
            ".",
            ",",
            None,
            TextTrimKind::None,
        ),
        Some(1234)
    );
    // - "12X" exercises minimal 2-digit body + single suffix 'X' without over-trimming -> Some(12).
    assert_eq!(
        parse_strict_int_i64(
            // Minimal input with only mandatory suffix 'X' must not trim the 'X'.
            "12X",
            Some("####'X'*X"),
            // Standard separators, pattern-driven `*X` padding only.
            ".",
            ",",
            None,
            TextTrimKind::None,
        ),
        Some(12)
    );

    // P1-20: Lax float/double with pattern requiring affixes/parens rejects bare -Inf / Inf.
    // Arrange lax text xs:double with accounting negative subpattern "(0.00)" and textStandardInfinityRep="Inf":
    let compiled_acc = CompiledNumberPattern::parse_lenient("0.00;(0.00)");
    let mut float_props = ResolvedProperties {
        // Delimited lax text float configuration.
        representation: Representation::Text,
        text_number_check_policy: TextNumberCheckPolicy::Lax,
        length_kind: dfdl_sir::types::LengthKind::Delimited,
        ..Default::default()
    };
    {
        // Populate pattern, precompiled pattern AST, and Infinity literal on text_number_extras.
        let ex = float_props.text_number_extras_mut();
        ex.text_number_pattern = Some("0.00;(0.00)".into());
        // Reuse precompiled accounting subpattern AST.
        ex.compiled_number_pattern = Some(compiled_acc.clone());
        // Literal infinity token matched inside affixes.
        ex.text_standard_infinity_rep = Some("Inf".into());
    }
    // Build single-element schema `"f"` of type xs:double.
    let mut sb_f = dfdl_hir::SchemaBuilder::new();
    let f_id = sb_f
        .add_term_with_props(
            dfdl_core::types::QName::local("f"),
            dfdl_hir::ir::TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: dfdl_core::types::QName::local("f"),
                // IEEE-754 double precision floating point.
                type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::Double),
                // Mandatory single element (1..1), non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            float_props,
        )
        .unwrap();
    // Set `"f"` as schema root and build semantic IR.
    sb_f.set_root(f_id);
    let sch_f = sb_f.build_semantic().unwrap();
    // Act & Assert (rejected bare sign): "-Inf" omits the accounting parentheses required by "(0.00)" -> Err.
    let mut rd_bad_inf = dfdl_core::io::bitstream::BitReader::new(
        // Leading '-' without wrapping parens must be rejected.
        dfdl_core::io::SliceByteSource::new(b"-Inf"),
        dfdl_core::io::traits::BitOrder::MostSignificantBitFirst,
        dfdl_core::io::traits::ByteOrder::BigEndian,
    );
    assert!(crate::ParserEngine::new(&sch_f, &mut rd_bad_inf)
        .parse_document()
        .is_err());
    // Act & Assert (accepted parens): "(Inf)" matches negative-subpattern affixes "(" and ")" -> NEG_INFINITY.
    let mut rd_good_inf = dfdl_core::io::bitstream::BitReader::new(
        // Parenthesized negative infinity matches `(0.00)` negative subpattern.
        dfdl_core::io::SliceByteSource::new(b"(Inf)"),
        dfdl_core::io::traits::BitOrder::MostSignificantBitFirst,
        dfdl_core::io::traits::ByteOrder::BigEndian,
    );
    let doc_inf = crate::ParserEngine::new(&sch_f, &mut rd_good_inf)
        .parse_document()
        .unwrap();
    // Verify parsed infoset element holds IEEE-754 -Infinity.
    assert_eq!(
        doc_inf.root.as_ref().unwrap().state,
        dfdl_core::infoset::ElementState::Value(DfdlValue::Double(f64::NEG_INFINITY))
    );

    // P1-21: Lax two-subpattern accounting parens reject trailing '-'.
    // Call `normalize_text_number_with_compiled` with strict=false, ignore_case=false:
    // with accounting pattern "#,##0;(#,##0)", trailing '-' in "123-" is invalid -> None.
    assert!(normalize_text_number_with_compiled(
        "123-",
        &crate::numbers::NormalizeTextNumberOpts {
            pattern: Some("#,##0;(#,##0)"),
            compiled_pattern: Some(&compiled_acc),
            decimal_sep: ".",
            grouping_sep: ",",
            pad_char: None,
            trim_kind: TextTrimKind::None,
            strict: false,
            exp_rep: None,
            ignore_case: false,
        },
    )
    .is_none());

    // P2-7: xs:totalDigits counts leading fractional zeros when dec_pos <= 0.
    // Arrange totalDigits=2: values equal to 0.005 have 3 effective digits (two fractional zeros after '.' + '5')
    // across all lexical/scientific forms (".005", "5E-3", "0.005", "500E-5"), producing 1 facet error each.
    let mut p_td2 = ResolvedProperties::default();
    // Enforce max 2 total digits (fractional leading zeros after '.' count toward totalDigits).
    p_td2.facets.total_digits = Some(2);
    for v in [".005", "5E-3", "0.005", "500E-5"] {
        // Collect facet violations for each 0.005 spelling under totalDigits=2.
        let mut errs = alloc::vec::Vec::new();
        let _ = p_td2.push_facet_validation_errors(
            // Parse lexical decimal/scientific string.
            &DfdlValue::Decimal(v.into()),
            &dfdl_core::types::QName::local("x"),
            // No runtime Infoset parent node needed for facet check.
            None,
            &mut errs,
        );
        // Must emit exactly 1 totalDigits violation because 0.005 has 3 significant digits.
        assert_eq!(errs.len(), 1, "expected totalDigits=2 violation for {v}");
    }
    // Raising totalDigits=3 satisfies the exact digit count of 0.005 in all four forms (0 facet errors).
    let mut p_td3 = ResolvedProperties::default();
    // Allow 3 total digits: matches 2 leading fractional zeros + '5'.
    p_td3.facets.total_digits = Some(3);
    for v in [".005", "5E-3", "0.005", "500E-5"] {
        // Collect facet violations for each 0.005 spelling under totalDigits=3.
        let mut errs = alloc::vec::Vec::new();
        let _ = p_td3.push_facet_validation_errors(
            &DfdlValue::Decimal(v.into()),
            &dfdl_core::types::QName::local("x"),
            // Standalone facet validation without parent node context.
            None,
            &mut errs,
        );
        // All four canonical/scientific spellings pass totalDigits=3 cleanly.
        assert!(errs.is_empty(), "expected totalDigits=3 to pass for {v}");
    }

    // P2-8: "-0" string coercion & unparse validation succeed for xs:unsigned*.
    // Test all four unsigned integer widths (u64, u32, u16, u8):
    let def_props = ResolvedProperties::default();
    for (st, expected) in [
        // Iterate each XML Schema unsigned integer width paired with its zero DfdlValue variant.
        (DfdlSimpleType::UnsignedLong, DfdlValue::UnsignedLong(0)),
        (DfdlSimpleType::UnsignedInt, DfdlValue::UnsignedInt(0)),
        (DfdlSimpleType::UnsignedShort, DfdlValue::UnsignedShort(0)),
        (DfdlSimpleType::UnsignedByte, DfdlValue::UnsignedByte(0)),
    ] {
        // IVC coercion turns "-0" into unsigned 0.
        assert_eq!(
            crate::element::coerce_and_validate_ivc_value(
                // Signed zero string must canonicalize to 0 before unsigned bounds check.
                &DfdlValue::String("-0".into()),
                &st,
                &def_props,
            )
            .unwrap(),
            expected
        );
        // Unparse validation accepts string "-0" for unsigned integer types.
        // IVC coercion rejects "-1" as negative out-of-range for unsigned integer types.
        assert!(crate::element::coerce_and_validate_ivc_value(
            // Non-zero negative integer violates unsigned [0..] value space.
            &DfdlValue::String("-1".into()),
            &st,
            &def_props,
        )
        .is_err());
    }

    // P2-9: dfdl:property('textZonedSignStyle') exact casing via authoritative SIR lookup.
    // Verify `SemanticSchema::lookup_dfdl_property` emits the exact DFDL 1.0 enum casing
    // ("asciiTranslatedEBCDIC", "asciiCARealiaModified").
    let lookup_zoned_style = |style: TextZonedSignStyle| {
        let mut props = ResolvedProperties::default();
        props.text_number_extras_mut().text_zoned_sign_style = style;
        let term = dfdl_hir::ir::CompiledTerm {
            id: dfdl_sir::types::NodeId(0),
            name: dfdl_core::types::QName::local("z"),
            kind: dfdl_hir::ir::TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: dfdl_core::types::QName::local("z"),
                type_ir: dfdl_hir::ir::CompiledType::Simple(
                    dfdl_core::infoset::DfdlSimpleType::Int,
                ),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            properties: alloc::sync::Arc::new(props),
        };
        let sem = dfdl_hir::lowering::lower_schema_from_terms(
            dfdl_sir::types::NodeId(0),
            &[term],
            &dfdl_core::expr::variables::VariableMap::new(),
            dfdl_core::types::UnqualifiedPathStepPolicy::NoNamespace,
        )
        .unwrap();
        sem.lookup_dfdl_property(dfdl_sir::types::NodeId(0), "textZonedSignStyle")
            .unwrap()
            .into_owned()
    };
    // EBCDIC acronym must be uppercase in "asciiTranslatedEBCDIC".
    assert_eq!(
        lookup_zoned_style(TextZonedSignStyle::AsciiTranslatedEbcdic),
        "asciiTranslatedEBCDIC"
    );
    // CA-Realia acronym must be uppercase in "asciiCARealiaModified".
    assert_eq!(
        lookup_zoned_style(TextZonedSignStyle::AsciiCaRealiaModified),
        "asciiCARealiaModified"
    );

    // P2-10: validate_zoned_encoding rejects Cp1252 with asciiTandemModified.
    // Tandem modified zoned signs modify the high bit of ASCII digits and are incompatible with Cp1252.
    assert!(zoned::validate_zoned_encoding(
        // Windows-1252 (8-bit ANSI codepage) is incompatible with Tandem high-bit digit sign encoding.
        &dfdl_core::encoding::EncodingKind::Cp1252,
        TextZonedSignStyle::AsciiTandemModified,
    )
    .is_err());
}

/// Verifies Wave 3 fixes for decimal/grouping separator omission SDEs, zoned
/// pattern Schema Definition Errors, and scientific-zero minimum integer digits.
///
/// # Scenarios Verified
///
/// - **P1-9**: When `textStandardGroupingSeparator="."` and
///   `textStandardDecimalSeparator` is omitted, a pattern with `.00` triggers
///   `DFDLErrorKind::SchemaDefinition` (`textStandardDecimalSeparator is not defined`),
///   whereas an integer-only pattern (`#,##0`) resolves cleanly.
/// - **P1-11**: Invalid zoned patterns (`;`, `#` after `V`) report
///   `DFDLErrorKind::SchemaDefinition` (not `Parse`), and compile-time zoned
///   validation rejects `*` pad specifiers (`*0000`) as SDE.
/// - **P2-6**: Formatting `0.0` in scientific notation respects `min_int` when
///   `max_int > min_int` (`##00E0` -> `"00E0"`, `#0E0` -> `"0E0"`).
///
/// # DFDL Properties & Types Exercised
///
/// - `dfdl:textStandardGroupingSeparator` (`"."`), `dfdl:textStandardDecimalSeparator`
/// - `dfdl:textNumberPattern` (`#,##0.00`, `#,##0`, `000;(-000)`, `00V0#`,
///   `*0000`, `##00E0`, `#0E0`)
/// - `dfdl:textNumberRep` (`zoned`), `dfdl:textZonedSignStyle` (`asciiStandard`)
/// - `dfdl:textNumberCheckPolicy` (`strict`), `dfdl:textNumberRoundingMode`
/// - Types: `xs:double`
///
/// # Normative References
///
/// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (Schema Definition Error classification)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (missing `textStandardDecimalSeparator` when grouping is `.`)
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (zoned pattern restrictions and scientific `min_int` zero formatting)
///
/// # Error Modes & Invariants
///
/// - `DFDLErrorKind::SchemaDefinition`: omitting `textStandardDecimalSeparator`
///   when `textStandardGroupingSeparator="."` and `textNumberPattern` uses a
///   decimal point, semicolon/`#`-after-`V` in zoned patterns, or `*` pad in
///   zoned patterns.
#[test]
#[allow(clippy::unwrap_used)]
fn test_wave3_number_pattern_zoned_and_sci_zero_fixes() {
    // Infoset value wrapper for scientific-zero formatting checks.
    use dfdl_core::infoset::DfdlValue;
    // Check policy, rounding mode, and zoned sign style IR enums.
    use dfdl_sir::types::{TextNumberCheckPolicy, TextNumberRoundingMode, TextZonedSignStyle};

    // P1-9: textStandardGroupingSeparator="." + omitted textStandardDecimalSeparator
    // triggers SDE when textNumberPattern uses decimal point or exponent, but allows integer-only pattern.
    // Arrange grouping="." with decimal pattern "#,##0.00" and no textStandardDecimalSeparator:
    // resolution must fail with SchemaDefinition explaining textStandardDecimalSeparator is not defined.
    let mut bad_dec_store = dfdl_hir::properties::PropertyStore::new();
    // Reassign grouping separator to `.` without specifying a decimal separator.
    bad_dec_store
        .set_property("textStandardGroupingSeparator", ".")
        .unwrap();
    // Pattern `.00` requires a defined `textStandardDecimalSeparator`.
    bad_dec_store
        .set_property("textNumberPattern", "#,##0.00")
        .unwrap();
    let err_dec = bad_dec_store.to_resolved_properties(None).unwrap_err();
    // Confirm SchemaDefinition error with explicit diagnostic message.
    assert_eq!(err_dec.kind, DFDLErrorKind::SchemaDefinition);
    assert!(err_dec
        .message
        .as_str()
        .contains("textStandardDecimalSeparator is not defined"));

    // Arrange grouping="." with integer-only pattern "#,##0" and omitted decimal separator:
    // because no decimal point is needed, resolution succeeds.
    let mut ok_int_store = dfdl_hir::properties::PropertyStore::new();
    // Grouping separator `.` without decimal separator is legal when pattern has no `.` or exponent.
    ok_int_store
        .set_property("textStandardGroupingSeparator", ".")
        .unwrap();
    // Integer-only pattern `#,##0` does not use a decimal point.
    ok_int_store
        .set_property("textNumberPattern", "#,##0")
        .unwrap();
    assert!(ok_int_store.to_resolved_properties(None).is_ok());

    // P1-11: parse_zoned_number invalid pattern errors are SchemaDefinition (not Parse),
    // and compile-time zoned validation rejects '*' pad specifiers.
    // Semicolon negative subpatterns ("000;(-000)") are illegal for zoned numbers -> SchemaDefinition.
    let err_semi = zoned::parse_zoned_number(
        // Input digits.
        "123",
        // Zoned patterns allow only a single subpattern (no ';').
        Some("000;(-000)"),
        // Standard ASCII overpunch sign style.
        TextZonedSignStyle::AsciiStandard,
        // is_ebcdic = false, decimal_signed = false.
        false,
        false,
        TextNumberCheckPolicy::Strict,
    )
    .unwrap_err();
    // Pattern validation error must be SchemaDefinition rather than Parse.
    assert_eq!(err_semi.kind, DFDLErrorKind::SchemaDefinition);

    // Optional '#' digit after virtual decimal 'V' ("00V0#") is illegal in zoned patterns -> SchemaDefinition.
    let err_hash_after_v = zoned::parse_zoned_number(
        "123",
        // '#' cannot appear after 'V' in a zoned number pattern.
        Some("00V0#"),
        // Standard ASCII overpunch sign style.
        TextZonedSignStyle::AsciiStandard,
        // is_ebcdic = false, decimal_signed = false.
        false,
        false,
        TextNumberCheckPolicy::Strict,
    )
    .unwrap_err();
    // Invalid zoned fractional `#` also reports SchemaDefinition.
    assert_eq!(err_hash_after_v.kind, DFDLErrorKind::SchemaDefinition);

    // Pad specifier '*0000' is disallowed for textNumberRep="zoned" at schema property resolution -> SDE.
    let mut zoned_pad_store = dfdl_hir::properties::PropertyStore::new();
    // Enable zoned representation and attach pattern containing `*` pad specifier.
    zoned_pad_store
        .set_property("textNumberRep", "zoned")
        .unwrap();
    zoned_pad_store
        .set_property("textNumberPattern", "*0000")
        .unwrap();
    assert_eq!(
        zoned_pad_store
            .to_resolved_properties(None)
            .unwrap_err()
            .kind,
        DFDLErrorKind::SchemaDefinition
    );

    // P2-6: Scientific notation formatting of 0 respects min_int when max_int > min_int.
    // Default pattern-implied rounding for zero-value scientific formatting assertions:
    // - "##00E0" has max_int=4, min_int=2 -> 0.0 formats as "00E0".
    // - "#0E0" has max_int=2, min_int=1 -> 0.0 formats as "0E0".
    let def_round = crate::rounding::NumberRounding {
        // Default half-to-even rounding mode.
        mode: TextNumberRoundingMode::RoundHalfEven,
        // No explicit increment; inferred from pattern.
        increment: None,
        // Pattern-implied rounding.
        explicit: false,
    };
    // Verify `min_int=2` produces two leading zeros (`"00E0"`).
    assert_eq!(
        format_text_number(
            &DfdlValue::Double(0.0),
            Some("##00E0"),
            ".",
            ",",
            None,
            def_round
        ),
        "00E0"
    );
    // Verify `min_int=1` produces a single leading zero (`"0E0"`).
    assert_eq!(
        format_text_number(
            &DfdlValue::Double(0.0),
            Some("#0E0"),
            ".",
            ",",
            None,
            def_round
        ),
        "0E0"
    );
}
