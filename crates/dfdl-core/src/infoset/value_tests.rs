#![allow(clippy::unwrap_used)]
    use super::*;
    use alloc::string::ToString;

    #[test]
    fn test_dfdl_value_types_and_display() {
        let val_int = DfdlValue::Int(42);
        assert_eq!(val_int.simple_type(), DfdlSimpleType::Int);
        assert_eq!(val_int.to_string(), "42");

        let val_hex = DfdlValue::HexBinary(Vec::from([0xDE, 0xAD, 0xBE, 0xEF]));
        assert_eq!(val_hex.simple_type(), DfdlSimpleType::HexBinary);
        assert_eq!(val_hex.to_string(), "DEADBEEF");

        assert_eq!(DfdlValue::Float(f32::INFINITY).to_string(), "INF");
        assert_eq!(DfdlValue::Float(f32::NEG_INFINITY).to_string(), "-INF");
        assert_eq!(DfdlValue::Float(f32::NAN).to_string(), "NaN");
        assert_eq!(DfdlValue::Double(f64::INFINITY).to_string(), "INF");
        assert_eq!(DfdlValue::Double(f64::NEG_INFINITY).to_string(), "-INF");
        assert_eq!(DfdlValue::Double(f64::NAN).to_string(), "NaN");
    }

    /// Verifies that [`DfdlSimpleType::is_numeric`] correctly classifies all 16 DFDL 1.0
    /// primitive types, distinguishing numeric types from strings, booleans, calendars, and binary.
    #[test]
    fn test_dfdl_simple_type_is_numeric() {
        // All numeric primitive types specified in DFDL 1.0 §5.1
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
        for t in numeric_types {
            assert!(t.is_numeric(), "Expected {:?} to be numeric", t);
            let def = t.default_primitive_value();
            if matches!(
                t,
                DfdlSimpleType::Integer | DfdlSimpleType::NonNegativeInteger
            ) {
                assert_eq!(def.simple_type(), DfdlSimpleType::Decimal);
            } else {
                assert_eq!(def.simple_type(), t);
            }
        }

        // Non-numeric primitive types (must never undergo number normalization or numeric padding)
        let non_numeric_types = [
            DfdlSimpleType::String,
            DfdlSimpleType::Boolean,
            DfdlSimpleType::HexBinary,
            DfdlSimpleType::DateTime,
            DfdlSimpleType::Date,
            DfdlSimpleType::Time,
        ];
        for t in non_numeric_types {
            assert!(!t.is_numeric(), "Expected {:?} to be non-numeric", t);
        }
    }

    /// Verifies default primitive values, type names, coercions, EBV, and is_negative across all types.
    #[test]
    fn test_dfdl_value_coercions_ebv_and_defaults() {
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

        for t in all_types {
            let def = t.default_primitive_value();
            assert_eq!(def.simple_type(), t);
            assert_eq!(t.name(), def.type_name());
            assert!(!t.name().is_empty());
        }

        // Coerce string to numeric and boolean types
        let str_val = DfdlValue::String("123".into());
        assert_eq!(DfdlSimpleType::Int.coerce_value(&str_val), Some(DfdlValue::Int(123)));
        assert_eq!(DfdlSimpleType::Long.coerce_value(&str_val), Some(DfdlValue::Long(123)));
        assert_eq!(DfdlSimpleType::Short.coerce_value(&str_val), Some(DfdlValue::Short(123)));
        assert_eq!(DfdlSimpleType::Byte.coerce_value(&str_val), Some(DfdlValue::Byte(123)));
        assert_eq!(DfdlSimpleType::UnsignedLong.coerce_value(&str_val), Some(DfdlValue::UnsignedLong(123)));
        assert_eq!(DfdlSimpleType::UnsignedInt.coerce_value(&str_val), Some(DfdlValue::UnsignedInt(123)));
        assert_eq!(DfdlSimpleType::UnsignedShort.coerce_value(&str_val), Some(DfdlValue::UnsignedShort(123)));
        assert_eq!(DfdlSimpleType::UnsignedByte.coerce_value(&str_val), Some(DfdlValue::UnsignedByte(123)));
        assert_eq!(DfdlSimpleType::Float.coerce_value(&str_val), Some(DfdlValue::Float(123.0)));
        assert_eq!(DfdlSimpleType::Double.coerce_value(&str_val), Some(DfdlValue::Double(123.0)));

        assert_eq!(DfdlSimpleType::Boolean.coerce_value(&DfdlValue::String("true".into())), Some(DfdlValue::Boolean(true)));
        assert_eq!(DfdlSimpleType::Boolean.coerce_value(&DfdlValue::String("0".into())), Some(DfdlValue::Boolean(false)));
        assert_eq!(DfdlSimpleType::Boolean.coerce_value(&DfdlValue::String("invalid".into())), None);

        // String coercion preserves whitespace; HexBinary decodes hex pairs; Decimal validates lexical syntax
        assert_eq!(
            DfdlSimpleType::String.coerce_value(&DfdlValue::Int(7)),
            Some(DfdlValue::String("7".into()))
        );
        assert_eq!(
            DfdlSimpleType::String.coerce_value(&DfdlValue::String("  keep  ".into())),
            Some(DfdlValue::String("  keep  ".into()))
        );
        assert_eq!(
            DfdlSimpleType::HexBinary.coerce_value(&DfdlValue::String("0aFF10".into())),
            Some(DfdlValue::HexBinary(alloc::vec![0x0A, 0xFF, 0x10]))
        );
        assert_eq!(
            DfdlSimpleType::HexBinary.coerce_value(&DfdlValue::String("ABC".into())),
            None
        );
        assert_eq!(
            DfdlSimpleType::HexBinary.coerce_value(&DfdlValue::String("ZZ".into())),
            None
        );
        assert_eq!(
            DfdlSimpleType::Decimal.coerce_value(&DfdlValue::String("-12.50".into())),
            Some(DfdlValue::Decimal("-12.50".into()))
        );
        assert_eq!(
            DfdlSimpleType::Decimal.coerce_value(&DfdlValue::String("1.2.3".into())),
            None
        );
        assert_eq!(
            DfdlSimpleType::Decimal.coerce_value(&DfdlValue::String("abc".into())),
            None
        );
        assert_eq!(
            DfdlSimpleType::Date.coerce_value(&DfdlValue::String("2024-02-29Z".into())),
            Some(DfdlValue::Date("2024-02-29Z".into()))
        );
        assert_eq!(
            DfdlSimpleType::Date.coerce_value(&DfdlValue::String("-0045-01-15-05:00".into())),
            Some(DfdlValue::Date("-0045-01-15-05:00".into()))
        );
        assert_eq!(
            DfdlSimpleType::Date.coerce_value(&DfdlValue::String("2025-02-29".into())),
            None
        );
        assert_eq!(
            DfdlSimpleType::Date.coerce_value(&DfdlValue::String("not-a-date".into())),
            None
        );
        assert_eq!(
            DfdlSimpleType::Time.coerce_value(&DfdlValue::String("23:59:59.125+14:00".into())),
            Some(DfdlValue::Time("23:59:59.125+14:00".into()))
        );
        assert_eq!(
            DfdlSimpleType::Time.coerce_value(&DfdlValue::String("24:00:00.000".into())),
            Some(DfdlValue::Time("24:00:00.000".into()))
        );
        assert_eq!(
            DfdlSimpleType::Time.coerce_value(&DfdlValue::String("24:00:00.1".into())),
            None
        );
        assert_eq!(
            DfdlSimpleType::Time.coerce_value(&DfdlValue::String("12:00:00+14:01".into())),
            None
        );
        assert_eq!(
            DfdlSimpleType::DateTime.coerce_value(&DfdlValue::String("2026-11-29T21:30:00Z".into())),
            Some(DfdlValue::DateTime("2026-11-29T21:30:00Z".into()))
        );
        assert_eq!(
            DfdlSimpleType::DateTime.coerce_value(&DfdlValue::String("2026-11-29 21:30:00".into())),
            None
        );

        // as_i128 across integer types
        assert_eq!(DfdlValue::Short(10).as_i128(), Some(10));
        assert_eq!(DfdlValue::Byte(5).as_i128(), Some(5));
        assert_eq!(DfdlValue::Long(100).as_i128(), Some(100));
        assert_eq!(DfdlValue::UnsignedLong(100).as_i128(), Some(100));
        assert_eq!(DfdlValue::UnsignedInt(50).as_i128(), Some(50));
        assert_eq!(DfdlValue::UnsignedShort(20).as_i128(), Some(20));
        assert_eq!(DfdlValue::UnsignedByte(10).as_i128(), Some(10));
        assert_eq!(DfdlValue::Decimal("99".into()).as_i128(), Some(99));
        assert_eq!(DfdlValue::Boolean(true).as_i128(), None);

        // effective_boolean_value
        assert!(DfdlValue::Boolean(true).effective_boolean_value());
        assert!(!DfdlValue::Boolean(false).effective_boolean_value());
        assert!(DfdlValue::Long(1).effective_boolean_value());
        assert!(!DfdlValue::Long(0).effective_boolean_value());
        assert!(DfdlValue::Short(1).effective_boolean_value());
        assert!(DfdlValue::Byte(1).effective_boolean_value());
        assert!(DfdlValue::UnsignedLong(1).effective_boolean_value());
        assert!(DfdlValue::UnsignedInt(1).effective_boolean_value());
        assert!(DfdlValue::UnsignedShort(1).effective_boolean_value());
        assert!(DfdlValue::UnsignedByte(1).effective_boolean_value());
        assert!(DfdlValue::Float(12.34).effective_boolean_value());
        assert!(!DfdlValue::Float(0.0).effective_boolean_value());
        assert!(DfdlValue::Double(56.78).effective_boolean_value());
        assert!(!DfdlValue::Double(0.0).effective_boolean_value());
        assert!(DfdlValue::Decimal("12".into()).effective_boolean_value());
        assert!(!DfdlValue::Decimal("0".into()).effective_boolean_value());
        assert!(DfdlValue::String("non-empty".into()).effective_boolean_value());
        assert!(!DfdlValue::String("".into()).effective_boolean_value());

        // is_negative
        assert!(DfdlValue::Int(-5).is_negative());
        assert!(!DfdlValue::Int(5).is_negative());
        assert!(DfdlValue::Long(-50).is_negative());
        assert!(DfdlValue::Short(-10).is_negative());
        assert!(DfdlValue::Byte(-1).is_negative());
        assert!(DfdlValue::Float(-12.34).is_negative());
        assert!(DfdlValue::Double(-56.78).is_negative());
        assert!(DfdlValue::Decimal("-123".into()).is_negative());
        assert!(!DfdlValue::UnsignedLong(10).is_negative());

        // Display formatting
        assert_eq!(alloc::format!("{}", DfdlValue::Short(10)), "10");
        assert_eq!(alloc::format!("{}", DfdlValue::Byte(2)), "2");
        assert_eq!(alloc::format!("{}", DfdlValue::UnsignedLong(99)), "99");
        assert_eq!(alloc::format!("{}", DfdlValue::UnsignedInt(88)), "88");
        assert_eq!(alloc::format!("{}", DfdlValue::UnsignedShort(77)), "77");
        assert_eq!(alloc::format!("{}", DfdlValue::UnsignedByte(66)), "66");
        assert_eq!(alloc::format!("{}", DfdlValue::Boolean(true)), "true");
        assert_eq!(alloc::format!("{}", DfdlValue::Date("2026-01-01".into())), "2026-01-01");
        assert_eq!(alloc::format!("{}", DfdlValue::Time("12:00:00".into())), "12:00:00");
        assert_eq!(alloc::format!("{}", DfdlValue::DateTime("2026-01-01T12:00:00".into())), "2026-01-01T12:00:00");

        // Wave C2: Integer/NonNegativeInteger lexical coercion & exact Decimal EBV
        assert!(DfdlValue::Decimal("0.01".into()).effective_boolean_value());
        assert!(!DfdlValue::Decimal("0.00".into()).effective_boolean_value());
        assert_eq!(
            DfdlSimpleType::Integer.coerce_value(&DfdlValue::String("-42".into())).unwrap(),
            DfdlValue::Decimal("-42".into())
        );
        assert!(DfdlSimpleType::Integer.coerce_value(&DfdlValue::String("1.5".into())).is_none());
        assert!(DfdlSimpleType::NonNegativeInteger.coerce_value(&DfdlValue::String("-1".into())).is_none());
    }

    /// Verifies Wave C4B P2-7: `Decimal("-0.0")` non-negativity, strict XSD float/double
    /// specials, canonical XPath 2.0 scientific Display, and XSD 1.0 negative leap years.
    #[test]
    fn test_wave_c4b_value_conformance() {
        assert!(!DfdlValue::Decimal("-0.0".into()).is_negative());
        assert!(!DfdlValue::Decimal("-000.00".into()).is_negative());
        assert!(DfdlValue::Decimal("-0.1".into()).is_negative());

        for bad in ["inf", "infinity", "nan", "+INF"] {
            assert!(DfdlSimpleType::Float.coerce_value(&DfdlValue::String(bad.into())).is_none());
            assert!(DfdlSimpleType::Double.coerce_value(&DfdlValue::String(bad.into())).is_none());
        }
        assert!(DfdlSimpleType::Double.coerce_value(&DfdlValue::String("INF".into())).is_some());
        assert!(DfdlSimpleType::Double.coerce_value(&DfdlValue::String("NaN".into())).is_some());

        assert_eq!(alloc::format!("{}", DfdlValue::Double(1_000_000.0)), "1.0E6");
        assert_eq!(alloc::format!("{}", DfdlValue::Double(1e-7)), "1.0E-7");
        assert_eq!(alloc::format!("{}", DfdlValue::Double(1.0)), "1");

        // XSD 1.0 negative leap years: -0001 is leap, -0004 is not.
        assert!(DfdlSimpleType::Date.coerce_value(&DfdlValue::String("-0001-02-29".into())).is_some());
        assert!(DfdlSimpleType::Date.coerce_value(&DfdlValue::String("-0004-02-29".into())).is_none());
    }

    #[test]
    fn test_wave_pu25_float_coercion() {
        assert_eq!(
            DfdlSimpleType::Decimal.coerce_value(&DfdlValue::Double(1_000_000.0)),
            Some(DfdlValue::Decimal("1000000".into()))
        );
        assert_eq!(
            DfdlSimpleType::Integer.coerce_value(&DfdlValue::Double(1_000_000.9)),
            Some(DfdlValue::Decimal("1000000".into()))
        );
        assert_eq!(
            DfdlSimpleType::Byte.coerce_value(&DfdlValue::Double(127.9)),
            Some(DfdlValue::Byte(127))
        );
        assert_eq!(
            DfdlSimpleType::UnsignedByte.coerce_value(&DfdlValue::Double(-0.5)),
            Some(DfdlValue::UnsignedByte(0))
        );
        assert!(DfdlSimpleType::Decimal.coerce_value(&DfdlValue::Double(f64::NAN)).is_none());
        assert!(DfdlSimpleType::NonNegativeInteger.coerce_value(&DfdlValue::Double(-1.0)).is_none());
    }
