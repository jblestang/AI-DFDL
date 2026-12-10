//! Unit tests for parser element coercion and stringAsXml validation.

use super::*;
use crate::infoset::{DfdlSimpleType, DfdlValue};
use crate::schema::ir::ResolvedProperties;

    #[test]
    fn test_validate_string_as_xml_valid() {
        let xml = "<p:root xmlns:p=\"urn:payload\"><field foo=\"bar\">hello &amp; world</field></p:root>";
        assert!(validate_string_as_xml(xml).is_ok());
    }

    #[test]
    fn test_validate_string_as_xml_unclosed_attr() {
        let xml = "<field foo=\"unclosed attr>invalid xml</field>";
        let res = validate_string_as_xml(xml);
        assert!(res.is_err());
        let err = alloc::format!("{}", res.unwrap_err());
        assert!(err.contains("XML parsing error"));
    }

    #[test]
    fn test_validate_string_as_xml_undeclared_entity() {
        let xml = "<p:root><field>&name;</field></p:root>";
        let res = validate_string_as_xml(xml);
        assert!(res.is_err());
        let err = alloc::format!("{}", res.unwrap_err());
        assert!(err.contains("Undeclared general entity \"name\""));
    }

    #[test]
    fn test_validate_string_as_xml_mismatched_tag() {
        let xml = "<root><field>value</wrong></root>";
        let res = validate_string_as_xml(xml);
        assert!(res.is_err());
        let err = alloc::format!("{}", res.unwrap_err());
        assert!(err.contains("Mismatched closing tag"));
    }

    /// Verifies value and simple type name mappings, coercion validations, and IVC conversions.
    #[test]
    fn test_ivc_coercion_and_type_names() {
        // 1. All DfdlValue and DfdlSimpleType variants formatting
        let vals = [
            DfdlValue::String("s".into()),
            DfdlValue::Int(1),
            DfdlValue::Long(2),
            DfdlValue::Short(3),
            DfdlValue::Byte(4),
            DfdlValue::UnsignedLong(5),
            DfdlValue::UnsignedInt(6),
            DfdlValue::UnsignedShort(7),
            DfdlValue::UnsignedByte(8),
            DfdlValue::Boolean(true),
            DfdlValue::Float(1.0),
            DfdlValue::Double(2.0),
            DfdlValue::HexBinary(alloc::vec![0xAA]),
            DfdlValue::DateTime("2026-10-08T00:00:00".into()),
            DfdlValue::Date("2026-10-08".into()),
            DfdlValue::Time("00:00:00".into()),
            DfdlValue::Decimal("12.34".into()),
        ];
        let types = [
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
        for v in &vals {
            assert!(!dfdl_value_type_name(v).is_empty());
        }
        for t in &types {
            assert!(!dfdl_simple_type_name(t).is_empty());
        }

        // 2. validate_expression_result_coercion compatibility & errors
        assert!(validate_expression_result_coercion(&DfdlValue::Int(1), &DfdlSimpleType::Int).is_ok());
        assert!(validate_expression_result_coercion(&DfdlValue::Int(1), &DfdlSimpleType::Long).is_ok());
        assert!(validate_expression_result_coercion(&DfdlValue::Short(1), &DfdlSimpleType::Int).is_ok());
        assert!(validate_expression_result_coercion(&DfdlValue::Byte(1), &DfdlSimpleType::Int).is_ok());
        assert!(validate_expression_result_coercion(&DfdlValue::Byte(1), &DfdlSimpleType::Short).is_ok());
        assert!(validate_expression_result_coercion(&DfdlValue::Double(1.0), &DfdlSimpleType::Decimal).is_err());
        assert!(validate_expression_result_coercion(&DfdlValue::Long(1), &DfdlSimpleType::Integer).is_ok());
        assert!(validate_expression_result_coercion(&DfdlValue::UnsignedInt(1), &DfdlSimpleType::NonNegativeInteger).is_ok());
        assert!(validate_expression_result_coercion(&DfdlValue::String("x".into()), &DfdlSimpleType::Int).is_err());

        // 3. coerce_and_validate_ivc_value conversions
        let mut props = ResolvedProperties::default();
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::Int(42), &DfdlSimpleType::Double, &props).unwrap(), DfdlValue::Double(42.0));
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::Int(0), &DfdlSimpleType::Boolean, &props).unwrap(), DfdlValue::Boolean(false));
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::Int(1), &DfdlSimpleType::Boolean, &props).unwrap(), DfdlValue::Boolean(true));
        assert!(coerce_and_validate_ivc_value(&DfdlValue::Int(5), &DfdlSimpleType::Boolean, &props).is_err());

        // Facet min_exclusive on Integer and non-negative enforcement on NonNegativeInteger
        props.facets.min_exclusive = Some("0".into());
        assert!(coerce_and_validate_ivc_value(&DfdlValue::Int(0), &DfdlSimpleType::Integer, &props).is_err());
        assert!(coerce_and_validate_ivc_value(&DfdlValue::Int(-1), &DfdlSimpleType::Integer, &props).is_err());

        props.facets.min_exclusive = None;
        props.facets.min_inclusive = Some("0".into());
        assert!(coerce_and_validate_ivc_value(&DfdlValue::Int(-5), &DfdlSimpleType::NonNegativeInteger, &props).is_err());
        assert!(coerce_and_validate_ivc_value(&DfdlValue::Long(-5), &DfdlSimpleType::NonNegativeInteger, &props).is_err());
        assert!(coerce_and_validate_ivc_value(&DfdlValue::Double(-5.0), &DfdlSimpleType::NonNegativeInteger, &props).is_err());

        // HexBinary from hex string
        props.facets.min_inclusive = None;
        let hex_coerced = coerce_and_validate_ivc_value(&DfdlValue::String("ABCD".into()), &DfdlSimpleType::HexBinary, &props).unwrap();
        assert_eq!(hex_coerced, DfdlValue::HexBinary(alloc::vec![0xAB, 0xCD]));
        assert!(coerce_and_validate_ivc_value(&DfdlValue::String("XYZ".into()), &DfdlSimpleType::HexBinary, &props).is_err());

        // Cross-float and string parsing
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::Float(1.5), &DfdlSimpleType::Double, &props).unwrap(), DfdlValue::Double(1.5));
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::Double(2.5), &DfdlSimpleType::Float, &props).unwrap(), DfdlValue::Float(2.5));
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("100".into()), &DfdlSimpleType::Int, &props).unwrap(), DfdlValue::Int(100));
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("200".into()), &DfdlSimpleType::Long, &props).unwrap(), DfdlValue::Long(200));
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("300".into()), &DfdlSimpleType::Short, &props).unwrap(), DfdlValue::Short(300));
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("50".into()), &DfdlSimpleType::Byte, &props).unwrap(), DfdlValue::Byte(50));
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("1000".into()), &DfdlSimpleType::UnsignedLong, &props).unwrap(), DfdlValue::UnsignedLong(1000));
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("2000".into()), &DfdlSimpleType::UnsignedInt, &props).unwrap(), DfdlValue::UnsignedInt(2000));
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("3000".into()), &DfdlSimpleType::UnsignedShort, &props).unwrap(), DfdlValue::UnsignedShort(3000));
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("150".into()), &DfdlSimpleType::UnsignedByte, &props).unwrap(), DfdlValue::UnsignedByte(150));

        // Decimal to Float and Double
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::Decimal("12.5".into()), &DfdlSimpleType::Float, &props).unwrap(), DfdlValue::Float(12.5));
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::Decimal("12.5".into()), &DfdlSimpleType::Double, &props).unwrap(), DfdlValue::Double(12.5));

        // Long and Int to Decimal
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::Long(123), &DfdlSimpleType::Decimal, &props).unwrap(), DfdlValue::Decimal("123".into()));
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::Int(456), &DfdlSimpleType::Decimal, &props).unwrap(), DfdlValue::Decimal("456".into()));

        // UnsignedLong negative rejection
        assert!(coerce_and_validate_ivc_value(&DfdlValue::String("-50".into()), &DfdlSimpleType::UnsignedLong, &props).is_err());

        // Double/Float to signed and unsigned integer IVC coercion
        assert_eq!(
            coerce_and_validate_ivc_value(&DfdlValue::Double(10.0), &DfdlSimpleType::Int, &props).unwrap(),
            DfdlValue::Int(10)
        );
        assert_eq!(
            coerce_and_validate_ivc_value(&DfdlValue::Float(7.5), &DfdlSimpleType::Short, &props).unwrap(),
            DfdlValue::Short(7)
        );
        assert_eq!(
            coerce_and_validate_ivc_value(
                &DfdlValue::Double(9_223_372_036_854_775_808.0),
                &DfdlSimpleType::UnsignedLong,
                &props
            )
            .unwrap(),
            DfdlValue::UnsignedLong(9_223_372_036_854_775_808)
        );
        assert!(coerce_and_validate_ivc_value(&DfdlValue::Double(-1.0), &DfdlSimpleType::UnsignedLong, &props).is_err());
        assert!(coerce_and_validate_ivc_value(&DfdlValue::Double(1.0e20), &DfdlSimpleType::UnsignedLong, &props).is_err());
        assert!(coerce_and_validate_ivc_value(&DfdlValue::Double(f64::NAN), &DfdlSimpleType::Int, &props).is_err());

        // P2-10: Strict lexical & incompatible-variant checks in coerce_and_validate_ivc_value
        assert!(coerce_and_validate_ivc_value(&DfdlValue::String("abc".into()), &DfdlSimpleType::Decimal, &props).is_err());
        assert!(coerce_and_validate_ivc_value(&DfdlValue::String("12e3".into()), &DfdlSimpleType::Decimal, &props).is_err());
        assert!(coerce_and_validate_ivc_value(&DfdlValue::String("--5".into()), &DfdlSimpleType::Integer, &props).is_err());
        assert!(coerce_and_validate_ivc_value(&DfdlValue::Double(f64::NAN), &DfdlSimpleType::Decimal, &props).is_err());
        assert!(coerce_and_validate_ivc_value(&DfdlValue::Boolean(true), &DfdlSimpleType::Int, &props).is_err());
        assert!(coerce_and_validate_ivc_value(&DfdlValue::Int(1), &DfdlSimpleType::Date, &props).is_err());
        assert_eq!(
            coerce_and_validate_ivc_value(
                &DfdlValue::HexBinary(alloc::vec![0xCA, 0xFE]),
                &DfdlSimpleType::String,
                &props
            )
            .unwrap(),
            DfdlValue::String("CAFE".into())
        );

        // Wave PU19 P1-12: strict XSD / XPath 2.0 coercion rules.
        // Boolean rejects "+1", "01", "-0", Decimal("1"); accepts 0/1 ints and "true"/"false"/"1"/"0".
        assert!(coerce_and_validate_ivc_value(&DfdlValue::String("+1".into()), &DfdlSimpleType::Boolean, &props).is_err());
        assert!(coerce_and_validate_ivc_value(&DfdlValue::String("01".into()), &DfdlSimpleType::Boolean, &props).is_err());
        assert!(coerce_and_validate_ivc_value(&DfdlValue::String("-0".into()), &DfdlSimpleType::Boolean, &props).is_err());
        assert!(coerce_and_validate_ivc_value(&DfdlValue::Decimal("1".into()), &DfdlSimpleType::Boolean, &props).is_err());
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("1".into()), &DfdlSimpleType::Boolean, &props).unwrap(), DfdlValue::Boolean(true));
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("false".into()), &DfdlSimpleType::Boolean, &props).unwrap(), DfdlValue::Boolean(false));

        // Decimal truncates toward zero to integer types.
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::Decimal("1.9".into()), &DfdlSimpleType::Int, &props).unwrap(), DfdlValue::Int(1));
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::Decimal("-1.9".into()), &DfdlSimpleType::Int, &props).unwrap(), DfdlValue::Int(-1));
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::Decimal("-0.9".into()), &DfdlSimpleType::UnsignedInt, &props).unwrap(), DfdlValue::UnsignedInt(0));
        assert!(coerce_and_validate_ivc_value(&DfdlValue::Decimal("-1.1".into()), &DfdlSimpleType::UnsignedInt, &props).is_err());

        // Strict String -> numeric & calendar checks.
        assert!(coerce_and_validate_ivc_value(&DfdlValue::String("$1,234".into()), &DfdlSimpleType::Int, &props).is_err());
        assert!(coerce_and_validate_ivc_value(&DfdlValue::String("0x10".into()), &DfdlSimpleType::Int, &props).is_err());
        assert!(coerce_and_validate_ivc_value(&DfdlValue::String("1.0".into()), &DfdlSimpleType::Int, &props).is_err());
        assert!(coerce_and_validate_ivc_value(&DfdlValue::String("Infinity".into()), &DfdlSimpleType::Double, &props).is_err());
        assert!(coerce_and_validate_ivc_value(&DfdlValue::String("inf".into()), &DfdlSimpleType::Float, &props).is_err());
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("INF".into()), &DfdlSimpleType::Double, &props).unwrap(), DfdlValue::Double(f64::INFINITY));
        assert!(coerce_and_validate_ivc_value(&DfdlValue::String("2025-99-99".into()), &DfdlSimpleType::Date, &props).is_err());
        assert!(coerce_and_validate_ivc_value(&DfdlValue::String("25:00:00".into()), &DfdlSimpleType::Time, &props).is_err());
        assert!(coerce_and_validate_ivc_value(&DfdlValue::String("2025-13-01T00:00:00".into()), &DfdlSimpleType::DateTime, &props).is_err());
        assert!(coerce_and_validate_ivc_value(&DfdlValue::String("2025-02-28".into()), &DfdlSimpleType::Date, &props).is_ok());

        // Wave PU25 P2-3: float truncation toward zero before integer range checks.
        assert_eq!(
            coerce_and_validate_ivc_value(&DfdlValue::Double(127.9), &DfdlSimpleType::Byte, &props).unwrap(),
            DfdlValue::Byte(127)
        );
        assert_eq!(
            coerce_and_validate_ivc_value(&DfdlValue::Double(-0.5), &DfdlSimpleType::UnsignedByte, &props).unwrap(),
            DfdlValue::UnsignedByte(0)
        );
        assert!(coerce_and_validate_ivc_value(&DfdlValue::Double(-1.5), &DfdlSimpleType::UnsignedByte, &props).is_err());
    }
