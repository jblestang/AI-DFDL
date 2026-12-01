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
        assert!(validate_expression_result_coercion(&DfdlValue::Double(1.0), &DfdlSimpleType::Decimal).is_ok());
        assert!(validate_expression_result_coercion(&DfdlValue::String("x".into()), &DfdlSimpleType::Int).is_err());

        // 3. coerce_and_validate_ivc_value conversions
        let mut props = ResolvedProperties::default();
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::Int(42), &DfdlSimpleType::Double, &props).unwrap(), DfdlValue::Double(42.0));
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::Int(0), &DfdlSimpleType::Boolean, &props).unwrap(), DfdlValue::Boolean(false));
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::Int(1), &DfdlSimpleType::Boolean, &props).unwrap(), DfdlValue::Boolean(true));
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::Int(5), &DfdlSimpleType::Boolean, &props).unwrap(), DfdlValue::Int(5));

        // Facet min_exclusive and min_inclusive rejections
        props.facets.min_exclusive = Some("0".into());
        assert!(coerce_and_validate_ivc_value(&DfdlValue::Int(0), &DfdlSimpleType::Decimal, &props).is_err());
        assert!(coerce_and_validate_ivc_value(&DfdlValue::Int(-1), &DfdlSimpleType::Decimal, &props).is_err());

        props.facets.min_exclusive = None;
        props.facets.min_inclusive = Some("0".into());
        assert!(coerce_and_validate_ivc_value(&DfdlValue::Int(-5), &DfdlSimpleType::Decimal, &props).is_err());
        assert!(coerce_and_validate_ivc_value(&DfdlValue::Long(-5), &DfdlSimpleType::Decimal, &props).is_err());
        assert!(coerce_and_validate_ivc_value(&DfdlValue::Double(-5.0), &DfdlSimpleType::Decimal, &props).is_err());

        // HexBinary from hex string
        props.facets.min_inclusive = None;
        let hex_coerced = coerce_and_validate_ivc_value(&DfdlValue::String("ABCD".into()), &DfdlSimpleType::HexBinary, &props).unwrap();
        assert_eq!(hex_coerced, DfdlValue::HexBinary(alloc::vec![0xAB, 0xCD]));
        let hex_invalid = coerce_and_validate_ivc_value(&DfdlValue::String("XYZ".into()), &DfdlSimpleType::HexBinary, &props).unwrap();
        assert_eq!(hex_invalid, DfdlValue::String("XYZ".into()));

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
    }
