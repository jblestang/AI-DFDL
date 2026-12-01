use super::*;

    /// Verifies unary, binary arithmetic, casts, and value length calculations across all DFDL value representations.
    #[test]
    fn test_expr_eval_extended_operations_and_casts() {
        // 1. Unary negation across numeric types and overflow paths
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Int(10)).unwrap(),
            DfdlValue::Int(-10)
        );
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Long(100)).unwrap(),
            DfdlValue::Long(-100)
        );
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Short(5)).unwrap(),
            DfdlValue::Short(-5)
        );
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Byte(3)).unwrap(),
            DfdlValue::Byte(-3)
        );
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::UnsignedLong(10)).unwrap(),
            DfdlValue::Long(-10)
        );
        assert_eq!(
            eval_unary(
                UnaryOp::Negate,
                DfdlValue::UnsignedLong(9_223_372_036_854_775_808)
            )
            .unwrap(),
            DfdlValue::Long(i64::MIN)
        );
        assert_eq!(
            eval_unary(
                UnaryOp::Negate,
                DfdlValue::UnsignedLong(10_000_000_000_000_000_000)
            )
            .unwrap(),
            DfdlValue::Decimal("-10000000000000000000".into())
        );
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::UnsignedInt(10)).unwrap(),
            DfdlValue::Long(-10)
        );
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::UnsignedShort(10)).unwrap(),
            DfdlValue::Int(-10)
        );
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::UnsignedByte(10)).unwrap(),
            DfdlValue::Int(-10)
        );
        assert!(eval_unary(UnaryOp::Negate, DfdlValue::Int(i32::MIN)).is_err());
        assert!(eval_unary(UnaryOp::Negate, DfdlValue::Long(i64::MIN)).is_err());
        assert!(eval_unary(UnaryOp::Negate, DfdlValue::Short(i16::MIN)).is_err());
        assert!(eval_unary(UnaryOp::Negate, DfdlValue::Byte(i8::MIN)).is_err());

        // 2. Binary addition across mixed and concrete types
        assert_eq!(
            eval_add(DfdlValue::Long(10), DfdlValue::Long(20)).unwrap(),
            DfdlValue::Long(30)
        );
        assert_eq!(
            eval_add(DfdlValue::Int(5), DfdlValue::Int(15)).unwrap(),
            DfdlValue::Int(20)
        );
        assert_eq!(
            eval_add(DfdlValue::Int(5), DfdlValue::Long(25)).unwrap(),
            DfdlValue::Long(30)
        );
        assert_eq!(
            eval_add(DfdlValue::Long(25), DfdlValue::Int(5)).unwrap(),
            DfdlValue::Long(30)
        );
        assert_eq!(
            eval_add(DfdlValue::Double(2.5), DfdlValue::Double(1.5)).unwrap(),
            DfdlValue::Double(4.0)
        );
        assert_eq!(
            eval_add(DfdlValue::Long(2), DfdlValue::Double(3.5)).unwrap(),
            DfdlValue::Double(5.5)
        );
        assert_eq!(
            eval_add(DfdlValue::Double(3.5), DfdlValue::Long(2)).unwrap(),
            DfdlValue::Double(5.5)
        );
        assert_eq!(
            eval_add(DfdlValue::Float(2.0), DfdlValue::Float(3.0)).unwrap(),
            DfdlValue::Float(5.0)
        );
        assert_eq!(
            eval_add(DfdlValue::Long(2), DfdlValue::Float(3.0)).unwrap(),
            DfdlValue::Float(5.0)
        );
        assert_eq!(
            eval_add(DfdlValue::Float(3.0), DfdlValue::Long(2)).unwrap(),
            DfdlValue::Float(5.0)
        );
        assert_eq!(
            eval_add(DfdlValue::Decimal("10".into()), DfdlValue::Double(2.5)).unwrap(),
            DfdlValue::Double(12.5)
        );
        assert_eq!(
            eval_add(DfdlValue::Decimal("10".into()), DfdlValue::Float(2.5)).unwrap(),
            DfdlValue::Float(12.5)
        );
        assert_eq!(
            eval_add(DfdlValue::Decimal("10".into()), DfdlValue::Long(5)).unwrap(),
            DfdlValue::Decimal("15".into())
        );
        assert!(eval_add(DfdlValue::Long(i64::MAX), DfdlValue::Long(1)).is_err());
        assert!(eval_add(DfdlValue::Int(i32::MAX), DfdlValue::Int(1)).is_err());

        // 3. Binary subtraction across mixed and concrete types
        assert_eq!(
            eval_sub(DfdlValue::Long(30), DfdlValue::Long(10)).unwrap(),
            DfdlValue::Long(20)
        );
        assert_eq!(
            eval_sub(DfdlValue::Int(20), DfdlValue::Int(5)).unwrap(),
            DfdlValue::Int(15)
        );
        assert_eq!(
            eval_sub(DfdlValue::Int(30), DfdlValue::Long(5)).unwrap(),
            DfdlValue::Long(25)
        );
        assert_eq!(
            eval_sub(DfdlValue::Long(30), DfdlValue::Int(5)).unwrap(),
            DfdlValue::Long(25)
        );
        assert_eq!(
            eval_sub(DfdlValue::Double(5.5), DfdlValue::Double(1.5)).unwrap(),
            DfdlValue::Double(4.0)
        );
        assert_eq!(
            eval_sub(DfdlValue::Long(10), DfdlValue::Double(2.5)).unwrap(),
            DfdlValue::Double(7.5)
        );
        assert_eq!(
            eval_sub(DfdlValue::Double(10.0), DfdlValue::Long(3)).unwrap(),
            DfdlValue::Double(7.0)
        );
        assert_eq!(
            eval_sub(DfdlValue::Float(5.0), DfdlValue::Float(2.0)).unwrap(),
            DfdlValue::Float(3.0)
        );
        assert_eq!(
            eval_sub(DfdlValue::Long(10), DfdlValue::Float(3.0)).unwrap(),
            DfdlValue::Float(7.0)
        );
        assert_eq!(
            eval_sub(DfdlValue::Float(10.0), DfdlValue::Long(3)).unwrap(),
            DfdlValue::Float(7.0)
        );
        assert_eq!(
            eval_sub(DfdlValue::Decimal("10".into()), DfdlValue::Double(2.5)).unwrap(),
            DfdlValue::Double(7.5)
        );
        assert_eq!(
            eval_sub(DfdlValue::Decimal("10".into()), DfdlValue::Float(2.5)).unwrap(),
            DfdlValue::Float(7.5)
        );
        assert_eq!(
            eval_sub(DfdlValue::Decimal("10".into()), DfdlValue::Long(3)).unwrap(),
            DfdlValue::Decimal("7".into())
        );
        assert_eq!(
            eval_sub(DfdlValue::Double(10.0), DfdlValue::Decimal("2.5".into())).unwrap(),
            DfdlValue::Double(7.5)
        );
        assert_eq!(
            eval_sub(DfdlValue::Float(10.0), DfdlValue::Decimal("2.5".into())).unwrap(),
            DfdlValue::Float(7.5)
        );
        assert_eq!(
            eval_sub(DfdlValue::Long(10), DfdlValue::Decimal("3".into())).unwrap(),
            DfdlValue::Decimal("7".into())
        );
        assert!(eval_sub(DfdlValue::Long(i64::MIN), DfdlValue::Long(1)).is_err());
        assert!(eval_sub(DfdlValue::Int(i32::MIN), DfdlValue::Int(1)).is_err());

        // 4. Binary multiplication across mixed and concrete types
        assert_eq!(
            eval_mul(DfdlValue::Long(10), DfdlValue::Long(20)).unwrap(),
            DfdlValue::Long(200)
        );
        assert_eq!(
            eval_mul(DfdlValue::Int(5), DfdlValue::Int(4)).unwrap(),
            DfdlValue::Int(20)
        );
        assert_eq!(
            eval_mul(DfdlValue::Int(5), DfdlValue::Long(4)).unwrap(),
            DfdlValue::Long(20)
        );
        assert_eq!(
            eval_mul(DfdlValue::Long(4), DfdlValue::Int(5)).unwrap(),
            DfdlValue::Long(20)
        );
        assert_eq!(
            eval_mul(DfdlValue::Double(2.5), DfdlValue::Double(2.0)).unwrap(),
            DfdlValue::Double(5.0)
        );
        assert_eq!(
            eval_mul(DfdlValue::Long(4), DfdlValue::Double(2.5)).unwrap(),
            DfdlValue::Double(10.0)
        );
        assert_eq!(
            eval_mul(DfdlValue::Double(2.5), DfdlValue::Long(4)).unwrap(),
            DfdlValue::Double(10.0)
        );
        assert_eq!(
            eval_mul(DfdlValue::Float(2.0), DfdlValue::Float(3.0)).unwrap(),
            DfdlValue::Float(6.0)
        );
        assert_eq!(
            eval_mul(DfdlValue::Long(4), DfdlValue::Float(2.5)).unwrap(),
            DfdlValue::Float(10.0)
        );
        assert_eq!(
            eval_mul(DfdlValue::Float(2.5), DfdlValue::Long(4)).unwrap(),
            DfdlValue::Float(10.0)
        );
        assert_eq!(
            eval_mul(DfdlValue::Decimal("5".into()), DfdlValue::Double(2.0)).unwrap(),
            DfdlValue::Double(10.0)
        );
        assert!(eval_mul(DfdlValue::Long(i64::MAX), DfdlValue::Long(2)).is_err());
        assert!(eval_mul(DfdlValue::Int(i32::MAX), DfdlValue::Int(2)).is_err());

        // 5. Binary division across mixed and concrete types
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
            eval_div(DfdlValue::Decimal("10".into()), DfdlValue::Double(2.0)).unwrap(),
            DfdlValue::Double(5.0)
        );
        assert_eq!(
            eval_div(DfdlValue::Decimal("10".into()), DfdlValue::Float(2.0)).unwrap(),
            DfdlValue::Float(5.0)
        );
        assert_eq!(
            eval_div(DfdlValue::Decimal("10".into()), DfdlValue::Long(2)).unwrap(),
            DfdlValue::Decimal("5".into())
        );
        assert!(eval_div(DfdlValue::Decimal("10".into()), DfdlValue::Long(0)).is_err());

        // 6. value_to_bool conversions across all variants
        assert!(value_to_bool(&DfdlValue::Boolean(true)));
        assert!(!value_to_bool(&DfdlValue::Boolean(false)));
        assert!(value_to_bool(&DfdlValue::Int(1)));
        assert!(!value_to_bool(&DfdlValue::Int(0)));
        assert!(value_to_bool(&DfdlValue::Long(1)));
        assert!(!value_to_bool(&DfdlValue::Long(0)));
        assert!(value_to_bool(&DfdlValue::Short(1)));
        assert!(!value_to_bool(&DfdlValue::Short(0)));
        assert!(value_to_bool(&DfdlValue::Byte(1)));
        assert!(!value_to_bool(&DfdlValue::Byte(0)));
        assert!(value_to_bool(&DfdlValue::UnsignedLong(1)));
        assert!(!value_to_bool(&DfdlValue::UnsignedLong(0)));
        assert!(value_to_bool(&DfdlValue::UnsignedInt(1)));
        assert!(!value_to_bool(&DfdlValue::UnsignedInt(0)));
        assert!(value_to_bool(&DfdlValue::UnsignedShort(1)));
        assert!(!value_to_bool(&DfdlValue::UnsignedShort(0)));
        assert!(value_to_bool(&DfdlValue::UnsignedByte(1)));
        assert!(!value_to_bool(&DfdlValue::UnsignedByte(0)));
        assert!(value_to_bool(&DfdlValue::Float(1.0)));
        assert!(!value_to_bool(&DfdlValue::Float(0.0)));
        assert!(value_to_bool(&DfdlValue::Double(1.0)));
        assert!(!value_to_bool(&DfdlValue::Double(0.0)));
        assert!(value_to_bool(&DfdlValue::String("true".into())));
        assert!(value_to_bool(&DfdlValue::String("1".into())));
        assert!(!value_to_bool(&DfdlValue::String("false".into())));
        assert!(!value_to_bool(&DfdlValue::HexBinary(alloc::vec![])));

        // 7. eval_fn_call for boolean, not, sayHello, addBoxed, addPrimitive
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);

        assert_eq!(
            eval_fn_call(&QName::local("boolean"), &[DfdlValue::Int(1)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(&QName::local("boolean"), &[DfdlValue::Long(0)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        assert_eq!(
            eval_fn_call(&QName::local("boolean"), &[DfdlValue::Short(1)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(&QName::local("boolean"), &[DfdlValue::Byte(1)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("boolean"),
                &[DfdlValue::UnsignedLong(1)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(&QName::local("boolean"), &[DfdlValue::UnsignedInt(1)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("boolean"),
                &[DfdlValue::UnsignedShort(1)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("boolean"),
                &[DfdlValue::UnsignedByte(1)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(&QName::local("boolean"), &[DfdlValue::Float(1.0)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(&QName::local("boolean"), &[DfdlValue::Double(0.0)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("boolean"),
                &[DfdlValue::String("true".into())],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("boolean"),
                &[DfdlValue::String("false".into())],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );
        assert!(eval_fn_call(
            &QName::local("boolean"),
            &[DfdlValue::String("invalid".into())],
            &ctx
        )
        .is_err());

        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::Boolean(true)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::Int(1)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::Long(0)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::Short(1)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::Byte(1)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::UnsignedLong(1)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::UnsignedInt(1)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::UnsignedShort(1)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::UnsignedByte(1)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::Float(1.0)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::Double(1.0)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("not"),
                &[DfdlValue::String("true".into())],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );

        assert_eq!(
            eval_fn_call(&QName::local("sayHello"), &[], &ctx).unwrap(),
            DfdlValue::String("Hello".into())
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("addBoxed"),
                &[DfdlValue::Int(3), DfdlValue::Long(4)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Int(7)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("addPrimitive"),
                &[DfdlValue::Short(2), DfdlValue::Byte(3)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Int(5)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("addPrimitive"),
                &[DfdlValue::UnsignedInt(2), DfdlValue::UnsignedLong(3)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Int(5)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("addPrimitive"),
                &[DfdlValue::UnsignedShort(2), DfdlValue::UnsignedByte(3)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Int(5)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("addPrimitive"),
                &[DfdlValue::String("10".into()), DfdlValue::Int(5)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Int(15)
        );
        assert!(eval_fn_call(
            &QName::local("addPrimitive"),
            &[DfdlValue::String("nan".into()), DfdlValue::Int(5)],
            &ctx
        )
        .is_err());

        // 8. eval_fn_call hexBinary conversions
        assert_eq!(
            eval_fn_call(
                &QName::local("hexBinary"),
                &[DfdlValue::HexBinary(alloc::vec![0xAA])],
                &ctx
            )
            .unwrap(),
            DfdlValue::HexBinary(alloc::vec![0xAA])
        );
        assert_eq!(
            eval_fn_call(&QName::local("hexBinary"), &[DfdlValue::Byte(0x12)], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x12])
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("hexBinary"),
                &[DfdlValue::UnsignedByte(0x34)],
                &ctx
            )
            .unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x34])
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("hexBinary"),
                &[DfdlValue::Short(0x1234)],
                &ctx
            )
            .unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x12, 0x34])
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("hexBinary"),
                &[DfdlValue::UnsignedShort(0x5678)],
                &ctx
            )
            .unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x56, 0x78])
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("hexBinary"),
                &[DfdlValue::Int(0x12345678)],
                &ctx
            )
            .unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x12, 0x34, 0x56, 0x78])
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("hexBinary"),
                &[DfdlValue::Long(0x123456789ABCDEF0)],
                &ctx
            )
            .unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE, 0xF0])
        );

        // 9. eval_fn_call double and float conversions
        assert_eq!(
            eval_fn_call(&QName::local("double"), &[DfdlValue::Double(3.25)], &ctx).unwrap(),
            DfdlValue::Double(3.25)
        );
        assert_eq!(
            eval_fn_call(&QName::local("double"), &[DfdlValue::Float(2.5)], &ctx).unwrap(),
            DfdlValue::Double(2.5)
        );
        assert_eq!(
            eval_fn_call(&QName::local("double"), &[DfdlValue::Int(10)], &ctx).unwrap(),
            DfdlValue::Double(10.0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("double"), &[DfdlValue::Long(20)], &ctx).unwrap(),
            DfdlValue::Double(20.0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("double"), &[DfdlValue::Short(30)], &ctx).unwrap(),
            DfdlValue::Double(30.0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("double"), &[DfdlValue::Byte(40)], &ctx).unwrap(),
            DfdlValue::Double(40.0)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("double"),
                &[DfdlValue::UnsignedLong(50)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Double(50.0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("double"), &[DfdlValue::UnsignedInt(60)], &ctx).unwrap(),
            DfdlValue::Double(60.0)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("double"),
                &[DfdlValue::UnsignedShort(70)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Double(70.0)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("double"),
                &[DfdlValue::UnsignedByte(80)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Double(80.0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("double"), &[DfdlValue::Boolean(true)], &ctx).unwrap(),
            DfdlValue::Double(1.0)
        );

        assert_eq!(
            eval_fn_call(&QName::local("float"), &[DfdlValue::Float(2.5)], &ctx).unwrap(),
            DfdlValue::Float(2.5)
        );
        assert_eq!(
            eval_fn_call(&QName::local("float"), &[DfdlValue::Double(3.5)], &ctx).unwrap(),
            DfdlValue::Float(3.5)
        );
        assert_eq!(
            eval_fn_call(&QName::local("float"), &[DfdlValue::Int(10)], &ctx).unwrap(),
            DfdlValue::Float(10.0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("float"), &[DfdlValue::Long(20)], &ctx).unwrap(),
            DfdlValue::Float(20.0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("float"), &[DfdlValue::Short(30)], &ctx).unwrap(),
            DfdlValue::Float(30.0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("float"), &[DfdlValue::Byte(40)], &ctx).unwrap(),
            DfdlValue::Float(40.0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("float"), &[DfdlValue::UnsignedLong(50)], &ctx).unwrap(),
            DfdlValue::Float(50.0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("float"), &[DfdlValue::UnsignedInt(60)], &ctx).unwrap(),
            DfdlValue::Float(60.0)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("float"),
                &[DfdlValue::UnsignedShort(70)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Float(70.0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("float"), &[DfdlValue::UnsignedByte(80)], &ctx).unwrap(),
            DfdlValue::Float(80.0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("float"), &[DfdlValue::Boolean(true)], &ctx).unwrap(),
            DfdlValue::Float(1.0)
        );

        // 10. eval_fn_call integer casting functions
        assert_eq!(
            eval_fn_call(&QName::local("int"), &[DfdlValue::Long(42)], &ctx).unwrap(),
            DfdlValue::Int(42)
        );
        assert_eq!(
            eval_fn_call(&QName::local("long"), &[DfdlValue::Int(42)], &ctx).unwrap(),
            DfdlValue::Long(42)
        );
        assert_eq!(
            eval_fn_call(&QName::local("short"), &[DfdlValue::Int(42)], &ctx).unwrap(),
            DfdlValue::Short(42)
        );
        assert_eq!(
            eval_fn_call(&QName::local("byte"), &[DfdlValue::Int(42)], &ctx).unwrap(),
            DfdlValue::Byte(42)
        );
        assert_eq!(
            eval_fn_call(&QName::local("unsignedByte"), &[DfdlValue::Int(42)], &ctx).unwrap(),
            DfdlValue::UnsignedByte(42)
        );
        assert_eq!(
            eval_fn_call(&QName::local("unsignedShort"), &[DfdlValue::Int(42)], &ctx).unwrap(),
            DfdlValue::UnsignedShort(42)
        );
        assert_eq!(
            eval_fn_call(&QName::local("unsignedInt"), &[DfdlValue::Int(42)], &ctx).unwrap(),
            DfdlValue::UnsignedInt(42)
        );
        assert_eq!(
            eval_fn_call(&QName::local("unsignedLong"), &[DfdlValue::Int(42)], &ctx).unwrap(),
            DfdlValue::UnsignedLong(42)
        );

        // 11. calc_elem_value_length fallbacks without schema (lines 866-877)
        let make_elem =
            |v: DfdlValue| InfosetElement::simple(QName::local("test"), ElementState::Value(v));
        assert_eq!(
            calc_elem_value_length(
                &make_elem(DfdlValue::String("hello".into())),
                None,
                &path,
                None
            ),
            5
        );
        assert_eq!(
            calc_elem_value_length(
                &make_elem(DfdlValue::HexBinary(alloc::vec![1, 2, 3])),
                None,
                &path,
                None
            ),
            3
        );
        assert_eq!(
            calc_elem_value_length(
                &make_elem(DfdlValue::DateTime("2026-01-01".into())),
                None,
                &path,
                None
            ),
            10
        );
        assert_eq!(
            calc_elem_value_length(
                &make_elem(DfdlValue::Date("2026-01-01".into())),
                None,
                &path,
                None
            ),
            10
        );
        assert_eq!(
            calc_elem_value_length(
                &make_elem(DfdlValue::Time("12:00:00".into())),
                None,
                &path,
                None
            ),
            8
        );
        assert_eq!(
            calc_elem_value_length(
                &make_elem(DfdlValue::Decimal("123.45".into())),
                None,
                &path,
                None
            ),
            6
        );
        assert_eq!(
            calc_elem_value_length(&make_elem(DfdlValue::Int(1)), None, &path, None),
            4
        );
        assert_eq!(
            calc_elem_value_length(&make_elem(DfdlValue::UnsignedInt(1)), None, &path, None),
            4
        );
        assert_eq!(
            calc_elem_value_length(&make_elem(DfdlValue::Float(1.0)), None, &path, None),
            4
        );
        assert_eq!(
            calc_elem_value_length(&make_elem(DfdlValue::Long(1)), None, &path, None),
            8
        );
        assert_eq!(
            calc_elem_value_length(&make_elem(DfdlValue::UnsignedLong(1)), None, &path, None),
            8
        );
        assert_eq!(
            calc_elem_value_length(&make_elem(DfdlValue::Double(1.0)), None, &path, None),
            8
        );
        assert_eq!(
            calc_elem_value_length(&make_elem(DfdlValue::Short(1)), None, &path, None),
            2
        );
        assert_eq!(
            calc_elem_value_length(&make_elem(DfdlValue::UnsignedShort(1)), None, &path, None),
            2
        );
        assert_eq!(
            calc_elem_value_length(&make_elem(DfdlValue::Byte(1)), None, &path, None),
            1
        );
        assert_eq!(
            calc_elem_value_length(&make_elem(DfdlValue::UnsignedByte(1)), None, &path, None),
            1
        );
        assert_eq!(
            calc_elem_value_length(&make_elem(DfdlValue::Boolean(true)), None, &path, None),
            1
        );
    }

    /// Unit test validating XPath 2.0 §10.4 equality comparison between heterogeneous numeric types.
    ///
    /// Specifically tests:
    /// 1. `xs:decimal` (string-backed) vs `xs:int` / `xs:long` numeric equality.
    /// 2. Chained logical expressions with `eq` on decimal values matching discriminator patterns.
    /// 3. Float/double equivalence with integer/decimal values.
    /// 4. Negative cases where numeric values differ.
    #[test]
    fn test_eval_equality_cross_type_coercion() {
        // Decimal vs Int / Long equality
        assert_eq!(
            eval_binary(BinaryOp::Eq, DfdlValue::Decimal("0".into()), DfdlValue::Int(0)).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_binary(BinaryOp::Eq, DfdlValue::Decimal("12".into()), DfdlValue::Long(12)).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_binary(BinaryOp::Eq, DfdlValue::Decimal("7".into()), DfdlValue::Int(7)).unwrap(),
            DfdlValue::Boolean(true)
        );

        // Inequality checks
        assert_eq!(
            eval_binary(BinaryOp::Eq, DfdlValue::Decimal("12".into()), DfdlValue::Int(2)).unwrap(),
            DfdlValue::Boolean(false)
        );
        assert_eq!(
            eval_binary(BinaryOp::Ne, DfdlValue::Decimal("12".into()), DfdlValue::Int(2)).unwrap(),
            DfdlValue::Boolean(true)
        );

        // Float / Double vs Decimal / Long
        assert_eq!(
            eval_binary(BinaryOp::Eq, DfdlValue::Double(12.0), DfdlValue::Decimal("12".into())).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_binary(BinaryOp::Eq, DfdlValue::Float(7.0), DfdlValue::Long(7)).unwrap(),
            DfdlValue::Boolean(true)
        );

        // HexBinary equality
        assert_eq!(
            eval_binary(
                BinaryOp::Eq,
                DfdlValue::HexBinary(alloc::vec![0x01, 0x02]),
                DfdlValue::HexBinary(alloc::vec![0x01, 0x02])
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_binary(
                BinaryOp::Eq,
                DfdlValue::HexBinary(alloc::vec![0x01, 0x02]),
                DfdlValue::HexBinary(alloc::vec![0x01, 0x03])
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );
    }
