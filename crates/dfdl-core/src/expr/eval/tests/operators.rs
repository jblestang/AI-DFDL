use super::*;

    /// Verifies binary arithmetic operations (add, sub, mul, idiv, mod) across numeric types.
    #[test]
    fn test_eval_arithmetic_combinations() {
        use crate::expr::ast::BinaryOp;

        // Additions
        assert_eq!(
            eval_add(DfdlValue::Int(5), DfdlValue::Int(10)).unwrap(),
            DfdlValue::Int(15)
        );
        assert_eq!(
            eval_add(DfdlValue::Long(5), DfdlValue::Long(10)).unwrap(),
            DfdlValue::Long(15)
        );
        assert_eq!(
            eval_add(DfdlValue::Int(5), DfdlValue::Long(10)).unwrap(),
            DfdlValue::Long(15)
        );
        assert_eq!(
            eval_add(DfdlValue::Long(10), DfdlValue::Int(5)).unwrap(),
            DfdlValue::Long(15)
        );
        assert_eq!(
            eval_add(DfdlValue::Float(1.0), DfdlValue::Float(2.5)).unwrap(),
            DfdlValue::Float(3.5)
        );
        assert_eq!(
            eval_add(DfdlValue::Double(1.0), DfdlValue::Double(2.5)).unwrap(),
            DfdlValue::Double(3.5)
        );
        assert_eq!(
            eval_add(DfdlValue::Long(5), DfdlValue::Double(2.5)).unwrap(),
            DfdlValue::Double(7.5)
        );
        assert_eq!(
            eval_add(DfdlValue::Double(2.5), DfdlValue::Long(5)).unwrap(),
            DfdlValue::Double(7.5)
        );
        assert_eq!(
            eval_add(DfdlValue::Long(5), DfdlValue::Float(2.5)).unwrap(),
            DfdlValue::Float(7.5)
        );
        assert_eq!(
            eval_add(DfdlValue::Float(2.5), DfdlValue::Long(5)).unwrap(),
            DfdlValue::Float(7.5)
        );
        assert_eq!(
            eval_add(
                DfdlValue::Decimal(String::from("10.5")),
                DfdlValue::Decimal(String::from("5.25"))
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("15.75"))
        );
        assert_eq!(
            eval_add(DfdlValue::Decimal(String::from("10.5")), DfdlValue::Long(5)).unwrap(),
            DfdlValue::Decimal(String::from("15.5"))
        );
        assert_eq!(
            eval_add(DfdlValue::Long(5), DfdlValue::Decimal(String::from("10.5"))).unwrap(),
            DfdlValue::Decimal(String::from("15.5"))
        );
        assert_eq!(
            eval_add(
                DfdlValue::Decimal(String::from("10.5")),
                DfdlValue::Double(2.0)
            )
            .unwrap(),
            DfdlValue::Double(12.5)
        );
        assert_eq!(
            eval_add(
                DfdlValue::Decimal(String::from("10.5")),
                DfdlValue::Float(2.0)
            )
            .unwrap(),
            DfdlValue::Float(12.5)
        );
        assert_eq!(
            eval_add(
                DfdlValue::Double(2.0),
                DfdlValue::Decimal(String::from("10.5"))
            )
            .unwrap(),
            DfdlValue::Double(12.5)
        );
        assert_eq!(
            eval_add(
                DfdlValue::Float(2.0),
                DfdlValue::Decimal(String::from("10.5"))
            )
            .unwrap(),
            DfdlValue::Float(12.5)
        );
        assert!(eval_add(DfdlValue::Int(i32::MAX), DfdlValue::Int(1)).is_err());
        assert!(eval_add(DfdlValue::Long(i64::MAX), DfdlValue::Long(1)).is_err());
        assert!(eval_add(DfdlValue::Int(i32::MAX), DfdlValue::Long(i64::MAX)).is_err());
        assert!(eval_add(DfdlValue::String(String::from("a")), DfdlValue::Int(1)).is_err());

        // Arithmetic via eval_binary which performs coerce_numeric on Short/Byte/Unsigned*
        assert_eq!(
            eval_binary(BinaryOp::Add, DfdlValue::Short(5), DfdlValue::Short(10)).unwrap(),
            DfdlValue::Long(15)
        );
        assert_eq!(
            eval_binary(BinaryOp::Add, DfdlValue::Byte(5), DfdlValue::Byte(10)).unwrap(),
            DfdlValue::Long(15)
        );
        assert_eq!(
            eval_binary(
                BinaryOp::Add,
                DfdlValue::UnsignedLong(5),
                DfdlValue::UnsignedLong(10)
            )
            .unwrap(),
            DfdlValue::Long(15)
        );
        assert_eq!(
            eval_binary(
                BinaryOp::Add,
                DfdlValue::UnsignedInt(5),
                DfdlValue::UnsignedInt(10)
            )
            .unwrap(),
            DfdlValue::Long(15)
        );
        assert_eq!(
            eval_binary(
                BinaryOp::Add,
                DfdlValue::UnsignedShort(5),
                DfdlValue::UnsignedShort(10)
            )
            .unwrap(),
            DfdlValue::Long(15)
        );
        assert_eq!(
            eval_binary(
                BinaryOp::Add,
                DfdlValue::UnsignedByte(5),
                DfdlValue::UnsignedByte(10)
            )
            .unwrap(),
            DfdlValue::Long(15)
        );

        // Subtractions
        assert_eq!(
            eval_sub(DfdlValue::Int(10), DfdlValue::Int(5)).unwrap(),
            DfdlValue::Int(5)
        );
        assert_eq!(
            eval_sub(DfdlValue::Long(10), DfdlValue::Long(5)).unwrap(),
            DfdlValue::Long(5)
        );
        assert_eq!(
            eval_sub(DfdlValue::Int(10), DfdlValue::Long(5)).unwrap(),
            DfdlValue::Long(5)
        );
        assert_eq!(
            eval_sub(DfdlValue::Long(10), DfdlValue::Int(5)).unwrap(),
            DfdlValue::Long(5)
        );
        assert_eq!(
            eval_sub(DfdlValue::Float(5.0), DfdlValue::Float(2.5)).unwrap(),
            DfdlValue::Float(2.5)
        );
        assert_eq!(
            eval_sub(DfdlValue::Double(5.0), DfdlValue::Double(2.5)).unwrap(),
            DfdlValue::Double(2.5)
        );
        assert_eq!(
            eval_sub(DfdlValue::Long(5), DfdlValue::Double(2.5)).unwrap(),
            DfdlValue::Double(2.5)
        );
        assert_eq!(
            eval_sub(DfdlValue::Double(5.0), DfdlValue::Long(2)).unwrap(),
            DfdlValue::Double(3.0)
        );
        assert_eq!(
            eval_sub(DfdlValue::Long(5), DfdlValue::Float(2.5)).unwrap(),
            DfdlValue::Float(2.5)
        );
        assert_eq!(
            eval_sub(DfdlValue::Float(5.0), DfdlValue::Long(2)).unwrap(),
            DfdlValue::Float(3.0)
        );
        assert_eq!(
            eval_sub(
                DfdlValue::Decimal(String::from("10.5")),
                DfdlValue::Decimal(String::from("5.25"))
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("5.25"))
        );
        assert_eq!(
            eval_sub(DfdlValue::Decimal(String::from("10.5")), DfdlValue::Long(5)).unwrap(),
            DfdlValue::Decimal(String::from("5.5"))
        );
        assert_eq!(
            eval_sub(DfdlValue::Long(10), DfdlValue::Decimal(String::from("5.5"))).unwrap(),
            DfdlValue::Decimal(String::from("4.5"))
        );
        assert_eq!(
            eval_sub(
                DfdlValue::Decimal(String::from("10.5")),
                DfdlValue::Double(2.0)
            )
            .unwrap(),
            DfdlValue::Double(8.5)
        );
        assert_eq!(
            eval_sub(
                DfdlValue::Decimal(String::from("10.5")),
                DfdlValue::Float(2.0)
            )
            .unwrap(),
            DfdlValue::Float(8.5)
        );
        assert_eq!(
            eval_sub(
                DfdlValue::Double(10.5),
                DfdlValue::Decimal(String::from("2.0"))
            )
            .unwrap(),
            DfdlValue::Double(8.5)
        );
        assert_eq!(
            eval_sub(
                DfdlValue::Float(10.5),
                DfdlValue::Decimal(String::from("2.0"))
            )
            .unwrap(),
            DfdlValue::Float(8.5)
        );
        assert!(eval_sub(DfdlValue::Int(i32::MIN), DfdlValue::Int(1)).is_err());
        assert!(eval_sub(DfdlValue::Long(i64::MIN), DfdlValue::Long(1)).is_err());
        assert!(eval_sub(DfdlValue::String(String::from("a")), DfdlValue::Int(1)).is_err());

        // Multiplications
        assert_eq!(
            eval_mul(DfdlValue::Int(5), DfdlValue::Int(3)).unwrap(),
            DfdlValue::Int(15)
        );
        assert_eq!(
            eval_mul(DfdlValue::Long(5), DfdlValue::Long(3)).unwrap(),
            DfdlValue::Long(15)
        );
        assert_eq!(
            eval_mul(DfdlValue::Int(5), DfdlValue::Long(3)).unwrap(),
            DfdlValue::Long(15)
        );
        assert_eq!(
            eval_mul(DfdlValue::Long(5), DfdlValue::Int(3)).unwrap(),
            DfdlValue::Long(15)
        );
        assert_eq!(
            eval_mul(DfdlValue::Float(2.0), DfdlValue::Float(3.0)).unwrap(),
            DfdlValue::Float(6.0)
        );
        assert_eq!(
            eval_mul(DfdlValue::Double(2.0), DfdlValue::Double(3.0)).unwrap(),
            DfdlValue::Double(6.0)
        );
        assert_eq!(
            eval_mul(DfdlValue::Long(2), DfdlValue::Double(3.0)).unwrap(),
            DfdlValue::Double(6.0)
        );
        assert_eq!(
            eval_mul(DfdlValue::Double(2.0), DfdlValue::Long(3)).unwrap(),
            DfdlValue::Double(6.0)
        );
        assert_eq!(
            eval_mul(DfdlValue::Long(2), DfdlValue::Float(3.0)).unwrap(),
            DfdlValue::Float(6.0)
        );
        assert_eq!(
            eval_mul(DfdlValue::Float(2.0), DfdlValue::Long(3)).unwrap(),
            DfdlValue::Float(6.0)
        );
        assert_eq!(
            eval_mul(
                DfdlValue::Decimal(String::from("2.5")),
                DfdlValue::Decimal(String::from("3.0"))
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("7.5"))
        );
        assert_eq!(
            eval_mul(DfdlValue::Decimal(String::from("2.5")), DfdlValue::Long(3)).unwrap(),
            DfdlValue::Decimal(String::from("7.5"))
        );
        assert_eq!(
            eval_mul(DfdlValue::Long(3), DfdlValue::Decimal(String::from("2.5"))).unwrap(),
            DfdlValue::Decimal(String::from("7.5"))
        );
        assert_eq!(
            eval_mul(
                DfdlValue::Decimal(String::from("2.5")),
                DfdlValue::Double(3.0)
            )
            .unwrap(),
            DfdlValue::Double(7.5)
        );
        assert_eq!(
            eval_mul(
                DfdlValue::Decimal(String::from("2.5")),
                DfdlValue::Float(3.0)
            )
            .unwrap(),
            DfdlValue::Float(7.5)
        );
        assert!(eval_mul(DfdlValue::Int(i32::MAX), DfdlValue::Int(2)).is_err());
        assert!(eval_mul(DfdlValue::Long(i64::MAX), DfdlValue::Long(2)).is_err());
        assert!(eval_mul(DfdlValue::Int(i32::MAX), DfdlValue::Long(i64::MAX)).is_err());
        assert!(eval_mul(DfdlValue::String(String::from("a")), DfdlValue::Int(1)).is_err());

        // Regular division (div)
        assert_eq!(
            eval_div(DfdlValue::Double(10.0), DfdlValue::Double(2.0)).unwrap(),
            DfdlValue::Double(5.0)
        );
        assert_eq!(
            eval_div(DfdlValue::Float(10.0), DfdlValue::Float(2.0)).unwrap(),
            DfdlValue::Float(5.0)
        );
        assert_eq!(
            eval_div(DfdlValue::Double(10.0), DfdlValue::Float(2.0)).unwrap(),
            DfdlValue::Double(5.0)
        );
        assert_eq!(
            eval_div(DfdlValue::Float(10.0), DfdlValue::Double(2.0)).unwrap(),
            DfdlValue::Double(5.0)
        );
        assert_eq!(
            eval_div(DfdlValue::Long(10), DfdlValue::Double(2.0)).unwrap(),
            DfdlValue::Double(5.0)
        );
        assert_eq!(
            eval_div(DfdlValue::Double(10.0), DfdlValue::Long(2)).unwrap(),
            DfdlValue::Double(5.0)
        );
        assert_eq!(
            eval_div(DfdlValue::Int(10), DfdlValue::Double(2.0)).unwrap(),
            DfdlValue::Double(5.0)
        );
        assert_eq!(
            eval_div(DfdlValue::Double(10.0), DfdlValue::Int(2)).unwrap(),
            DfdlValue::Double(5.0)
        );
        assert_eq!(
            eval_div(DfdlValue::Long(10), DfdlValue::Float(2.0)).unwrap(),
            DfdlValue::Float(5.0)
        );
        assert_eq!(
            eval_div(DfdlValue::Float(10.0), DfdlValue::Long(2)).unwrap(),
            DfdlValue::Float(5.0)
        );
        assert_eq!(
            eval_div(DfdlValue::Int(10), DfdlValue::Float(2.0)).unwrap(),
            DfdlValue::Float(5.0)
        );
        assert_eq!(
            eval_div(DfdlValue::Float(10.0), DfdlValue::Int(2)).unwrap(),
            DfdlValue::Float(5.0)
        );
        assert_eq!(
            eval_div(DfdlValue::Long(6), DfdlValue::Long(2)).unwrap(),
            DfdlValue::Decimal(String::from("3"))
        );
        assert_eq!(
            eval_div(DfdlValue::Long(5), DfdlValue::Long(2)).unwrap(),
            DfdlValue::Decimal(String::from("2.5"))
        );
        assert_eq!(
            eval_div(DfdlValue::Int(6), DfdlValue::Int(2)).unwrap(),
            DfdlValue::Decimal(String::from("3"))
        );
        assert_eq!(
            eval_div(DfdlValue::Int(5), DfdlValue::Int(2)).unwrap(),
            DfdlValue::Decimal(String::from("2.5"))
        );
        assert_eq!(
            eval_div(DfdlValue::Int(6), DfdlValue::Long(2)).unwrap(),
            DfdlValue::Decimal(String::from("3"))
        );
        assert_eq!(
            eval_div(DfdlValue::Int(5), DfdlValue::Long(2)).unwrap(),
            DfdlValue::Decimal(String::from("2.5"))
        );
        assert_eq!(
            eval_div(DfdlValue::Long(6), DfdlValue::Int(2)).unwrap(),
            DfdlValue::Decimal(String::from("3"))
        );
        assert_eq!(
            eval_div(DfdlValue::Long(5), DfdlValue::Int(2)).unwrap(),
            DfdlValue::Decimal(String::from("2.5"))
        );
        assert!(eval_div(DfdlValue::Long(10), DfdlValue::Long(0)).is_err());
        assert!(eval_div(DfdlValue::Int(10), DfdlValue::Int(0)).is_err());
        assert!(eval_div(DfdlValue::Int(10), DfdlValue::Long(0)).is_err());
        assert!(eval_div(DfdlValue::Long(10), DfdlValue::Int(0)).is_err());
        assert!(eval_div(DfdlValue::Decimal(String::from("10")), DfdlValue::Long(0)).is_err());
        assert!(eval_div(DfdlValue::Long(10), DfdlValue::Decimal(String::from("0"))).is_err());
        assert_eq!(
            eval_div(
                DfdlValue::Decimal(String::from("10")),
                DfdlValue::Double(2.0)
            )
            .unwrap(),
            DfdlValue::Double(5.0)
        );
        assert_eq!(
            eval_div(
                DfdlValue::Decimal(String::from("10")),
                DfdlValue::Float(2.0)
            )
            .unwrap(),
            DfdlValue::Float(5.0)
        );
        assert_eq!(
            eval_div(
                DfdlValue::Double(10.0),
                DfdlValue::Decimal(String::from("2"))
            )
            .unwrap(),
            DfdlValue::Double(5.0)
        );
        assert_eq!(
            eval_div(
                DfdlValue::Float(10.0),
                DfdlValue::Decimal(String::from("2"))
            )
            .unwrap(),
            DfdlValue::Float(5.0)
        );
        assert!(eval_div(DfdlValue::String(String::from("a")), DfdlValue::Int(1)).is_err());

        // Integer division (idiv)
        assert_eq!(
            eval_idiv(DfdlValue::Long(10), DfdlValue::Long(3)).unwrap(),
            DfdlValue::Long(3)
        );
        assert_eq!(
            eval_idiv(DfdlValue::Int(10), DfdlValue::Int(3)).unwrap(),
            DfdlValue::Int(3)
        );
        assert_eq!(
            eval_idiv(DfdlValue::Double(10.5), DfdlValue::Double(3.2)).unwrap(),
            DfdlValue::Long(3)
        );
        assert_eq!(
            eval_idiv(DfdlValue::Decimal(String::from("10.5")), DfdlValue::Long(3)).unwrap(),
            DfdlValue::Long(3)
        );
        assert_eq!(
            eval_idiv(DfdlValue::Long(10), DfdlValue::Decimal(String::from("3.0"))).unwrap(),
            DfdlValue::Long(3)
        );
        assert!(eval_idiv(DfdlValue::Double(f64::NAN), DfdlValue::Double(3.0)).is_err());
        assert!(eval_idiv(DfdlValue::Double(f64::INFINITY), DfdlValue::Double(3.0)).is_err());
        assert_eq!(
            eval_idiv(DfdlValue::Double(3.0), DfdlValue::Double(f64::INFINITY)).unwrap(),
            DfdlValue::Long(0)
        );
        assert!(eval_idiv(DfdlValue::Double(10.0), DfdlValue::Double(0.0)).is_err());
        assert!(eval_idiv(
            DfdlValue::Decimal(String::from("10.0")),
            DfdlValue::Decimal(String::from("0.0"))
        )
        .is_err());
        assert!(eval_idiv(DfdlValue::Long(10), DfdlValue::Long(0)).is_err());
        assert!(eval_idiv(DfdlValue::String(String::from("a")), DfdlValue::Int(1)).is_err());

        // Modulo (mod)
        assert_eq!(
            eval_mod(DfdlValue::Long(10), DfdlValue::Long(3)).unwrap(),
            DfdlValue::Long(1)
        );
        assert_eq!(
            eval_mod(DfdlValue::Int(10), DfdlValue::Int(3)).unwrap(),
            DfdlValue::Int(1)
        );
        assert_eq!(
            eval_mod(DfdlValue::Double(10.5), DfdlValue::Double(3.0)).unwrap(),
            DfdlValue::Double(1.5)
        );
        assert_eq!(
            eval_mod(DfdlValue::Float(10.5), DfdlValue::Float(3.0)).unwrap(),
            DfdlValue::Float(1.5)
        );
        assert_eq!(
            eval_mod(
                DfdlValue::Decimal(String::from("10.5")),
                DfdlValue::Decimal(String::from("3.0"))
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("1.5"))
        );
        assert!(matches!(
            eval_mod(DfdlValue::Double(10.5), DfdlValue::Double(0.0)),
            Ok(DfdlValue::Double(v)) if v.is_nan()
        ));
        assert!(matches!(
            eval_mod(DfdlValue::Float(10.5), DfdlValue::Float(0.0)),
            Ok(DfdlValue::Float(v)) if v.is_nan()
        ));
        assert!(eval_mod(
            DfdlValue::Decimal(String::from("10.5")),
            DfdlValue::Decimal(String::from("0.0"))
        )
        .is_err());
        assert!(eval_mod(DfdlValue::Long(10), DfdlValue::Long(0)).is_err());
        assert!(eval_mod(DfdlValue::String(String::from("a")), DfdlValue::Int(1)).is_err());
    }

    /// Verifies relational comparisons across scalar types (strings, decimals, booleans, floats).
    #[test]
    fn test_eval_relational_comparisons() {
        use crate::expr::ast::BinaryOp;

        // String ordering
        assert_eq!(
            eval_binary(
                BinaryOp::Lt,
                DfdlValue::String(String::from("apple")),
                DfdlValue::String(String::from("banana"))
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_binary(
                BinaryOp::Gt,
                DfdlValue::String(String::from("apple")),
                DfdlValue::String(String::from("banana"))
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );

        // Float comparisons
        assert_eq!(
            eval_binary(BinaryOp::Lt, DfdlValue::Float(1.0), DfdlValue::Float(2.0)).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_binary(BinaryOp::Le, DfdlValue::Float(2.0), DfdlValue::Float(2.0)).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_binary(BinaryOp::Gt, DfdlValue::Float(3.0), DfdlValue::Float(2.0)).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_binary(BinaryOp::Ge, DfdlValue::Float(2.0), DfdlValue::Float(2.0)).unwrap(),
            DfdlValue::Boolean(true)
        );

        // Double comparisons
        assert_eq!(
            eval_binary(BinaryOp::Lt, DfdlValue::Double(1.0), DfdlValue::Double(2.0)).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_binary(BinaryOp::Le, DfdlValue::Double(2.0), DfdlValue::Double(2.0)).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_binary(BinaryOp::Gt, DfdlValue::Double(3.0), DfdlValue::Double(2.0)).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_binary(BinaryOp::Ge, DfdlValue::Double(2.0), DfdlValue::Double(2.0)).unwrap(),
            DfdlValue::Boolean(true)
        );

        // Decimal comparisons
        assert_eq!(
            eval_binary(
                BinaryOp::Lt,
                DfdlValue::Decimal(String::from("1.5")),
                DfdlValue::Decimal(String::from("2.5"))
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_binary(
                BinaryOp::Gt,
                DfdlValue::Decimal(String::from("3.5")),
                DfdlValue::Decimal(String::from("2.5"))
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );

        // Boolean comparisons
        assert_eq!(
            eval_binary(
                BinaryOp::Lt,
                DfdlValue::Boolean(false),
                DfdlValue::Boolean(true)
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_binary(
                BinaryOp::Gt,
                DfdlValue::Boolean(true),
                DfdlValue::Boolean(false)
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
    }

    /// Verifies boolean test evaluation (`value_to_bool`) on all DfdlValue variants.
    #[test]
    fn test_eval_boolean_test_all_variants() {
        assert!(!value_to_bool(&DfdlValue::Boolean(false)));
        assert!(value_to_bool(&DfdlValue::Boolean(true)));
        assert!(!value_to_bool(&DfdlValue::Int(0)));
        assert!(value_to_bool(&DfdlValue::Int(42)));
        assert!(!value_to_bool(&DfdlValue::Long(0)));
        assert!(value_to_bool(&DfdlValue::Long(100)));
        assert!(!value_to_bool(&DfdlValue::Short(0)));
        assert!(value_to_bool(&DfdlValue::Short(5)));
        assert!(!value_to_bool(&DfdlValue::Byte(0)));
        assert!(value_to_bool(&DfdlValue::Byte(1)));
        assert!(!value_to_bool(&DfdlValue::UnsignedLong(0)));
        assert!(value_to_bool(&DfdlValue::UnsignedLong(5)));
        assert!(!value_to_bool(&DfdlValue::UnsignedInt(0)));
        assert!(value_to_bool(&DfdlValue::UnsignedInt(5)));
        assert!(!value_to_bool(&DfdlValue::UnsignedShort(0)));
        assert!(value_to_bool(&DfdlValue::UnsignedShort(5)));
        assert!(!value_to_bool(&DfdlValue::UnsignedByte(0)));
        assert!(value_to_bool(&DfdlValue::UnsignedByte(5)));
        assert!(!value_to_bool(&DfdlValue::Float(0.0)));
        assert!(!value_to_bool(&DfdlValue::Float(f32::NAN)));
        assert!(value_to_bool(&DfdlValue::Float(1.5)));
        assert!(!value_to_bool(&DfdlValue::Double(0.0)));
        assert!(!value_to_bool(&DfdlValue::Double(f64::NAN)));
        assert!(value_to_bool(&DfdlValue::Double(2.5)));
        assert!(!value_to_bool(&DfdlValue::String(String::new())));
        assert!(value_to_bool(&DfdlValue::String(String::from("true"))));
        assert!(value_to_bool(&DfdlValue::String(String::from("1"))));
        assert!(!value_to_bool(&DfdlValue::String(String::from("false"))));
    }

    /// Verifies date/time string extraction and conversion rules via extract_date_str.
    #[test]
    fn test_extract_date_str_all_branches() {
        // Direct matching variants
        assert_eq!(
            extract_date_str(&DfdlValue::Date(String::from("2026-10-07")), "Date").unwrap(),
            "2026-10-07"
        );
        assert_eq!(
            extract_date_str(
                &DfdlValue::DateTime(String::from("2026-10-07T12:00:00")),
                "DateTime"
            )
            .unwrap(),
            "2026-10-07T12:00:00"
        );
        assert_eq!(
            extract_date_str(&DfdlValue::Time(String::from("12:00:00")), "Time").unwrap(),
            "12:00:00"
        );

        // String inputs rejected (schema-typed calendar nodes coerce only at unparse path resolution)
        assert!(extract_date_str(&DfdlValue::String(String::from("2026-10-07")), "Date").is_err());
        assert!(extract_date_str(&DfdlValue::String(String::from("12:00:00")), "Time").is_err());
        assert!(extract_date_str(
            &DfdlValue::String(String::from("2026-10-07T12:00:00")),
            "DateTime"
        )
        .is_err());

        // Errors: Date cannot be converted to Time / DateTime
        assert!(extract_date_str(&DfdlValue::Date(String::from("2026-10-07")), "Time").is_err());
        assert!(extract_date_str(
            &DfdlValue::DateTime(String::from("2026-10-07T12:00:00")),
            "Date"
        )
        .is_err());
        assert!(extract_date_str(&DfdlValue::Time(String::from("12:00:00")), "DateTime").is_err());

        // String mismatch errors
        assert!(extract_date_str(
            &DfdlValue::String(String::from("2026-10-07T12:00:00")),
            "Date"
        )
        .is_err());
        assert!(extract_date_str(&DfdlValue::String(String::from("12:00:00")), "Date").is_err());
        assert!(extract_date_str(&DfdlValue::String(String::from("2026-10-07")), "Time").is_err());
        assert!(
            extract_date_str(&DfdlValue::String(String::from("2026-10-07")), "DateTime").is_err()
        );
        assert!(
            extract_date_str(&DfdlValue::String(String::from("12:00:00")), "DateTime").is_err()
        );

        // Incompatible types
        assert!(extract_date_str(&DfdlValue::Int(42), "Date").is_err());
    }

    /// Verifies built-in constructor functions in eval_fn_call.
    #[test]
    fn test_eval_fn_call_constructors() {
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);
        let xs = |l: &str| QName::new(l, Some(String::from("xs")), None);
        let dfdl = |l: &str| QName::new(l, Some(String::from("dfdl")), None);

        assert_eq!(
            eval_fn_call(
                &xs("int"),
                &[DfdlValue::String(String::from("123"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Int(123)
        );
        assert_eq!(
            eval_fn_call(
                &xs("long"),
                &[DfdlValue::String(String::from("456"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Long(456)
        );
        assert_eq!(
            eval_fn_call(
                &xs("short"),
                &[DfdlValue::String(String::from("12"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Short(12)
        );
        assert_eq!(
            eval_fn_call(
                &xs("byte"),
                &[DfdlValue::String(String::from("7"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Byte(7)
        );
        assert_eq!(
            eval_fn_call(
                &xs("unsignedLong"),
                &[DfdlValue::String(String::from("100"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedLong(100)
        );
        assert_eq!(
            eval_fn_call(
                &xs("unsignedInt"),
                &[DfdlValue::String(String::from("50"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedInt(50)
        );
        assert_eq!(
            eval_fn_call(
                &xs("unsignedShort"),
                &[DfdlValue::String(String::from("25"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedShort(25)
        );
        assert_eq!(
            eval_fn_call(
                &xs("unsignedByte"),
                &[DfdlValue::String(String::from("10"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedByte(10)
        );
        assert_eq!(
            eval_fn_call(
                &xs("double"),
                &[DfdlValue::String(String::from("123.456"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Double(123.456)
        );
        assert_eq!(
            eval_fn_call(
                &xs("float"),
                &[DfdlValue::String(String::from("1.5"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Float(1.5)
        );
        assert_eq!(
            eval_fn_call(
                &xs("decimal"),
                &[DfdlValue::String(String::from("99.9"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("99.9"))
        );
        assert_eq!(
            eval_fn_call(
                &xs("boolean"),
                &[DfdlValue::String(String::from("true"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(
                &xs("boolean"),
                &[DfdlValue::String(String::from("false"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );
        assert_eq!(
            eval_fn_call(&QName::local("string"), &[DfdlValue::Int(42)], &ctx).unwrap(),
            DfdlValue::String(String::from("42"))
        );
        assert_eq!(
            eval_fn_call(
                &dfdl("hexBinary"),
                &[DfdlValue::String(String::from("ABCD"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::HexBinary(alloc::vec![0xAB, 0xCD])
        );
        assert_eq!(
            eval_fn_call(
                &xs("dateTime"),
                &[DfdlValue::String(String::from("2026-10-07T12:00:00"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::DateTime(String::from("2026-10-07T12:00:00"))
        );
        assert_eq!(
            eval_fn_call(
                &xs("date"),
                &[DfdlValue::String(String::from("2026-10-07"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Date(String::from("2026-10-07"))
        );
        assert_eq!(
            eval_fn_call(
                &xs("time"),
                &[DfdlValue::String(String::from("12:00:00"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Time(String::from("12:00:00"))
        );
    }

    /// Verifies built-in XPath/DFDL functions in eval_fn_call.
    #[test]
    fn test_eval_fn_call_builtins() {
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);

        // String functions
        let res_len = eval_fn_call(
            &QName::local("string-length"),
            &[DfdlValue::String(String::from("hello"))],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_len, DfdlValue::Long(5));

        let res_upper = eval_fn_call(
            &QName::local("upper-case"),
            &[DfdlValue::String(String::from("dfdl"))],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_upper, DfdlValue::String(String::from("DFDL")));

        let res_lower = eval_fn_call(
            &QName::local("lower-case"),
            &[DfdlValue::String(String::from("DFDL"))],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_lower, DfdlValue::String(String::from("dfdl")));

        let res_sub = eval_fn_call(
            &QName::local("substring"),
            &[
                DfdlValue::String(String::from("motorcycle")),
                DfdlValue::Long(3),
                DfdlValue::Long(5),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_sub, DfdlValue::String(String::from("torcy")));

        let res_sub_bef = eval_fn_call(
            &QName::local("substring-before"),
            &[
                DfdlValue::String(String::from("tattoo")),
                DfdlValue::String(String::from("atto")),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_sub_bef, DfdlValue::String(String::from("t")));

        let res_sub_aft = eval_fn_call(
            &QName::local("substring-after"),
            &[
                DfdlValue::String(String::from("tattoo")),
                DfdlValue::String(String::from("tat")),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_sub_aft, DfdlValue::String(String::from("too")));

        let res_cont = eval_fn_call(
            &QName::local("contains"),
            &[
                DfdlValue::String(String::from("banana")),
                DfdlValue::String(String::from("nan")),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_cont, DfdlValue::Boolean(true));

        let res_sw = eval_fn_call(
            &QName::local("starts-with"),
            &[
                DfdlValue::String(String::from("banana")),
                DfdlValue::String(String::from("ban")),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_sw, DfdlValue::Boolean(true));

        let res_ew = eval_fn_call(
            &QName::local("ends-with"),
            &[
                DfdlValue::String(String::from("banana")),
                DfdlValue::String(String::from("na")),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_ew, DfdlValue::Boolean(true));

        // Math functions
        assert_eq!(
            eval_fn_call(&QName::local("abs"), &[DfdlValue::Long(-42)], &ctx).unwrap(),
            DfdlValue::Long(42)
        );
        assert_eq!(
            eval_fn_call(&QName::local("ceiling"), &[DfdlValue::Double(3.2)], &ctx).unwrap(),
            DfdlValue::Double(4.0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("floor"), &[DfdlValue::Double(3.8)], &ctx).unwrap(),
            DfdlValue::Double(3.0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("round"), &[DfdlValue::Double(3.5)], &ctx).unwrap(),
            DfdlValue::Double(4.0)
        );

        // Logic & check functions: scalar string value exists (true); empty sequence is false.
        assert_eq!(
            eval_fn_call(
                &QName::local("exists"),
                &[DfdlValue::String(String::from("nonexistent"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(&QName::local("exists"), &[], &ctx).unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::Boolean(true)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::Boolean(false)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );

        // fn:matches is excluded from DFDL §23.5 and raises SchemaDefinition
        assert_eq!(
            eval_fn_call(
                &QName::local("matches"),
                &[
                    DfdlValue::String(String::from("abracadabra")),
                    DfdlValue::String(String::from("cadabra")),
                ],
                &ctx,
            )
            .unwrap_err()
            .kind,
            DFDLErrorKind::SchemaDefinition
        );

        // Entity encoding and decoding
        let dfdl = |l: &str| QName::new(l, Some(String::from("dfdl")), None);
        let res_enc = eval_fn_call(
            &dfdl("encodeDFDLEntities"),
            &[DfdlValue::String(String::from("hello%world"))],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_enc, DfdlValue::String(String::from("hello%%world")));

        let res_dec = eval_fn_call(
            &dfdl("decodeDFDLEntities"),
            &[DfdlValue::String(String::from("hello%%world"))],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_dec, DfdlValue::String(String::from("hello%world")));
    }

    /// Verifies value length calculation on infoset elements.
    #[test]
    fn test_calc_elem_value_length_recursive() {
        use crate::infoset::state::ElementState;
        use crate::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
        use crate::types::QName;

        let child1 = InfosetElement::simple(
            QName::local("child1"),
            ElementState::Value(DfdlValue::String(String::from("12345"))),
        );
        let child2 = InfosetElement::simple(
            QName::local("child2"),
            ElementState::Value(DfdlValue::Int(42)),
        );

        let mut parent = InfosetElement::complex(QName::local("parent"));
        parent.children.push(InfosetNode::Element(child1.clone()));
        parent.children.push(InfosetNode::Element(child2));

        let doc = InfosetDocument {
            root: Some(parent.clone()),
            total_nodes: 3,
        };

        let path = InfosetPath::root();
        let ctx = ExprContext::new(Some(&doc), &path, &[]);

        // Value length on child1
        let vl_child = calc_elem_value_length(&child1, None, &path, Some(&ctx));
        assert_eq!(vl_child, 5);

        // Value length on root parent element (sum of children: child1 (5) + child2 (4-byte int) = 9)
        let vl_parent = calc_elem_value_length(&parent, None, &path, Some(&ctx));
        assert_eq!(vl_parent, 9);
    }

    /// Verifies expression evaluation depth limits, variable lookups, and all if-then-else conditions.
    #[test]
    fn test_eval_expr_ast_all_variants_and_depth_limit() {
        let path = InfosetPath::root();
        let var_val = ("my_var", DfdlValue::Int(99));
        let vars = [var_val];
        let mut ctx = ExprContext::new(None, &path, &vars);

        // Depth limit exceeded error
        ctx.depth = MAX_EVAL_DEPTH;
        let depth_err = eval_expr(&ExprAst::Literal(DfdlValue::Int(1)), &mut ctx).unwrap_err();
        assert_eq!(depth_err.kind, DFDLErrorKind::ExpressionError);
        assert!(depth_err.message.as_str().contains("depth limit"));
        ctx.depth = 0;

        // Variable lookup success and failure
        let val_var = eval_expr(&ExprAst::Variable(QName::local("my_var")), &mut ctx).unwrap();
        assert_eq!(val_var, DfdlValue::Int(99));
        let err_var =
            eval_expr(&ExprAst::Variable(QName::local("unknown_var")), &mut ctx).unwrap_err();
        assert_eq!(err_var.kind, DFDLErrorKind::SchemaDefinition);

        // IfThenElse conditions across all scalar variants
        let then_lit = Box::new(ExprAst::Literal(DfdlValue::String(String::from("THEN"))));
        let else_lit = Box::new(ExprAst::Literal(DfdlValue::String(String::from("ELSE"))));

        let eval_cond = |cond_val: DfdlValue, c: &mut ExprContext| -> String {
            let ast = ExprAst::IfThenElse {
                cond: Box::new(ExprAst::Literal(cond_val)),
                then_expr: then_lit.clone(),
                else_expr: else_lit.clone(),
            };
            match eval_expr(&ast, c).unwrap() {
                DfdlValue::String(s) => s,
                _ => String::new(),
            }
        };

        assert_eq!(eval_cond(DfdlValue::Boolean(true), &mut ctx), "THEN");
        assert_eq!(eval_cond(DfdlValue::Boolean(false), &mut ctx), "ELSE");
        assert_eq!(eval_cond(DfdlValue::Int(1), &mut ctx), "THEN");
        assert_eq!(eval_cond(DfdlValue::Int(0), &mut ctx), "ELSE");
        assert_eq!(eval_cond(DfdlValue::Long(5), &mut ctx), "THEN");
        assert_eq!(eval_cond(DfdlValue::Long(0), &mut ctx), "ELSE");
        assert_eq!(eval_cond(DfdlValue::Short(2), &mut ctx), "THEN");
        assert_eq!(eval_cond(DfdlValue::Short(0), &mut ctx), "ELSE");
        assert_eq!(eval_cond(DfdlValue::Byte(3), &mut ctx), "THEN");
        assert_eq!(eval_cond(DfdlValue::Byte(0), &mut ctx), "ELSE");
        assert_eq!(eval_cond(DfdlValue::UnsignedLong(10), &mut ctx), "THEN");
        assert_eq!(eval_cond(DfdlValue::UnsignedLong(0), &mut ctx), "ELSE");
        assert_eq!(eval_cond(DfdlValue::UnsignedInt(10), &mut ctx), "THEN");
        assert_eq!(eval_cond(DfdlValue::UnsignedInt(0), &mut ctx), "ELSE");
        assert_eq!(eval_cond(DfdlValue::UnsignedShort(10), &mut ctx), "THEN");
        assert_eq!(eval_cond(DfdlValue::UnsignedShort(0), &mut ctx), "ELSE");
        assert_eq!(eval_cond(DfdlValue::UnsignedByte(10), &mut ctx), "THEN");
        assert_eq!(eval_cond(DfdlValue::UnsignedByte(0), &mut ctx), "ELSE");
        assert_eq!(eval_cond(DfdlValue::Float(1.5), &mut ctx), "THEN");
        assert_eq!(eval_cond(DfdlValue::Float(0.0), &mut ctx), "ELSE");
        assert_eq!(eval_cond(DfdlValue::Float(f32::NAN), &mut ctx), "ELSE");
        assert_eq!(eval_cond(DfdlValue::Double(2.5), &mut ctx), "THEN");
        assert_eq!(eval_cond(DfdlValue::Double(0.0), &mut ctx), "ELSE");
        assert_eq!(eval_cond(DfdlValue::Double(f64::NAN), &mut ctx), "ELSE");
        assert_eq!(
            eval_cond(DfdlValue::String(String::from("true")), &mut ctx),
            "THEN"
        );
        assert_eq!(
            eval_cond(DfdlValue::String(String::from("1")), &mut ctx),
            "THEN"
        );
        assert_eq!(
            eval_cond(DfdlValue::String(String::from("false")), &mut ctx),
            "THEN"
        );
        assert_eq!(
            eval_cond(DfdlValue::String(String::from("0")), &mut ctx),
            "THEN"
        );
        assert_eq!(
            eval_cond(DfdlValue::String(String::new()), &mut ctx),
            "ELSE"
        );
        assert_eq!(
            eval_cond(DfdlValue::String(String::from("nonempty")), &mut ctx),
            "THEN"
        );

        // Invalid condition type
        let bad_ast = ExprAst::IfThenElse {
            cond: Box::new(ExprAst::Literal(DfdlValue::HexBinary(alloc::vec![0xAA]))),
            then_expr: then_lit,
            else_expr: else_lit,
        };
        let err_bad = eval_expr(&bad_ast, &mut ctx).unwrap_err();
        assert_eq!(err_bad.kind, DFDLErrorKind::SchemaDefinition);
    }

    /// Verifies timezone-aware eq/lt/gt comparisons for xs:dateTime, xs:date, and xs:time.
    #[test]
    fn test_timezone_aware_calendar_comparisons() {
        let dt_a = DfdlValue::DateTime(String::from("2014-02-27T12:00:00+02:00"));
        let dt_b = DfdlValue::DateTime(String::from("2014-02-27T10:00:00+00:00"));
        let dt_c = DfdlValue::DateTime(String::from("2014-02-27T11:00:00Z"));
        assert!(eval_eq(&dt_a, &dt_b).unwrap());
        assert!(!eval_eq(&dt_a, &dt_c).unwrap());
        assert_eq!(
            eval_cmp("lt", dt_a.clone(), dt_c.clone(), |o| o.is_lt()).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_cmp("gt", dt_c, dt_b, |o| o.is_gt()).unwrap(),
            DfdlValue::Boolean(true)
        );

        let t_a = DfdlValue::Time(String::from("12:00:00+05:00"));
        let t_b = DfdlValue::Time(String::from("10:00:00+00:00"));
        assert_eq!(
            eval_cmp("lt", t_a, t_b, |o| o.is_lt()).unwrap(),
            DfdlValue::Boolean(true)
        );

        let d_a = DfdlValue::Date(String::from("2020-03-01+14:00"));
        let d_b = DfdlValue::Date(String::from("2020-02-29-10:00"));
        assert!(eval_eq(&d_a, &d_b).unwrap());
    }

    #[test]
    fn test_string_string_lexical_comparisons_not_numeric() {
        let s125 = DfdlValue::String(String::from("125"));
        let s4 = DfdlValue::String(String::from("4"));
        let s100 = DfdlValue::String(String::from("100"));
        let s2 = DfdlValue::String(String::from("2"));
        let s01 = DfdlValue::String(String::from("01"));
        let s1 = DfdlValue::String(String::from("1"));

        assert_eq!(
            eval_binary(BinaryOp::Gt, s125, s4).unwrap(),
            DfdlValue::Boolean(false)
        );
        assert_eq!(
            eval_binary(BinaryOp::Lt, s100, s2).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_binary(BinaryOp::Eq, s01, s1).unwrap(),
            DfdlValue::Boolean(false)
        );
    }

    #[test]
    fn test_wave2_unsigned_long_exact_decimal_and_int_div() {
        use crate::expr::ast::BinaryOp;

        // 1. unsignedLong values above i64::MAX must not wrap to negative
        let near_max = DfdlValue::UnsignedLong(u64::MAX - 5);
        let five = DfdlValue::UnsignedLong(5);
        let max_val = DfdlValue::UnsignedLong(u64::MAX);
        assert_eq!(eval_add(near_max.clone(), five.clone()).unwrap(), max_val);
        assert_eq!(
            eval_binary(BinaryOp::Sub, max_val.clone(), five).unwrap(),
            near_max
        );
        assert_eq!(
            eval_binary(BinaryOp::Gt, max_val, DfdlValue::UnsignedLong(1)).unwrap(),
            DfdlValue::Boolean(true)
        );

        // 2. xs:decimal arithmetic must remain exact decimal (no IEEE f64 drift)
        let d01 = DfdlValue::Decimal(String::from("0.1"));
        let d02 = DfdlValue::Decimal(String::from("0.2"));
        assert_eq!(
            eval_add(d01, d02).unwrap(),
            DfdlValue::Decimal(String::from("0.3"))
        );

        // 3. integer div integer returns xs:decimal per XPath 2.0 F&O §6.2.4
        assert_eq!(
            eval_div(DfdlValue::Int(5), DfdlValue::Int(2)).unwrap(),
            DfdlValue::Decimal(String::from("2.5"))
        );
        assert_eq!(
            eval_div(DfdlValue::Long(5), DfdlValue::Long(2)).unwrap(),
            DfdlValue::Decimal(String::from("2.5"))
        );
    }

    #[test]
    fn test_wave_pu41_exact_decimal_div_38_digit() {
        // P2-17: 38-digit numerator scaled by 10^18 in long division must not overflow u128.
        let big = DfdlValue::Decimal(String::from("99999999999999999999999999999999999999"));
        let three = DfdlValue::Decimal(String::from("3"));
        assert_eq!(
            eval_div(big, three).unwrap(),
            DfdlValue::Decimal(String::from("33333333333333333333333333333333333333"))
        );
    }

    #[test]
    fn test_wave_pu41_eval_expr_depth_no_leak_on_error() {
        use crate::expr::parse_expr;
        // P2-21: Repeated errors in nested subexpressions must not leak ctx.depth.
        let cur = InfosetPath::parse("/root");
        let mut ctx = ExprContext::new(None, &cur, &[]);
        let err_ast = parse_expr("(1 idiv 0) + 1").unwrap();
        for _ in 0..100 {
            assert!(eval_expr(&err_ast, &mut ctx).is_err());
        }
        let ok_ast = parse_expr("1 + 2").unwrap();
        assert_eq!(
            eval_expr(&ok_ast, &mut ctx).unwrap(),
            DfdlValue::Long(3)
        );
    }

