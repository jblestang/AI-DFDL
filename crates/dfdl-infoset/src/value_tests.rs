//! Unit tests for `DfdlSimpleType` and `DfdlValue` scalar semantics.
//!
//! Covers the Infoset primitive value layer defined in `crates/dfdl-infoset/src/value.rs`,
//! which supplies typed scalar representations to the DFDL parser, unparser, and XPath 2.0
//! expression evaluator in `#![no_std]` + `alloc` environments.
//!
//! # Architecture Role
//! Every parsed simple element in the Infoset stores a `DfdlValue` tagged with a
//! `DfdlSimpleType`. Correctness of type classification (`is_numeric`), lexical coercion
//! (`coerce_value`), Effective Boolean Value (`effective_boolean_value`), sign checks
//! (`is_negative`), and canonical `Display` serialization is critical because schema defaults,
//! `dfdl:inputValueCalc`/`dfdl:outputValueCalc` expressions, discriminators, and unparsing all
//! depend on these primitives.
//!
//! # Verified Invariants
//! - All 19 `DfdlSimpleType` variants are partitioned into 13 numeric types and 6 non-numeric
//!   types; `Integer` and `NonNegativeInteger` normalize to `DfdlValue::Decimal` storage.
//! - Lexical coercion enforces strict W3C XML Schema 1.0 Part 2 rules for integers, decimals,
//!   case-sensitive float/double specials (`"INF"`, `"-INF"`, `"NaN"`), even-length ASCII
//!   `xs:hexBinary`, and Gregorian `xs:date`/`xs:time`/`xs:dateTime` syntax (including XSD 1.0
//!   negative leap years).
//! - Numeric `Double`-to-integer coercions truncate toward zero before range checking, and
//!   non-finite inputs (`NaN`, `±INF`) are rejected for integer and `xs:decimal` targets.
//! - `Display` formatting emits canonical XPath 2.0 `F&O` output (decimal for `[1e-6, 1e6)`,
//!   scientific `M.0Eexp` outside that range, uppercase 2-digit hex pairs).
//! - Effective Boolean Value (`effective_boolean_value`) and sign inspection (`is_negative`)
//!   handle fractional `Decimal` strings and signed zeros (`"-0.0"`) accurately.
//!
//! # Normative References
//! - [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050)
//! - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
//! - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/)

#![allow(clippy::unwrap_used)]
use super::*;
use alloc::string::ToString;

/// Verifies `DfdlValue::simple_type` mapping and canonical `Display` formatting for integers,
/// raw `xs:hexBinary` byte vectors, and IEEE-754 non-finite `Float`/`Double` special values.
///
/// # Verified Behaviors
/// - Signed integers format in base 10 with no extra padding (`42` -> `"42"`).
/// - `HexBinary` emits uppercase two-character hex pairs in big-endian byte order
///   (`[0xDE, 0xAD, 0xBE, 0xEF]` -> `"DEADBEEF"`).
/// - Positive infinity, negative infinity, and NaN render as `"INF"`, `"-INF"`, and `"NaN"`
///   for both 32-bit (`Float`) and 64-bit (`Double`) IEEE floats rather than Rust's `"inf"`/`"NaN"`.
///
/// # Normative References
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
#[test]
fn test_dfdl_value_types_and_display() {
    // Arrange & Assert: 32-bit signed integer maps to DfdlSimpleType::Int and formats in base 10.
    let val_int = DfdlValue::Int(42);
    assert_eq!(val_int.simple_type(), DfdlSimpleType::Int);
    assert_eq!(val_int.to_string(), "42");

    // Arrange & Assert: 4-byte sequence maps to HexBinary and renders as 8 uppercase hex chars.
    let val_hex = DfdlValue::HexBinary(Vec::from([0xDE, 0xAD, 0xBE, 0xEF]));
    assert_eq!(val_hex.simple_type(), DfdlSimpleType::HexBinary);
    assert_eq!(val_hex.to_string(), "DEADBEEF");

    // Assert: IEEE-754 f32 special values follow exact XSD canonical tokens (no "+INF").
    assert_eq!(DfdlValue::Float(f32::INFINITY).to_string(), "INF");
    assert_eq!(DfdlValue::Float(f32::NEG_INFINITY).to_string(), "-INF");
    assert_eq!(DfdlValue::Float(f32::NAN).to_string(), "NaN");
    // Assert: IEEE-754 f64 special values mirror f32 canonical tokens.
    assert_eq!(DfdlValue::Double(f64::INFINITY).to_string(), "INF");
    assert_eq!(DfdlValue::Double(f64::NEG_INFINITY).to_string(), "-INF");
    assert_eq!(DfdlValue::Double(f64::NAN).to_string(), "NaN");
}

/// Verifies that `DfdlSimpleType::is_numeric` partitions all 19 DFDL 1.0 primitive simple
/// types into 13 numeric types and 6 non-numeric types, and checks default primitive backing.
///
/// # Verified Behaviors
/// - Signed/unsigned integers (`Int`, `Long`, `Short`, `Byte`, `Unsigned*`), IEEE floats
///   (`Float`, `Double`), and arbitrary-precision decimal/integer types (`Decimal`, `Integer`,
///   `NonNegativeInteger`) all return `true` from `is_numeric()`.
/// - `default_primitive_value()` yields a value whose `simple_type()` matches the receiver,
///   except for `Integer` and `NonNegativeInteger` which store arbitrary-precision decimal
///   strings in `DfdlValue::Decimal`.
/// - String, boolean, binary, and calendar types return `false` from `is_numeric()` so
///   numeric padding, sign, and number-pattern rules are never applied to them.
///
/// # Normative References
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
/// - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159)
#[test]
fn test_dfdl_simple_type_is_numeric() {
    // All numeric primitive types specified in DFDL 1.0 §5.1 (13 types total).
    let numeric_types = [
        DfdlSimpleType::Int,
        DfdlSimpleType::Long,
        DfdlSimpleType::Short,
        DfdlSimpleType::Byte,
        DfdlSimpleType::UnsignedLong,
        DfdlSimpleType::UnsignedInt,
        DfdlSimpleType::UnsignedShort,
        DfdlSimpleType::UnsignedByte,
        DfdlSimpleType::Float,
        DfdlSimpleType::Double,
        DfdlSimpleType::Decimal,
        DfdlSimpleType::Integer,
        DfdlSimpleType::NonNegativeInteger,
    ];
    // Verify each numeric type reports `is_numeric() == true` and builds a valid default.
    for t in numeric_types {
        assert!(t.is_numeric(), "Expected {:?} to be numeric", t);
        let def = t.default_primitive_value();
        // Integer and NonNegativeInteger share the DfdlValue::Decimal string representation.
        if matches!(
            t,
            DfdlSimpleType::Integer | DfdlSimpleType::NonNegativeInteger
        ) {
            assert_eq!(def.simple_type(), DfdlSimpleType::Decimal);
        } else {
            assert_eq!(def.simple_type(), t);
        }
    }

    // Non-numeric primitive types (must never undergo number normalization or numeric padding).
    let non_numeric_types = [
        DfdlSimpleType::String,
        DfdlSimpleType::Boolean,
        DfdlSimpleType::HexBinary,
        DfdlSimpleType::DateTime,
        DfdlSimpleType::Date,
        DfdlSimpleType::Time,
    ];
    // Verify each non-numeric type reports `is_numeric() == false`.
    for t in non_numeric_types {
        assert!(!t.is_numeric(), "Expected {:?} to be non-numeric", t);
    }
}

/// Verifies default primitive values, type-name symmetry, XSD lexical coercions, integer
/// extraction (`as_i128`), Effective Boolean Value (`effective_boolean_value`), sign checks
/// (`is_negative`), and `Display` formatting across all concrete scalar types.
///
/// # Verified Behaviors
/// - All 17 concrete `DfdlValue`-backed types round-trip `default_primitive_value().simple_type()`
///   and expose matching non-empty XSD short names via `name()` and `type_name()`.
/// - String-to-primitive `coerce_value` validates `xs:boolean` (`"true"`/`"1"`/`"false"`/`"0"`),
///   `xs:hexBinary` (even-length ASCII hex), `xs:decimal`, `xs:integer`, `xs:nonNegativeInteger`,
///   and ISO calendar formats (`xs:date`, `xs:time`, `xs:dateTime`) including leap years,
///   midnight `24:00:00.000`, and `±14:00` timezone bounds.
/// - `as_i128()` extracts values from all 8 fixed-width integer variants and integer `Decimal`
///   strings while returning `None` for non-numeric variants such as `Boolean`.
/// - `effective_boolean_value()` implements XPath 2.0 §2.4.3 rules across booleans, integers,
///   floats, arbitrary-precision decimals (including `"0.01"` vs `"0.00"`), and strings.
/// - `is_negative()` checks strict negativity (`< 0`) across signed variants and `Decimal`.
///
/// # Normative References
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
#[test]
fn test_dfdl_value_coercions_ebv_and_defaults() {
    // All 17 concrete types that have a 1-to-1 `DfdlValue` variant (excludes Integer/NonNegativeInteger).
    let all_types = [
        DfdlSimpleType::String,
        DfdlSimpleType::Int,
        DfdlSimpleType::Long,
        DfdlSimpleType::Short,
        DfdlSimpleType::Byte,
        DfdlSimpleType::UnsignedLong,
        DfdlSimpleType::UnsignedInt,
        DfdlSimpleType::UnsignedShort,
        DfdlSimpleType::UnsignedByte,
        DfdlSimpleType::Boolean,
        DfdlSimpleType::Float,
        DfdlSimpleType::Double,
        DfdlSimpleType::HexBinary,
        DfdlSimpleType::DateTime,
        DfdlSimpleType::Date,
        DfdlSimpleType::Time,
        DfdlSimpleType::Decimal,
    ];

    // Verify every concrete type's default round-trips `simple_type()` and matches `name()`.
    // Defaults are zero (`0`/`0.0`), `false`, empty string/bytes, or Unix epoch calendar strings.
    for t in all_types {
        let def = t.default_primitive_value();
        assert_eq!(def.simple_type(), t);
        assert_eq!(t.name(), def.type_name());
        assert!(!t.name().is_empty());
    }

    // Coerce an ASCII integer string `"123"` into all fixed-width integer and float variants.
    // Value 123 fits inside the tightest signed range (`i8` max 127) and unsigned range (`u8`).
    let str_val = DfdlValue::String("123".into());
    // Signed fixed-width integer targets (32-bit, 64-bit, 16-bit, 8-bit).
    assert_eq!(
        DfdlSimpleType::Int.coerce_value(&str_val),
        Some(DfdlValue::Int(123))
    );
    assert_eq!(
        DfdlSimpleType::Long.coerce_value(&str_val),
        Some(DfdlValue::Long(123))
    );
    assert_eq!(
        DfdlSimpleType::Short.coerce_value(&str_val),
        Some(DfdlValue::Short(123))
    );
    assert_eq!(
        DfdlSimpleType::Byte.coerce_value(&str_val),
        Some(DfdlValue::Byte(123))
    );
    // Unsigned fixed-width integer targets (64-bit, 32-bit, 16-bit, 8-bit).
    assert_eq!(
        DfdlSimpleType::UnsignedLong.coerce_value(&str_val),
        Some(DfdlValue::UnsignedLong(123))
    );
    assert_eq!(
        DfdlSimpleType::UnsignedInt.coerce_value(&str_val),
        Some(DfdlValue::UnsignedInt(123))
    );
    assert_eq!(
        DfdlSimpleType::UnsignedShort.coerce_value(&str_val),
        Some(DfdlValue::UnsignedShort(123))
    );
    assert_eq!(
        DfdlSimpleType::UnsignedByte.coerce_value(&str_val),
        Some(DfdlValue::UnsignedByte(123))
    );
    // IEEE-754 binary floating-point targets (`xs:float` 32-bit, `xs:double` 64-bit).
    assert_eq!(
        DfdlSimpleType::Float.coerce_value(&str_val),
        Some(DfdlValue::Float(123.0))
    );
    assert_eq!(
        DfdlSimpleType::Double.coerce_value(&str_val),
        Some(DfdlValue::Double(123.0))
    );

    // Coerce `xs:boolean` lexical values: only `"true"`, `"1"`, `"false"`, `"0"` are valid per XSD.
    assert_eq!(
        DfdlSimpleType::Boolean.coerce_value(&DfdlValue::String("true".into())),
        Some(DfdlValue::Boolean(true))
    );
    assert_eq!(
        DfdlSimpleType::Boolean.coerce_value(&DfdlValue::String("0".into())),
        Some(DfdlValue::Boolean(false))
    );
    // Arbitrary words like `"invalid"` or `"yes"` are rejected with `None`.
    assert_eq!(
        DfdlSimpleType::Boolean.coerce_value(&DfdlValue::String("invalid".into())),
        None
    );

    // String coercion formats non-strings via `Display` (e.g. `Int(7)` -> `"7"`).
    assert_eq!(
        DfdlSimpleType::String.coerce_value(&DfdlValue::Int(7)),
        Some(DfdlValue::String("7".into()))
    );
    // Existing `DfdlValue::String` values bypass trimming so leading/trailing spaces survive.
    assert_eq!(
        DfdlSimpleType::String.coerce_value(&DfdlValue::String("  keep  ".into())),
        Some(DfdlValue::String("  keep  ".into()))
    );
    // HexBinary decodes case-insensitive even-length ASCII hex pairs into raw bytes.
    assert_eq!(
        DfdlSimpleType::HexBinary.coerce_value(&DfdlValue::String("0aFF10".into())),
        Some(DfdlValue::HexBinary(alloc::vec![0x0A, 0xFF, 0x10]))
    );
    // Odd-length hex strings (3 nibbles = 1.5 bytes) cannot form whole octets and must fail.
    assert_eq!(
        DfdlSimpleType::HexBinary.coerce_value(&DfdlValue::String("ABC".into())),
        None
    );
    // Non-hexadecimal ASCII letters (`"ZZ"`) must fail byte decoding.
    assert_eq!(
        DfdlSimpleType::HexBinary.coerce_value(&DfdlValue::String("ZZ".into())),
        None
    );
    // Decimal validates XSD lexical syntax (optional sign, digits, single optional decimal point).
    assert_eq!(
        DfdlSimpleType::Decimal.coerce_value(&DfdlValue::String("-12.50".into())),
        Some(DfdlValue::Decimal("-12.50".into()))
    );
    // Multiple decimal points (`"1.2.3"`) are syntactically invalid for `xs:decimal`.
    assert_eq!(
        DfdlSimpleType::Decimal.coerce_value(&DfdlValue::String("1.2.3".into())),
        None
    );
    // Non-numeric characters (`"abc"`) are rejected for `xs:decimal`.
    assert_eq!(
        DfdlSimpleType::Decimal.coerce_value(&DfdlValue::String("abc".into())),
        None
    );
    // Date validates leap-year Feb 29 (2024 is divisible by 4, leap) and optional `'Z'` UTC suffix.
    assert_eq!(
        DfdlSimpleType::Date.coerce_value(&DfdlValue::String("2024-02-29Z".into())),
        Some(DfdlValue::Date("2024-02-29Z".into()))
    );
    // Negative XSD year (`-0045`) with negative UTC offset (`-05:00`) must be accepted.
    assert_eq!(
        DfdlSimpleType::Date.coerce_value(&DfdlValue::String("-0045-01-15-05:00".into())),
        Some(DfdlValue::Date("-0045-01-15-05:00".into()))
    );
    // Common year 2025 has only 28 days in February, so `2025-02-29` must be rejected.
    assert_eq!(
        DfdlSimpleType::Date.coerce_value(&DfdlValue::String("2025-02-29".into())),
        None
    );
    // Non-ISO calendar strings fail `is_valid_xsd_date`.
    assert_eq!(
        DfdlSimpleType::Date.coerce_value(&DfdlValue::String("not-a-date".into())),
        None
    );
    // Time accepts fractional seconds (`.125`) and maximum positive timezone offset `+14:00`.
    assert_eq!(
        DfdlSimpleType::Time.coerce_value(&DfdlValue::String("23:59:59.125+14:00".into())),
        Some(DfdlValue::Time("23:59:59.125+14:00".into()))
    );
    // XSD permits hour `24` only as exact midnight `24:00:00(.0+)`.
    assert_eq!(
        DfdlSimpleType::Time.coerce_value(&DfdlValue::String("24:00:00.000".into())),
        Some(DfdlValue::Time("24:00:00.000".into()))
    );
    // Hour `24` with any non-zero subsecond digit (`.1`) exceeds end-of-day and must fail.
    assert_eq!(
        DfdlSimpleType::Time.coerce_value(&DfdlValue::String("24:00:00.1".into())),
        None
    );
    // Timezone offsets exceeding `±14:00` (`+14:01`) are invalid per XML Schema 1.0 Part 2 §3.2.7.3.
    assert_eq!(
        DfdlSimpleType::Time.coerce_value(&DfdlValue::String("12:00:00+14:01".into())),
        None
    );
    // DateTime requires ISO `'T'` separator between `CCYY-MM-DD` and `hh:mm:ss`.
    assert_eq!(
        DfdlSimpleType::DateTime.coerce_value(&DfdlValue::String("2026-11-29T21:30:00Z".into())),
        Some(DfdlValue::DateTime("2026-11-29T21:30:00Z".into()))
    );
    // Space-separated timestamps (`"2026-11-29 21:30:00"`) violate XSD `xs:dateTime` lexical space.
    assert_eq!(
        DfdlSimpleType::DateTime.coerce_value(&DfdlValue::String("2026-11-29 21:30:00".into())),
        None
    );

    // `as_i128` widens all signed/unsigned fixed-width integer variants losslessly into `i128`.
    assert_eq!(DfdlValue::Short(10).as_i128(), Some(10));
    assert_eq!(DfdlValue::Byte(5).as_i128(), Some(5));
    assert_eq!(DfdlValue::Long(100).as_i128(), Some(100));
    assert_eq!(DfdlValue::UnsignedLong(100).as_i128(), Some(100));
    assert_eq!(DfdlValue::UnsignedInt(50).as_i128(), Some(50));
    assert_eq!(DfdlValue::UnsignedShort(20).as_i128(), Some(20));
    assert_eq!(DfdlValue::UnsignedByte(10).as_i128(), Some(10));
    // Integer-valued `Decimal` strings parse to `i128`, whereas `Boolean` returns `None`.
    assert_eq!(DfdlValue::Decimal("99".into()).as_i128(), Some(99));
    assert_eq!(DfdlValue::Boolean(true).as_i128(), None);

    // Effective Boolean Value (EBV) per XPath 2.0 §2.4.3:
    // Booleans pass through unchanged.
    assert!(DfdlValue::Boolean(true).effective_boolean_value());
    assert!(!DfdlValue::Boolean(false).effective_boolean_value());
    // Signed and unsigned integer types are truthy iff numerically non-zero.
    assert!(DfdlValue::Long(1).effective_boolean_value());
    assert!(!DfdlValue::Long(0).effective_boolean_value());
    assert!(DfdlValue::Short(1).effective_boolean_value());
    assert!(DfdlValue::Byte(1).effective_boolean_value());
    assert!(DfdlValue::UnsignedLong(1).effective_boolean_value());
    assert!(DfdlValue::UnsignedInt(1).effective_boolean_value());
    assert!(DfdlValue::UnsignedShort(1).effective_boolean_value());
    assert!(DfdlValue::UnsignedByte(1).effective_boolean_value());
    // IEEE floats/doubles are truthy iff non-zero and non-NaN.
    assert!(DfdlValue::Float(12.34).effective_boolean_value());
    assert!(!DfdlValue::Float(0.0).effective_boolean_value());
    assert!(DfdlValue::Double(56.78).effective_boolean_value());
    assert!(!DfdlValue::Double(0.0).effective_boolean_value());
    // Decimals are truthy iff any ASCII digit is non-zero; Strings iff length > 0.
    assert!(DfdlValue::Decimal("12".into()).effective_boolean_value());
    assert!(!DfdlValue::Decimal("0".into()).effective_boolean_value());
    assert!(DfdlValue::String("non-empty".into()).effective_boolean_value());
    assert!(!DfdlValue::String("".into()).effective_boolean_value());

    // `is_negative` checks `< 0` for signed scalars/decimals and always `false` for unsigned types.
    // Signed integers: negative iff strictly less than 0.
    assert!(DfdlValue::Int(-5).is_negative());
    assert!(!DfdlValue::Int(5).is_negative());
    assert!(DfdlValue::Long(-50).is_negative());
    assert!(DfdlValue::Short(-10).is_negative());
    assert!(DfdlValue::Byte(-1).is_negative());
    // Floating-point and Decimal variants with non-zero negative magnitude.
    assert!(DfdlValue::Float(-12.34).is_negative());
    assert!(DfdlValue::Double(-56.78).is_negative());
    assert!(DfdlValue::Decimal("-123".into()).is_negative());
    // Unsigned variants are never negative.
    assert!(!DfdlValue::UnsignedLong(10).is_negative());

    // `Display` formatting across signed/unsigned integers, boolean, and ISO calendar variants.
    assert_eq!(alloc::format!("{}", DfdlValue::Short(10)), "10");
    assert_eq!(alloc::format!("{}", DfdlValue::Byte(2)), "2");
    assert_eq!(alloc::format!("{}", DfdlValue::UnsignedLong(99)), "99");
    assert_eq!(alloc::format!("{}", DfdlValue::UnsignedInt(88)), "88");
    assert_eq!(alloc::format!("{}", DfdlValue::UnsignedShort(77)), "77");
    assert_eq!(alloc::format!("{}", DfdlValue::UnsignedByte(66)), "66");
    assert_eq!(alloc::format!("{}", DfdlValue::Boolean(true)), "true");
    // Calendar variants preserve their canonical ISO lexical strings verbatim.
    assert_eq!(
        alloc::format!("{}", DfdlValue::Date("2026-01-01".into())),
        "2026-01-01"
    );
    assert_eq!(
        alloc::format!("{}", DfdlValue::Time("12:00:00".into())),
        "12:00:00"
    );
    assert_eq!(
        alloc::format!("{}", DfdlValue::DateTime("2026-01-01T12:00:00".into())),
        "2026-01-01T12:00:00"
    );

    // Decimal EBV scans digits rather than truncating to integer, so `"0.01"` is truthy and `"0.00"` is falsy.
    assert!(DfdlValue::Decimal("0.01".into()).effective_boolean_value());
    assert!(!DfdlValue::Decimal("0.00".into()).effective_boolean_value());
    // `Integer` accepts negative whole numbers (backed by `DfdlValue::Decimal`) and rejects fractions (`"1.5"`).
    assert_eq!(
        DfdlSimpleType::Integer
            .coerce_value(&DfdlValue::String("-42".into()))
            .unwrap(),
        DfdlValue::Decimal("-42".into())
    );
    assert!(DfdlSimpleType::Integer
        .coerce_value(&DfdlValue::String("1.5".into()))
        .is_none());
    // `NonNegativeInteger` rejects negative integers (`"-1"`).
    assert!(DfdlSimpleType::NonNegativeInteger
        .coerce_value(&DfdlValue::String("-1".into()))
        .is_none());
}

/// Verifies Wave C4B conformance invariants: non-negativity of `Decimal("-0.0")`, strict
/// case-sensitive XSD 1.0 float/double special literals, canonical XPath 2.0 `F&O` scientific
/// `Display` formatting, and XSD 1.0 negative leap-year numbering.
///
/// In XML Schema 1.0 Part 2, year `0000` is absent, so astronomical year `0` maps to `-0001`
/// (making `-0001` a leap year and `-0004` a common year).
///
/// # Normative References
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
#[test]
fn test_wave_c4b_value_conformance() {
    // Negative-zero Decimal strings (`"-0.0"`, `"-000.00"`) have no non-zero digit and are not negative.
    assert!(!DfdlValue::Decimal("-0.0".into()).is_negative());
    assert!(!DfdlValue::Decimal("-000.00".into()).is_negative());
    // Any non-zero digit after `'-'` (`"-0.1"`) makes the decimal strictly negative.
    assert!(DfdlValue::Decimal("-0.1".into()).is_negative());

    // Reject lowercase/non-canonical XSD float/double specials (`"inf"`, `"infinity"`, `"nan"`, `"+INF"`).
    for bad in ["inf", "infinity", "nan", "+INF"] {
        assert!(DfdlSimpleType::Float
            .coerce_value(&DfdlValue::String(bad.into()))
            .is_none());
        assert!(DfdlSimpleType::Double
            .coerce_value(&DfdlValue::String(bad.into()))
            .is_none());
    }
    // Exact uppercase `"INF"` and `"NaN"` tokens must coerce cleanly to IEEE special values.
    assert!(DfdlSimpleType::Double
        .coerce_value(&DfdlValue::String("INF".into()))
        .is_some());
    assert!(DfdlSimpleType::Double
        .coerce_value(&DfdlValue::String("NaN".into()))
        .is_some());

    // XPath 2.0 canonical float formatting (`F&O §17.1.2`):
    // Magnitudes `>= 1e6` or `< 1e-6` use `M.0Eexp` (with explicit `.0` when mantissa is integer).
    assert_eq!(
        alloc::format!("{}", DfdlValue::Double(1_000_000.0)),
        "1.0E6"
    );
    assert_eq!(alloc::format!("{}", DfdlValue::Double(1e-7)), "1.0E-7");
    // Magnitudes inside `[1e-6, 1e6)` format as plain decimal without exponent or trailing `.0`.
    assert_eq!(alloc::format!("{}", DfdlValue::Double(1.0)), "1");

    // XSD 1.0 negative leap years: -0001 is leap, -0004 is not.
    // Because XSD 1.0 omits year `0000`, `-0001` corresponds to astronomical year `0` (divisible by 400).
    assert!(DfdlSimpleType::Date
        .coerce_value(&DfdlValue::String("-0001-02-29".into()))
        .is_some());
    // Conversely, `-0004` corresponds to astronomical year `-3` (not divisible by 4), so Feb 29 is invalid.
    assert!(DfdlSimpleType::Date
        .coerce_value(&DfdlValue::String("-0004-02-29".into()))
        .is_none());
}

/// Verifies direct coercion from `DfdlValue::Double` (`f64`) into `Decimal`, `Integer`,
/// `NonNegativeInteger`, and fixed-width signed/unsigned integer types.
///
/// Checks that:
/// - Finite doubles truncate toward zero before integer range checks (`127.9` -> `127`,
///   `-0.5` -> `0` fitting `UnsignedByte`).
/// - `Decimal` outputs plain decimal digits without scientific notation (`1_000_000.0` ->
///   `"1000000"`).
/// - Non-finite values (`NaN`) and negative values targeting `NonNegativeInteger` return `None`.
///
/// # Normative References
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
#[test]
fn test_wave_pu25_float_coercion() {
    // Finite Double within decimal precision formats without scientific notation.
    // Note: `Double(1_000_000.0)` coerces to `"1000000"` for `xs:decimal` (unlike `Display`'s `"1.0E6"`).
    assert_eq!(
        DfdlSimpleType::Decimal.coerce_value(&DfdlValue::Double(1_000_000.0)),
        Some(DfdlValue::Decimal("1000000".into()))
    );
    // Integer target truncates fractional part (`.9`) toward zero via `trunc_f64_no_std`.
    // Result is stored in `DfdlValue::Decimal` with integer lexical validation.
    assert_eq!(
        DfdlSimpleType::Integer.coerce_value(&DfdlValue::Double(1_000_000.9)),
        Some(DfdlValue::Decimal("1000000".into()))
    );
    // Truncation toward zero keeps `127.9` within `i8` (`[-128, 127]`) rather than rounding to 128.
    assert_eq!(
        DfdlSimpleType::Byte.coerce_value(&DfdlValue::Double(127.9)),
        Some(DfdlValue::Byte(127))
    );
    // Truncation of `-0.5` yields `0.0`, which satisfies `UnsignedByte` (`[0, 255]`).
    assert_eq!(
        DfdlSimpleType::UnsignedByte.coerce_value(&DfdlValue::Double(-0.5)),
        Some(DfdlValue::UnsignedByte(0))
    );
    // Non-finite `NaN` cannot be represented as `xs:decimal` and must return `None`.
    assert!(DfdlSimpleType::Decimal
        .coerce_value(&DfdlValue::Double(f64::NAN))
        .is_none());
    // Negative finite double (`-1.0`) truncates to `-1`, violating `xs:nonNegativeInteger` (`>= 0`).
    assert!(DfdlSimpleType::NonNegativeInteger
        .coerce_value(&DfdlValue::Double(-1.0))
        .is_none());
}

/// Verifies Wave 4 infoset conformance fixes: `xs:time` 24:00:00 normalization, BCE/year-0000
/// calendar rules, rejecting `'T'` in date/time, `try_effective_boolean_value` type errors,
/// `unsignedInt("-0")`, decimal `"-0"` canonicalization, and `f32` `1e-6` formatting.
#[test]
fn test_wave4_infoset_conformance_fixes() {
    use crate::iso_calendar::cal_to_utc_ms;

    // xs:time 24:00:00Z == 00:00:00Z on the same day.
    assert_eq!(
        cal_to_utc_ms(DfdlSimpleType::Time, "24:00:00Z"),
        cal_to_utc_ms(DfdlSimpleType::Time, "00:00:00Z")
    );
    // XSD 1.0 forbids year 0000 and places -0001-12-31 exactly 1 day before 0001-01-01.
    assert_eq!(cal_to_utc_ms(DfdlSimpleType::Date, "0000-01-01"), None);
    assert_eq!(cal_to_utc_ms(DfdlSimpleType::Date, "-0004-02-29"), None);
    assert!(cal_to_utc_ms(DfdlSimpleType::Date, "-0001-02-29").is_some());
    let d_bce = cal_to_utc_ms(DfdlSimpleType::Date, "-0001-12-31").unwrap();
    let d_ce = cal_to_utc_ms(DfdlSimpleType::Date, "0001-01-01").unwrap();
    assert_eq!(d_ce.saturating_sub(d_bce), 86_400_000);
    // Date/Time reject full dateTime strings containing 'T'.
    assert_eq!(
        cal_to_utc_ms(DfdlSimpleType::Date, "2020-01-01T00:00:00Z"),
        None
    );
    assert_eq!(
        cal_to_utc_ms(DfdlSimpleType::Time, "2020-01-01T00:00:00Z"),
        None
    );

    // EBV raises ExpressionError (FORG0006) on hexBinary and calendar types.
    assert!(DfdlValue::HexBinary(alloc::vec![])
        .try_effective_boolean_value()
        .is_err());
    assert!(DfdlValue::Date(CalendarDate::parse_or_raw("2020-01-01"))
        .try_effective_boolean_value()
        .is_err());
    assert!(DfdlValue::Time(CalendarTime::parse_or_raw("12:00:00"))
        .try_effective_boolean_value()
        .is_err());
    assert!(
        DfdlValue::DateTime(CalendarDateTime::parse_or_raw("2020-01-01T12:00:00"))
            .try_effective_boolean_value()
            .is_err()
    );

    // Unsigned "-0" and decimal "+01.200"/"-0.0" canonicalization.
    assert_eq!(
        DfdlSimpleType::UnsignedInt.coerce_value(&DfdlValue::String("-0".into())),
        Some(DfdlValue::UnsignedInt(0))
    );
    assert_eq!(
        DfdlSimpleType::NonNegativeInteger.coerce_value(&DfdlValue::Decimal("-0".into())),
        Some(DfdlValue::Decimal("0".into()))
    );
    assert_eq!(
        DfdlSimpleType::Decimal.coerce_value(&DfdlValue::String("-0.0".into())),
        Some(DfdlValue::Decimal("0".into()))
    );
    assert_eq!(
        DfdlSimpleType::Decimal.coerce_value(&DfdlValue::String("+1.5".into())),
        Some(DfdlValue::Decimal("1.5".into()))
    );

    // xs:float(1e-6_f32) must format as decimal "0.000001", not "1.0E-6".
    assert_eq!(alloc::format!("{}", DfdlValue::Float(1e-6_f32)), "0.000001");

    // AUD-020: consistent Decimal normalization & integral Decimal -> Integer coercion.
    assert_eq!(
        DfdlSimpleType::Decimal.coerce_value(&DfdlValue::Decimal("+12.0".into())),
        Some(DfdlValue::Decimal("12.0".into()))
    );
    assert_eq!(
        DfdlSimpleType::Decimal.coerce_value(&DfdlValue::Decimal("-0.0".into())),
        Some(DfdlValue::Decimal("0".into()))
    );
    assert_eq!(
        DfdlSimpleType::Integer.coerce_value(&DfdlValue::Decimal("12.0".into())),
        Some(DfdlValue::Decimal("12".into()))
    );
    assert_eq!(
        DfdlSimpleType::NonNegativeInteger.coerce_value(&DfdlValue::Decimal("-0.0".into())),
        Some(DfdlValue::Decimal("0".into()))
    );
    assert_eq!(
        DfdlSimpleType::Integer.coerce_value(&DfdlValue::Decimal("12.5".into())),
        None
    );
    assert_eq!(
        DfdlSimpleType::Integer.coerce_value(&DfdlValue::String("12.0".into())),
        None
    );
}

/// Verifies `P0-2` audit fixes: canonical `xs:integer` coercion from `xs:string`,
/// `Decimal` -> fixed-width integer coercion, `Decimal::as_i128`, and `is_negative()`.
#[test]
fn test_audit_p0_2_coercion_as_i128_and_is_negative() {
    // Canonical xs:integer strips '+' and collapses '-0'/'-00' to '0' (XSD 1.0 §3.3.13).
    assert_eq!(
        DfdlSimpleType::Integer.coerce_value(&DfdlValue::String("+12".into())),
        Some(DfdlValue::Decimal("12".into()))
    );
    assert_eq!(
        DfdlSimpleType::Integer.coerce_value(&DfdlValue::String("-0".into())),
        Some(DfdlValue::Decimal("0".into()))
    );
    assert_eq!(
        DfdlSimpleType::Integer.coerce_value(&DfdlValue::String("-00".into())),
        Some(DfdlValue::Decimal("0".into()))
    );

    // Fixed-width integer coercion from integral vs fractional/overflowing Decimals.
    assert_eq!(
        DfdlSimpleType::Int.coerce_value(&DfdlValue::Decimal("12.0".into())),
        Some(DfdlValue::Int(12))
    );
    assert_eq!(
        DfdlSimpleType::UnsignedInt.coerce_value(&DfdlValue::Decimal("-0.0".into())),
        Some(DfdlValue::UnsignedInt(0))
    );
    assert_eq!(
        DfdlSimpleType::Byte.coerce_value(&DfdlValue::Decimal("+127.00".into())),
        Some(DfdlValue::Byte(127))
    );
    assert_eq!(
        DfdlSimpleType::Int.coerce_value(&DfdlValue::Decimal("12.5".into())),
        None
    );
    assert_eq!(
        DfdlSimpleType::Byte.coerce_value(&DfdlValue::Decimal("128.0".into())),
        None
    );
    assert_eq!(
        DfdlSimpleType::UnsignedByte.coerce_value(&DfdlValue::Decimal("-1.0".into())),
        None
    );

    // Decimal::as_i128 handles integral decimals with zero fractional digits.
    assert_eq!(DfdlValue::Decimal("42.0".into()).as_i128(), Some(42));
    assert_eq!(DfdlValue::Decimal("-0.00".into()).as_i128(), Some(0));
    assert_eq!(DfdlValue::Decimal("42.5".into()).as_i128(), None);
    assert_eq!(DfdlValue::String("42.0".into()).as_i128(), None);

    // is_negative validates decimal syntax and checks mantissa only.
    assert!(!DfdlValue::String("-abc1".into()).is_negative());
    assert!(!DfdlValue::String("-0e1".into()).is_negative());
    assert!(!DfdlValue::Decimal("-0.0".into()).is_negative());
    assert!(DfdlValue::String("-1e-5".into()).is_negative());
    assert!(DfdlValue::Decimal("-0.01".into()).is_negative());
}

/// Verifies re-audit fixes `P3-1`, `P3-2`, and `P3-3`: strict `HexBinary` coercion,
/// `Raw` calendar validation on identity fast-paths, XSD leading-zero canonicalization,
/// standalone `is_valid_xsd_float_lexical`, and zero-alloc scientific float `Display`.
#[test]
fn test_reaudit_p3_coercion_float_validator_and_stack_display() {
    // P3-1: non-string scalars cannot coerce to xs:hexBinary.
    assert_eq!(
        DfdlSimpleType::HexBinary.coerce_value(&DfdlValue::Int(12)),
        None
    );
    assert_eq!(
        DfdlSimpleType::HexBinary.coerce_value(&DfdlValue::String("0A1B".into())),
        Some(DfdlValue::HexBinary(alloc::vec![0x0A, 0x1B]))
    );
    // P3-1: invalid Raw calendars are rejected on identity fast-paths.
    assert_eq!(
        DfdlSimpleType::Date.coerce_value(&DfdlValue::Date(CalendarDate::parse_or_raw("bad"))),
        None
    );
    assert_eq!(
        DfdlSimpleType::Time.coerce_value(&DfdlValue::Time(CalendarTime::parse_or_raw("99:00:00"))),
        None
    );
    assert_eq!(
        DfdlSimpleType::DateTime.coerce_value(&DfdlValue::DateTime(
            CalendarDateTime::parse_or_raw("0000-01-01T00:00:00")
        )),
        None
    );
    // P3-1: canonicalize superfluous leading zeros for integer/nonNegativeInteger/decimal.
    assert_eq!(
        DfdlSimpleType::Integer.coerce_value(&DfdlValue::String("007".into())),
        Some(DfdlValue::Decimal("7".into()))
    );
    assert_eq!(
        DfdlSimpleType::Integer.coerce_value(&DfdlValue::String("-007".into())),
        Some(DfdlValue::Decimal("-7".into()))
    );
    assert_eq!(
        DfdlSimpleType::Integer.coerce_value(&DfdlValue::String("+00".into())),
        Some(DfdlValue::Decimal("0".into()))
    );
    assert_eq!(
        DfdlSimpleType::NonNegativeInteger.coerce_value(&DfdlValue::String("+007".into())),
        Some(DfdlValue::Decimal("7".into()))
    );
    assert_eq!(
        DfdlSimpleType::NonNegativeInteger.coerce_value(&DfdlValue::String("-00".into())),
        Some(DfdlValue::Decimal("0".into()))
    );
    assert_eq!(
        DfdlSimpleType::Decimal.coerce_value(&DfdlValue::String("0012.50".into())),
        Some(DfdlValue::Decimal("12.50".into()))
    );
    assert_eq!(
        DfdlSimpleType::Decimal.coerce_value(&DfdlValue::String("000.5".into())),
        Some(DfdlValue::Decimal("0.5".into()))
    );
    assert_eq!(
        DfdlSimpleType::Decimal.coerce_value(&DfdlValue::String("+00".into())),
        Some(DfdlValue::Decimal("0".into()))
    );
    assert_eq!(
        DfdlSimpleType::Decimal.coerce_value(&DfdlValue::String("+12.0".into())),
        Some(DfdlValue::Decimal("12.0".into()))
    );

    // P3-2: standalone XSD 1.0 float/double lexical validator rejects malformed strings.
    for bad in [
        ".", "+", "-", "1e", "1e+", "1.2.3", "--1", "inf", "nan", "Infinity", "",
    ] {
        assert!(
            !is_valid_xsd_float_lexical(bad),
            "expected invalid float: {bad:?}"
        );
    }
    for good in ["INF", "-INF", "NaN", "1.5e-3", ".5", "1.", "0", "-42E+2"] {
        assert!(
            is_valid_xsd_float_lexical(good),
            "expected valid float: {good:?}"
        );
    }

    // P3-3: zero-alloc stack-buffered scientific Display formatting.
    assert_eq!(alloc::format!("{}", DfdlValue::Double(1e6)), "1.0E6");
    assert_eq!(alloc::format!("{}", DfdlValue::Double(-1e-7)), "-1.0E-7");
    assert_eq!(alloc::format!("{}", DfdlValue::Float(1e10_f32)), "1.0E10");
}
