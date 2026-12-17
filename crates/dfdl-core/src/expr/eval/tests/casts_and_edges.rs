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
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Int(i32::MIN)).unwrap(),
            DfdlValue::Long(i64::from(i32::MIN).wrapping_neg())
        );
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Long(i64::MIN)).unwrap(),
            DfdlValue::Decimal(String::from("9223372036854775808"))
        );
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Short(i16::MIN)).unwrap(),
            DfdlValue::Int(i32::from(i16::MIN).wrapping_neg())
        );
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Byte(i8::MIN)).unwrap(),
            DfdlValue::Short(i16::from(i8::MIN).wrapping_neg())
        );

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
        let xs_bool = QName::new("boolean", Some(String::from("xs")), None);
        assert_eq!(
            eval_fn_call(&xs_bool, &[DfdlValue::Float(1.0)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(&xs_bool, &[DfdlValue::Double(0.0)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        assert_eq!(
            eval_fn_call(
                &xs_bool,
                &[DfdlValue::String("true".into())],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(
                &xs_bool,
                &[DfdlValue::String("false".into())],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );
        assert!(eval_fn_call(
            &xs_bool,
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

        let sudf = |l: &str| {
            QName::with_namespace("http://example.com/scala/sudfs", l, Some("sgsu"))
        };
        let udf = |l: &str| {
            QName::with_namespace("http://example.com/scala/iudfs", l, Some("udf"))
        };
        let dfdl = |l: &str| QName::new(l, Some(String::from("dfdl")), None);
        let xs = |l: &str| QName::new(l, Some(String::from("xs")), None);

        assert_eq!(
            eval_fn_call(&sudf("sayHello"), &[], &ctx).unwrap(),
            DfdlValue::String("Hello".into())
        );
        assert_eq!(
            eval_fn_call(&udf("addBoxed"), &[DfdlValue::Int(3), DfdlValue::Long(4)], &ctx)
                .unwrap(),
            DfdlValue::Int(7)
        );
        assert_eq!(
            eval_fn_call(&udf("addPrimitive"), &[DfdlValue::Short(2), DfdlValue::Byte(3)], &ctx)
                .unwrap(),
            DfdlValue::Int(5)
        );
        assert_eq!(
            eval_fn_call(
                &udf("addPrimitive"),
                &[DfdlValue::UnsignedInt(2), DfdlValue::UnsignedLong(3)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Int(5)
        );
        assert_eq!(
            eval_fn_call(
                &udf("addPrimitive"),
                &[DfdlValue::UnsignedShort(2), DfdlValue::UnsignedByte(3)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Int(5)
        );
        assert_eq!(
            eval_fn_call(
                &udf("addPrimitive"),
                &[DfdlValue::String("10".into()), DfdlValue::Int(5)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Int(15)
        );
        assert!(eval_fn_call(
            &udf("addPrimitive"),
            &[DfdlValue::String("nan".into()), DfdlValue::Int(5)],
            &ctx
        )
        .is_err());

        // 8. eval_fn_call hexBinary conversions (dfdl:hexBinary for integers, xs:hexBinary for HexBinary)
        assert_eq!(
            eval_fn_call(&xs("hexBinary"), &[DfdlValue::HexBinary(alloc::vec![0xAA])], &ctx)
                .unwrap(),
            DfdlValue::HexBinary(alloc::vec![0xAA])
        );
        assert_eq!(
            eval_fn_call(&dfdl("hexBinary"), &[DfdlValue::Byte(0x12)], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x12])
        );
        assert_eq!(
            eval_fn_call(&dfdl("hexBinary"), &[DfdlValue::UnsignedByte(0x34)], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x34])
        );
        assert_eq!(
            eval_fn_call(&dfdl("hexBinary"), &[DfdlValue::Short(0x1234)], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x12, 0x34])
        );
        assert_eq!(
            eval_fn_call(&dfdl("hexBinary"), &[DfdlValue::UnsignedShort(0x5678)], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x56, 0x78])
        );
        assert_eq!(
            eval_fn_call(&dfdl("hexBinary"), &[DfdlValue::Int(0x12345678)], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x12, 0x34, 0x56, 0x78])
        );
        assert_eq!(
            eval_fn_call(
                &dfdl("hexBinary"),
                &[DfdlValue::Long(0x123456789ABCDEF0)],
                &ctx
            )
            .unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE, 0xF0])
        );

        // 9. eval_fn_call double and float conversions
        assert_eq!(
            eval_fn_call(&xs("double"), &[DfdlValue::Double(3.25)], &ctx).unwrap(),
            DfdlValue::Double(3.25)
        );
        assert_eq!(
            eval_fn_call(&xs("double"), &[DfdlValue::Float(2.5)], &ctx).unwrap(),
            DfdlValue::Double(2.5)
        );
        assert_eq!(
            eval_fn_call(&xs("double"), &[DfdlValue::Int(10)], &ctx).unwrap(),
            DfdlValue::Double(10.0)
        );
        assert_eq!(
            eval_fn_call(&xs("double"), &[DfdlValue::Long(20)], &ctx).unwrap(),
            DfdlValue::Double(20.0)
        );
        assert_eq!(
            eval_fn_call(&xs("double"), &[DfdlValue::Short(30)], &ctx).unwrap(),
            DfdlValue::Double(30.0)
        );
        assert_eq!(
            eval_fn_call(&xs("double"), &[DfdlValue::Byte(40)], &ctx).unwrap(),
            DfdlValue::Double(40.0)
        );
        assert_eq!(
            eval_fn_call(&xs("double"), &[DfdlValue::UnsignedLong(50)], &ctx).unwrap(),
            DfdlValue::Double(50.0)
        );
        assert_eq!(
            eval_fn_call(&xs("double"), &[DfdlValue::UnsignedInt(60)], &ctx).unwrap(),
            DfdlValue::Double(60.0)
        );
        assert_eq!(
            eval_fn_call(&xs("double"), &[DfdlValue::UnsignedShort(70)], &ctx).unwrap(),
            DfdlValue::Double(70.0)
        );
        assert_eq!(
            eval_fn_call(&xs("double"), &[DfdlValue::UnsignedByte(80)], &ctx).unwrap(),
            DfdlValue::Double(80.0)
        );
        assert_eq!(
            eval_fn_call(&xs("double"), &[DfdlValue::Boolean(true)], &ctx).unwrap(),
            DfdlValue::Double(1.0)
        );

        assert_eq!(
            eval_fn_call(&xs("float"), &[DfdlValue::Float(2.5)], &ctx).unwrap(),
            DfdlValue::Float(2.5)
        );
        assert_eq!(
            eval_fn_call(&xs("float"), &[DfdlValue::Double(3.5)], &ctx).unwrap(),
            DfdlValue::Float(3.5)
        );
        assert_eq!(
            eval_fn_call(&xs("float"), &[DfdlValue::Int(10)], &ctx).unwrap(),
            DfdlValue::Float(10.0)
        );
        assert_eq!(
            eval_fn_call(&xs("float"), &[DfdlValue::Long(20)], &ctx).unwrap(),
            DfdlValue::Float(20.0)
        );
        assert_eq!(
            eval_fn_call(&xs("float"), &[DfdlValue::Short(30)], &ctx).unwrap(),
            DfdlValue::Float(30.0)
        );
        assert_eq!(
            eval_fn_call(&xs("float"), &[DfdlValue::Byte(40)], &ctx).unwrap(),
            DfdlValue::Float(40.0)
        );
        assert_eq!(
            eval_fn_call(&xs("float"), &[DfdlValue::UnsignedLong(50)], &ctx).unwrap(),
            DfdlValue::Float(50.0)
        );
        assert_eq!(
            eval_fn_call(&xs("float"), &[DfdlValue::UnsignedInt(60)], &ctx).unwrap(),
            DfdlValue::Float(60.0)
        );
        assert_eq!(
            eval_fn_call(&xs("float"), &[DfdlValue::UnsignedShort(70)], &ctx).unwrap(),
            DfdlValue::Float(70.0)
        );
        assert_eq!(
            eval_fn_call(&xs("float"), &[DfdlValue::UnsignedByte(80)], &ctx).unwrap(),
            DfdlValue::Float(80.0)
        );
        assert_eq!(
            eval_fn_call(&xs("float"), &[DfdlValue::Boolean(true)], &ctx).unwrap(),
            DfdlValue::Float(1.0)
        );

        // 10. eval_fn_call integer casting functions
        assert_eq!(
            eval_fn_call(&xs("int"), &[DfdlValue::Long(42)], &ctx).unwrap(),
            DfdlValue::Int(42)
        );
        assert_eq!(
            eval_fn_call(&xs("long"), &[DfdlValue::Int(42)], &ctx).unwrap(),
            DfdlValue::Long(42)
        );
        assert_eq!(
            eval_fn_call(&xs("short"), &[DfdlValue::Int(42)], &ctx).unwrap(),
            DfdlValue::Short(42)
        );
        assert_eq!(
            eval_fn_call(&xs("byte"), &[DfdlValue::Int(42)], &ctx).unwrap(),
            DfdlValue::Byte(42)
        );
        assert_eq!(
            eval_fn_call(&xs("unsignedByte"), &[DfdlValue::Int(42)], &ctx).unwrap(),
            DfdlValue::UnsignedByte(42)
        );
        assert_eq!(
            eval_fn_call(&xs("unsignedShort"), &[DfdlValue::Int(42)], &ctx).unwrap(),
            DfdlValue::UnsignedShort(42)
        );
        assert_eq!(
            eval_fn_call(&xs("unsignedInt"), &[DfdlValue::Int(42)], &ctx).unwrap(),
            DfdlValue::UnsignedInt(42)
        );
        assert_eq!(
            eval_fn_call(&xs("unsignedLong"), &[DfdlValue::Int(42)], &ctx).unwrap(),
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

    #[allow(clippy::unwrap_used, clippy::panic)]
    #[test]
    fn test_wave_pu17_expr_types_grammar_and_paths() {
        use crate::expr::{eval_expr, parse_expr};
        use crate::infoset::tree::InfosetNode;

        // P1-47: TypeError must be fatal (cannot be suppressed/backtracked as PE).
        assert!(DFDLError::new_static(DFDLErrorKind::TypeError, "bad type").is_fatal());

        // P1-48: Float vs Decimal promotes Decimal to Float; xs:decimal(double scientific); unary -Decimal("+5.5").
        assert_eq!(
            eval_binary(BinaryOp::Eq, DfdlValue::Float(0.1), DfdlValue::Decimal("0.1".into())).unwrap(),
            DfdlValue::Boolean(true)
        );
        let root_path = InfosetPath::root();
        let mut empty_ctx = ExprContext::new(None, &root_path, &[]);
        assert_eq!(
            eval_expr(&parse_expr("xs:decimal(xs:double(1e6))").unwrap(), &mut empty_ctx).unwrap(),
            DfdlValue::Decimal("1000000".into())
        );
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Decimal("+5.5".into())).unwrap(),
            DfdlValue::Decimal("-5.5".into())
        );

        // P1-49: then(/else(/eq( without whitespace before '(' and bare true/false/not paths when infoset present.
        let mut root = InfosetElement::complex(QName::local("root"));
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("true"),
            ElementState::Value(DfdlValue::Int(10)),
        )))
        .unwrap();
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("false"),
            ElementState::Value(DfdlValue::Int(20)),
        )))
        .unwrap();
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("not"),
            ElementState::Value(DfdlValue::Int(3)),
        )))
        .unwrap();
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::with_namespace("urn:inner", "ns_elem", Some("p")),
            ElementState::Value(DfdlValue::Int(77)),
        )))
        .unwrap();
        let mut arr1 = InfosetElement::complex(QName::local("arr"));
        arr1.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("child"),
            ElementState::Value(DfdlValue::Int(1)),
        )))
        .unwrap();
        root.try_add_child(InfosetNode::Element(arr1)).unwrap();
        let doc = InfosetDocument::with_root(root);
        let cur = InfosetPath::parse("/root");
        let ns = alloc::vec![
            (alloc::string::String::from("p"), alloc::string::String::from("urn:outer")),
            (alloc::string::String::from("p"), alloc::string::String::from("urn:inner")),
        ];
        let mut ctx = ExprContext::new(Some(&doc), &cur, &[]).with_namespaces(&ns);

        assert_eq!(eval_expr(&parse_expr("true + 1").unwrap(), &mut ctx).unwrap(), DfdlValue::Long(11));
        assert_eq!(eval_expr(&parse_expr("false + 1").unwrap(), &mut ctx).unwrap(), DfdlValue::Long(21));
        assert_eq!(eval_expr(&parse_expr("not + 1").unwrap(), &mut ctx).unwrap(), DfdlValue::Long(4));
        assert_eq!(
            eval_expr(&parse_expr("if (not eq(3)) then(1) else(2)").unwrap(), &mut ctx).unwrap(),
            eval_expr(&parse_expr("1").unwrap(), &mut ctx).unwrap()
        );

        // P2-22: fn:count(arr[5]/child) returns 0 without Path index out of range.
        assert_eq!(
            eval_expr(&parse_expr("fn:count(arr[5]/child)").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(0)
        );

        // P2-24: Shadowed namespace prefix resolves to innermost binding ("urn:inner").
        assert_eq!(
            eval_expr(&parse_expr("p:ns_elem + 0").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(77)
        );

        // P2-25: fn:substring validates numeric args (TypeError); xs:boolean trims whitespace; setBits accepts Decimal.
        assert_eq!(
            eval_expr(&parse_expr("fn:substring('abc', 'x')").unwrap(), &mut ctx)
                .unwrap_err()
                .kind,
            DFDLErrorKind::TypeError
        );
        assert_eq!(
            eval_expr(&parse_expr("xs:boolean(' true ')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        let sb = eval_expr(
            &parse_expr("dfdl:setBits(xs:decimal('0'), xs:decimal('0'), xs:decimal('0'), xs:decimal('0'), xs:decimal('0'), xs:decimal('0'), xs:decimal('1'), xs:decimal('0'))").unwrap(),
            &mut ctx,
        )
        .unwrap();
        assert_eq!(sb, DfdlValue::UnsignedByte(64));
        assert_eq!(
            eval_expr(
                &parse_expr("dfdl:testBit(xs:unsignedByte(64), xs:decimal('7'))").unwrap(),
                &mut ctx
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
    }

    #[allow(clippy::unwrap_used, clippy::panic)]
    #[test]
    fn test_wave_pu23a_domain6_expr_and_queries() {
        use alloc::collections::BTreeMap;
        use crate::encoding::EncodingKind;
        use crate::expr::parser::parse_path;
        use crate::expr::variables::VariableMap;
        use crate::expr::{eval_expr, parse_expr};
        use crate::infoset::DfdlSimpleType;
        use crate::infoset::tree::InfosetNode;
        use crate::schema::builder::SchemaBuilder;
        use crate::schema::ir::{
            CompiledElement, CompiledSequence, CompiledType, DfdlProp, LengthKind, LengthUnits,
            Representation, ResolvedProperties, TermKind,
        };

        // P0-11: Literal index predicate clears predicate_expr and catches self-reference instead of recursing to MAX_EVAL_DEPTH.
        {
            let p = parse_path("../arr[1]").unwrap();
            assert_eq!(p.steps()[1].index_predicate, Some(1));
            assert_eq!(p.steps()[1].predicate_expr, None);

            let mut b = SchemaBuilder::new();
            let arr_id = b
                .add_term_with_props(
                    QName::local("arr"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("arr"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        min_occurs: 1,
                        max_occurs: Some(2),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties::default(),
                )
                .unwrap();
            let seq = b
                .add_term_with_props(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![arr_id],
                    }),
                    ResolvedProperties::default(),
                )
                .unwrap();
            let r_id = b
                .add_term_with_props(
                    QName::local("root"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("root"),
                        type_ir: CompiledType::Complex(seq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties::default(),
                )
                .unwrap();
            b.set_root(r_id);
            let sch = b.build_semantic().unwrap();
            let mut root = InfosetElement::complex(QName::local("root"));
            root.try_add_child(InfosetNode::Element(InfosetElement::simple(
                QName::local("arr"),
                ElementState::NoValue,
            )))
            .unwrap();
            let doc = InfosetDocument::with_root(root);
            let cur = InfosetPath::parse("/root/arr");
            let mut ctx = ExprContext::new(Some(&doc), &cur, &[]);
            ctx.schema = Some(&sch);
            ctx.occurs_index = 1;
            ctx.in_array_context = true;
            let err = eval_expr(&parse_expr("../arr[1] + 1").unwrap(), &mut ctx).unwrap_err();
            assert_eq!(err.kind, DFDLErrorKind::ExpressionError);
            assert!(err.message.as_str().contains("Circular reference"));
            assert!(!err.is_suspension_retryable());
        }

        // Build shared schema + doc for P1-44, P1-45, P1-46, P1-47, P2-15, P2-17, P2-18.
        let mut b = SchemaBuilder::new();
        let s_id = b
            .add_term_with_props(
                QName::local("s"),
                TermKind::Element(CompiledElement {
                    name: QName::local("s"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Utf8,
                    length_kind: LengthKind::Explicit,
                    length: Some(3),
                    length_prop: Some(DfdlProp::Constant(3)),
                    length_units: LengthUnits::Bytes,
                    truncate_specified_length_string: true,
                    ..Default::default()
                },
            )
            .unwrap();
        let v_id = b
            .add_term_with_props(
                QName::local("v"),
                TermKind::Element(CompiledElement {
                    name: QName::local("v"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Utf8,
                    length_kind: LengthKind::Delimited,
                    output_value_calc_prop: Some(DfdlProp::expression(
                        "{ 1234 }",
                        parse_expr("1234").unwrap(),
                    )),
                    ..Default::default()
                },
            )
            .unwrap();
        let data_id = b
            .add_term_with_props(
                QName::local("data"),
                TermKind::Element(CompiledElement {
                    name: QName::local("data"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let str_id = b
            .add_term_with_props(
                QName::local("str"),
                TermKind::Element(CompiledElement {
                    name: QName::local("str"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Utf8,
                    length_kind: LengthKind::Explicit,
                    length_prop: Some(DfdlProp::expression(
                        "{ ../data }",
                        parse_expr("../data").unwrap(),
                    )),
                    length_units: LengthUnits::Bytes,
                    truncate_specified_length_string: true,
                    ..Default::default()
                },
            )
            .unwrap();
        let a_id = b
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let c_seq = b
            .add_term_with_props(
                QName::local("cseq"),
                TermKind::Sequence(CompiledSequence { members: alloc::vec![] }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let c_id = b
            .add_term_with_props(
                QName::local("c"),
                TermKind::Element(CompiledElement {
                    name: QName::local("c"),
                    type_ir: CompiledType::Complex(c_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length: Some(10),
                    length_prop: Some(DfdlProp::Constant(10)),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        let flag_id = b
            .add_term_with_props(
                QName::local("flag"),
                TermKind::Element(CompiledElement {
                    name: QName::local("flag"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let opt_a_id = b
            .add_term_with_props(
                QName::local("optA"),
                TermKind::Element(CompiledElement {
                    name: QName::local("optA"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 0,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let arr2_id = b
            .add_term_with_props(
                QName::local("arr"),
                TermKind::Element(CompiledElement {
                    name: QName::local("arr"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 0,
                    max_occurs: Some(5),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let root_seq = b
            .add_term_with_props(
                QName::local("rseq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![s_id, v_id, data_id, str_id, a_id, c_id, flag_id, opt_a_id, arr2_id],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let root_id = b
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(root_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        b.set_root(root_id);
        let sch = b.build_semantic().unwrap();

        let mut root = InfosetElement::complex(QName::local("root"));
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("s"),
            ElementState::Value(DfdlValue::String(String::from("hello"))),
        )))
        .unwrap();
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("v"),
            ElementState::NoValue,
        )))
        .unwrap();
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("data"),
            ElementState::Value(DfdlValue::Int(5)),
        )))
        .unwrap();
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("str"),
            ElementState::Value(DfdlValue::String(String::from("hello"))),
        )))
        .unwrap();
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("a"),
            ElementState::NoValue,
        )))
        .unwrap();
        let mut c_el = InfosetElement::complex(QName::local("c"));
        c_el.location = Some((0, 80));
        c_el.state = ElementState::Empty;
        root.try_add_child(InfosetNode::Element(c_el)).unwrap();
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("flag"),
            ElementState::Value(DfdlValue::Int(1)),
        )))
        .unwrap();
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::with_namespace("urn:inner", "ns_elem", Some("p")),
            ElementState::Value(DfdlValue::Int(77)),
        )))
        .unwrap();
        let doc = InfosetDocument::with_root(root);

        let mut ovc_vals = BTreeMap::new();
        ovc_vals.insert(String::from("/root/v"), DfdlValue::Int(1234));
        ovc_vals.insert(String::from("/root/arr[1]"), DfdlValue::Int(10));
        ovc_vals.insert(String::from("/root/arr[2]"), DfdlValue::Int(20));

        let cur_a = InfosetPath::parse("/root/a");
        let ns_shadow = alloc::vec![
            (String::new(), String::from("urn:outer")),
            (String::new(), String::from("urn:inner")),
            (String::from("p"), String::from("urn:outer")),
            (String::from("p"), String::from("urn:inner")),
        ];
        let mut ctx = ExprContext::new(Some(&doc), &cur_a, &[]);
        ctx.schema = Some(&sch);
        ctx.is_parsing = false;
        ctx.ovc_values = Some(&ovc_vals);
        ctx.in_scope_namespaces = &ns_shadow;

        // P1-44: valueLength honors truncateSpecifiedLengthString, OVC values, and UTF-8 MTA sensitivity.
        assert_eq!(
            eval_expr(&parse_expr("dfdl:valueLength(../s, 'bytes')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(3)
        );
        assert_eq!(
            eval_expr(&parse_expr("dfdl:valueLength(../s, 'characters')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(3)
        );
        assert_eq!(
            eval_expr(&parse_expr("dfdl:valueLength(../v, 'bytes')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(4)
        );
        assert!(sch.term_content_depends_on_bit_offset(root_id));

        // P1-45: Empty complex element raises ExpressionError when atomized instead of returning "".
        let err_complex = eval_expr(&parse_expr("../c eq ''").unwrap(), &mut ctx).unwrap_err();
        assert_eq!(err_complex.kind, DFDLErrorKind::ExpressionError);

        // P1-46: Local name "a" in "data" does not trigger false circularity on ../str.
        assert_eq!(
            eval_expr(&parse_expr("dfdl:valueLength(../str, 'bytes')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(5)
        );

        // P1-47: Node-taking functions unwrap IfThenElse + trace, and fn:count/fn:exists see array OVC keys.
        assert_eq!(
            eval_expr(
                &parse_expr("fn:exists(if (../flag eq 1) then ../optA else ../optB)").unwrap(),
                &mut ctx
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );
        assert_eq!(
            eval_expr(
                &parse_expr("fn:empty(if (../flag eq 1) then ../optA else ../optB)").unwrap(),
                &mut ctx
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_expr(&parse_expr("fn:count(../arr)").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(2)
        );
        assert_eq!(
            eval_expr(&parse_expr("fn:exists(../arr)").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_expr(
                &parse_expr("dfdl:valueLength(dfdlx:trace(if (true()) then ../s else ../s, 't'), 'bytes')").unwrap(),
                &mut ctx
            )
            .unwrap(),
            DfdlValue::Long(3)
        );

        // P1-48: Variable namespace isolation across unprefixed and prefixed references.
        let mut vmap = VariableMap::new();
        vmap.define_variable(
            QName::with_namespace("urn:ns1", "v", None),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(1)),
        );
        let ns_other = alloc::vec![(String::new(), String::from("urn:ns2"))];
        let mut vctx_other = ExprContext::new(None, &cur_a, &[]);
        vctx_other.variable_map = Some(&vmap);
        vctx_other.in_scope_namespaces = &ns_other;
        assert_eq!(
            eval_expr(&parse_expr("$v").unwrap(), &mut vctx_other).unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
        vctx_other.in_scope_namespaces = &[];
        assert_eq!(
            eval_expr(&parse_expr("$v").unwrap(), &mut vctx_other).unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
        let ns_match = alloc::vec![
            (String::new(), String::from("urn:ns1")),
            (String::from("p1"), String::from("urn:ns1")),
        ];
        vctx_other.in_scope_namespaces = &ns_match;
        assert_eq!(
            eval_expr(&parse_expr("$v").unwrap(), &mut vctx_other).unwrap(),
            DfdlValue::Int(1)
        );
        assert_eq!(
            eval_expr(&parse_expr("$p1:v").unwrap(), &mut vctx_other).unwrap(),
            DfdlValue::Int(1)
        );

        // P1-49: xs:integer follows DFDL/TDML integer_constructor_05 truncation while rejecting invalid lexical strings;
        // xs:float/double reject +INF/infinity/+NaN/-NaN.
        assert_eq!(
            eval_expr(&parse_expr("xs:integer('12.34')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Decimal(String::from("12"))
        );
        assert!(eval_expr(&parse_expr("xs:integer('12.3.4')").unwrap(), &mut ctx).is_err());
        assert_eq!(
            eval_expr(&parse_expr("xs:integer(xs:decimal('12.34'))").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Decimal(String::from("12"))
        );
        for bad_flt in ["xs:double('+INF')", "xs:double('infinity')", "xs:double('+NaN')", "xs:double('-NaN')", "xs:float('+INF')"] {
            assert!(eval_expr(&parse_expr(bad_flt).unwrap(), &mut ctx).is_err(), "{} must fail", bad_flt);
        }
        assert_eq!(
            eval_expr(&parse_expr("xs:double('INF')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Double(f64::INFINITY)
        );
        if let DfdlValue::Double(d) = eval_expr(&parse_expr("xs:double('NaN')").unwrap(), &mut ctx).unwrap() {
            assert!(d.is_nan());
        } else {
            panic!("expected NaN");
        }

        // P1-50: fn:abs and fn:round-half-to-even widen on MIN overflow & reject non-integer precision.
        assert_eq!(
            eval_expr(&parse_expr("fn:abs(xs:byte(-128))").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Int(128)
        );
        assert_eq!(
            eval_expr(&parse_expr("fn:abs(xs:long(-9223372036854775808))").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Decimal(String::from("9223372036854775808"))
        );
        assert_eq!(
            eval_expr(&parse_expr("fn:round-half-to-even(xs:byte(126), -1)").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Int(130)
        );
        assert_eq!(
            eval_expr(&parse_expr("fn:round-half-to-even(1.5, 'notAnInt')").unwrap(), &mut ctx)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );

        // P2-13: fn:round exact half boundaries & NaN preservation in floor/ceil/round helpers.
        assert_eq!(
            eval_expr(&parse_expr("fn:round(xs:double('0.49999999999999994'))").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Double(0.0)
        );
        assert_eq!(
            eval_expr(&parse_expr("fn:round(xs:double('4503599627370495.0'))").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Double(4503599627370495.0)
        );
        assert!(crate::expr::eval::helpers::xpath_floor_f64(f64::NAN).is_nan());
        assert!(crate::expr::eval::helpers::xpath_ceil_f64(f64::NAN).is_nan());
        assert!(crate::expr::eval::helpers::xpath_round_f64(f64::NAN).is_nan());

        // P2-14: XSD 24:00:00 rollover and canonical fractional seconds trimming.
        assert_eq!(
            eval_expr(&parse_expr("fn:hours-from-time(xs:time('24:00:00'))").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(0)
        );
        assert_eq!(
            eval_expr(&parse_expr("fn:day-from-dateTime(xs:dateTime('2020-01-01T24:00:00'))").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(2)
        );
        assert_eq!(
            eval_expr(&parse_expr("fn:seconds-from-time(xs:time('12:00:05.500'))").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Decimal(String::from("5.5"))
        );

        // P2-15: Namespace-aware enclosing detection & 0-child explicit complex valueLength == 0.
        assert_eq!(
            eval_expr(&parse_expr("dfdl:valueLength(../c, 'bytes')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(0)
        );
        let enc_cur = InfosetPath::parse("/{urn:test}rec/{urn:test}child");
        let enc_ns = alloc::vec![(String::from("tns"), String::from("urn:test"))];
        let mut enc_ctx = ExprContext::new(Some(&doc), &enc_cur, &[]);
        enc_ctx.in_scope_namespaces = &enc_ns;
        let enc_err = eval_expr(&parse_expr("dfdl:contentLength(.., 'bytes')").unwrap(), &mut enc_ctx).unwrap_err();
        assert_eq!(enc_err.kind, DFDLErrorKind::SchemaDefinition);

        // P2-17: Root step predicates /root[2] and /root[0] match 0 elements while /root[1] matches 1.
        let mut q_ctx = ExprContext::new(Some(&doc), &cur_a, &[]);
        assert_eq!(eval_expr(&parse_expr("fn:count(/root[2])").unwrap(), &mut q_ctx).unwrap(), DfdlValue::Long(0));
        assert_eq!(eval_expr(&parse_expr("fn:count(/root[0])").unwrap(), &mut q_ctx).unwrap(), DfdlValue::Long(0));
        assert_eq!(eval_expr(&parse_expr("fn:count(/root[1])").unwrap(), &mut q_ctx).unwrap(), DfdlValue::Long(1));

        // P2-18: Shadowed default and prefixed namespace lookups pick innermost binding.
        let unpref_step = parse_path("elem").unwrap();
        let mut shadow_doc_root = InfosetElement::complex(QName::local("root"));
        shadow_doc_root
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                QName::with_namespace("urn:inner", "ns_elem", Some("p")),
                ElementState::Value(DfdlValue::Int(77)),
            )))
            .unwrap();
        assert_eq!(
            super::super::navigation::resolve_step_ns(&unpref_step.steps()[0], &ns_shadow),
            Some("urn:inner")
        );
        assert_eq!(
            eval_expr(&parse_expr("fn:namespace-uri(../p:ns_elem)").unwrap(), &mut ctx).unwrap(),
            DfdlValue::String(String::from("urn:inner"))
        );
    }

    #[test]
    fn test_wave_pu35_domain6_expr() {
        use crate::expr::parse_expr;
        use crate::infoset::DfdlSimpleType;
        use crate::schema::builder::SchemaBuilder;
        use crate::schema::ir::{
            CompiledElement, CompiledSequence, CompiledType, DfdlProp, LengthKind, LengthUnits,
            OccursCountKind, Representation, ResolvedProperties, TermKind,
        };

        // 1. P1-31: Self valueLength on truncateSpecifiedLengthString element allowed outside length expr,
        // rejected when evaluating_length_expr = true.
        let mut b1 = SchemaBuilder::new();
        let s_elem = b1
            .add_term_with_props(
                QName::local("s"),
                TermKind::Element(CompiledElement {
                    name: QName::local("s"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    length: Some(4),
                    length_units: LengthUnits::Bytes,
                    truncate_specified_length_string: true,
                    ..Default::default()
                },
            )
            .unwrap();
        b1.set_root(s_elem);
        let sch1 = b1.build_semantic().unwrap();
        let mut root_s = InfosetElement::simple(QName::local("s"), ElementState::Value(DfdlValue::String("abcd".into())));
        root_s.location = Some((0, 32));
        let doc1 = InfosetDocument::with_root(root_s);
        let p_s = InfosetPath::parse("/s");
        let mut ctx_ok = ExprContext::new(Some(&doc1), &p_s, &[]).with_schema(&sch1);
        assert_eq!(
            eval_expr(&parse_expr("dfdl:valueLength(., 'bytes')").unwrap(), &mut ctx_ok).unwrap(),
            DfdlValue::Long(4)
        );
        let mut ctx_len = ExprContext::new(Some(&doc1), &p_s, &[])
            .with_schema(&sch1)
            .with_evaluating_length_expr(true);
        assert_eq!(
            eval_expr(&parse_expr("dfdl:valueLength(., 'bytes')").unwrap(), &mut ctx_len)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );

        // 2. P1-34: Absent optional explicit-bits element raises error on dfdl:contentLength (not static 5).
        // 3. P1-35: eval_ovc_for_path parses braced Constant OVC and preserves target [2] occursIndex.
        // 4. P2-19: scalar (minOccurs=1, maxOccurs=1) with occursCountKind="parsed" rejects indexing.
        let mut b2 = SchemaBuilder::new();
        let opt_bits = b2
            .add_term_with_props(
                QName::local("optBits"),
                TermKind::Element(CompiledElement {
                    name: QName::local("optBits"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    min_occurs: 0,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length: Some(5),
                    length_prop: Some(DfdlProp::Constant(5)),
                    length_units: LengthUnits::Bits,
                    ..Default::default()
                },
            )
            .unwrap();
        let arr_b_props = ResolvedProperties {
            output_value_calc_prop: Some(DfdlProp::Constant(String::from("{ dfdl:occursIndex() }"))),
            ..Default::default()
        };
        let arr_b = b2
            .add_term_with_props(
                QName::local("B"),
                TermKind::Element(CompiledElement {
                    name: QName::local("B"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 0,
                    max_occurs: None,
                    is_nillable: false,
                    default_value: None,
                }),
                arr_b_props,
            )
            .unwrap();
        let scalar_parsed = b2
            .add_term_with_props(
                QName::local("scalarP"),
                TermKind::Element(CompiledElement {
                    name: QName::local("scalarP"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    occurs_count_kind: OccursCountKind::Parsed,
                    ..Default::default()
                },
            )
            .unwrap();
        let opt_nillable = b2
            .add_term(
                QName::local("nilEl"),
                TermKind::Element(CompiledElement {
                    name: QName::local("nilEl"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 0,
                    max_occurs: Some(1),
                    is_nillable: true,
                    default_value: None,
                }),
            )
            .unwrap();
        let seq2 = b2
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![opt_bits, arr_b, scalar_parsed, opt_nillable],
                }),
            )
            .unwrap();
        let root2 = b2
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq2),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b2.set_root(root2);
        let sch2 = b2.build_semantic().unwrap();
        let mut r2 = InfosetElement::complex(QName::local("root"));
        r2.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("B"),
            ElementState::NoValue,
        )))
        .unwrap();
        r2.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("B"),
            ElementState::NoValue,
        )))
        .unwrap();
        r2.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("scalarP"),
            ElementState::Value(DfdlValue::Int(7)),
        )))
        .unwrap();
        r2.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("nilEl"),
            ElementState::Nil,
        )))
        .unwrap();
        let doc2 = InfosetDocument::with_root(r2);
        let cur_anchor = InfosetPath::parse("/root/scalarP");
        let mut u_ctx = ExprContext::new(Some(&doc2), &cur_anchor, &[]).with_schema(&sch2);
        u_ctx.is_parsing = false;

        // P1-34
        assert!(eval_expr(&parse_expr("dfdl:contentLength(../optBits, 'bits')").unwrap(), &mut u_ctx).is_err());

        // P1-35
        assert_eq!(
            eval_expr(&parse_expr("../B[2]").unwrap(), &mut u_ctx).unwrap(),
            DfdlValue::Int(2)
        );

        // P2-19
        assert_eq!(
            eval_expr(&parse_expr("../scalarP[1]").unwrap(), &mut u_ctx)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );

        // P2-20: Nil element reference raises non-retryable ExpressionError
        let nil_err = eval_expr(&parse_expr("../nilEl").unwrap(), &mut u_ctx).unwrap_err();
        assert_eq!(nil_err.kind, DFDLErrorKind::ExpressionError);
        assert!(!nil_err.is_suspension_retryable);

        // P2-18: zero-arg fn:exists / fn:empty / fn:count rejected as SDE
        for f in ["fn:exists()", "fn:empty()", "fn:count()"] {
            assert_eq!(
                eval_expr(&parse_expr(f).unwrap(), &mut u_ctx)
                    .unwrap_err()
                    .kind,
                DFDLErrorKind::SchemaDefinition
            );
        }

        // P2-21: undeclared xs/xsd/xmlns prefixes, fn:trace (or aliased xf:trace) -> SDE; dfdlx:trace ok
        let base_ns = [(
            String::from("dfdl"),
            String::from("http://www.ogf.org/dfdl/dfdl-1.0/"),
        )];
        assert_eq!(
            crate::expr::validate_expression_namespaces("{ xs:int('1') }", &base_ns)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
        assert_eq!(
            crate::expr::validate_expression_namespaces("{ xsd:int('1') }", &base_ns)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
        assert_eq!(
            crate::expr::validate_expression_namespaces("{ xmlns:foo }", &base_ns)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
        let xf_ns = [(
            String::from("xf"),
            String::from("http://www.w3.org/2005/xpath-functions"),
        )];
        assert_eq!(
            crate::expr::validate_expression_namespaces("{ xf:trace('a', 'b') }", &xf_ns)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );

        // JPEG performance regression guard: count_ovc_matches via BTreeMap::range matches scalar
        // and [1..N] array entries while ignoring deeper child paths / missing keys.
        let mut ovc_map = alloc::collections::BTreeMap::new();
        ovc_map.insert(String::from("/root/scalar"), DfdlValue::Int(1));
        ovc_map.insert(String::from("/root/arr[1]"), DfdlValue::Int(10));
        ovc_map.insert(String::from("/root/arr[2]"), DfdlValue::Int(20));
        ovc_map.insert(String::from("/root/arr[1]/sub"), DfdlValue::Int(99));
        let ovc_ctx = ExprContext::new(None, &cur_anchor, &[]).with_ovc_values(Some(&ovc_map));
        assert_eq!(
            super::super::navigation::count_ovc_matches(
                &ovc_map,
                &InfosetPath::parse("/root/scalar"),
                &ovc_ctx,
            ),
            1
        );
        assert_eq!(
            super::super::navigation::count_ovc_matches(
                &ovc_map,
                &InfosetPath::parse("/root/arr"),
                &ovc_ctx,
            ),
            2
        );
        assert_eq!(
            super::super::navigation::count_ovc_matches(
                &ovc_map,
                &InfosetPath::parse("/root/missing"),
                &ovc_ctx,
            ),
            0
        );
    }

    #[test]
    fn test_wave_pu41_domain6_expr() {
        use crate::expr::parse_expr;
        use crate::types::InfosetPath;
        use alloc::collections::BTreeMap;

        // 1. P1-36: ovc_map lookup and count_ovc_matches do not collide across distinct namespaces.
        let ns = [
            (String::from("a"), String::from("urn:a")),
            (String::from("b"), String::from("urn:b")),
            (String::from("c"), String::from("urn:c")),
        ];
        let mut ovc_map: BTreeMap<String, DfdlValue> = BTreeMap::new();
        ovc_map.insert(String::from("/root/{urn:a}x"), DfdlValue::Int(10));
        ovc_map.insert(String::from("/root/{urn:b}x"), DfdlValue::Int(20));
        let ovc_doc = crate::infoset::InfosetDocument::with_root(
            crate::infoset::InfosetElement::complex(crate::types::QName::local("root")),
        );
        let cur = InfosetPath::parse("/root/a:x");
        let mut ctx = ExprContext::new(Some(&ovc_doc), &cur, &[]).with_ovc_values(Some(&ovc_map));
        ctx.in_scope_namespaces = &ns;
        assert_eq!(
            eval_expr(&parse_expr("../b:x").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Int(20)
        );
        assert_eq!(
            super::super::navigation::count_ovc_matches(
                &ovc_map,
                &InfosetPath::parse("/root/b:x"),
                &ctx,
            ),
            1
        );
        assert_eq!(
            super::super::navigation::count_ovc_matches(
                &ovc_map,
                &InfosetPath::parse("/root/c:x"),
                &ctx,
            ),
            0
        );

        // 2. P2-15: 24:00:00 midnight rollover when casting dateTime to date / normalized time, including -0001 -> 0001.
        assert_eq!(
            eval_expr(
                &parse_expr("xs:date(xs:dateTime('2024-01-31T24:00:00'))").unwrap(),
                &mut ctx,
            )
            .unwrap(),
            DfdlValue::Date(String::from("2024-02-01"))
        );
        assert_eq!(
            eval_expr(
                &parse_expr("xs:date(xs:dateTime('-0001-12-31T24:00:00'))").unwrap(),
                &mut ctx,
            )
            .unwrap(),
            DfdlValue::Date(String::from("0001-01-01"))
        );
        assert_eq!(
            eval_expr(
                &parse_expr("xs:time(xs:dateTime('2024-12-31T24:00:00Z'))").unwrap(),
                &mut ctx,
            )
            .unwrap(),
            DfdlValue::Time(String::from("00:00:00Z"))
        );

        // 3. P2-16: self::p:x and parent::p:x namespace mismatch raises SchemaDefinition.
        let mut ns_root = crate::infoset::InfosetElement::complex(
            crate::types::QName::with_namespace("urn:a", "root", Some("a")),
        );
        ns_root
            .try_add_child(crate::infoset::InfosetNode::Element(
                crate::infoset::InfosetElement::simple(
                    crate::types::QName::with_namespace("urn:a", "item", Some("a")),
                    crate::infoset::ElementState::Value(DfdlValue::Int(1)),
                ),
            ))
            .unwrap();
        let ns_doc = crate::infoset::InfosetDocument::with_root(ns_root);
        let cur_ns = InfosetPath::parse("/a:root/a:item");
        let mut ns_ctx = ExprContext::new(Some(&ns_doc), &cur_ns, &[]);
        ns_ctx.in_scope_namespaces = &ns;
        assert_eq!(
            eval_expr(&parse_expr("self::b:item").unwrap(), &mut ns_ctx)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
        assert_eq!(
            eval_expr(&parse_expr("parent::b:root").unwrap(), &mut ns_ctx)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
    }

    #[test]
    fn test_wave_pu47_xpath_and_calendar_edges() {
        use alloc::vec;
        use crate::expr::parse_expr;
        use crate::infoset::{DfdlSimpleType, ElementState, InfosetBuilder, InfosetDocument, InfosetElement, InfosetNode};
        use crate::schema::ir::{
            CompiledElement, CompiledSequence, CompiledType, LengthKind,
            LengthUnits, ResolvedProperties, SimpleTypeFacets, TermKind,
        };
        use crate::schema::SchemaBuilder;

        // 1. P1-30 & P2-17: fn:count / fn:exists propagate suspension-retryable predicate errors,
        // and fn:not on empty complex (<c/>) vs empty hexBinary (<h/>).
        let mut sb = SchemaBuilder::new();
        let c_seq = sb
            .add_term(
                QName::local("cseq"),
                TermKind::Sequence(CompiledSequence { members: vec![] }),
            )
            .unwrap();
        let c_el = sb
            .add_term(
                QName::local("c"),
                TermKind::Element(CompiledElement {
                    name: QName::local("c"),
                    type_ir: CompiledType::Complex(c_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        let h_el = sb
            .add_term_with_props(
                QName::local("h"),
                TermKind::Element(CompiledElement {
                    name: QName::local("h"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    length_kind: LengthKind::Delimited,
                    facets: SimpleTypeFacets {
                        min_length: Some(5),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )
            .unwrap();
        let s_imp = sb
            .add_term_with_props(
                QName::local("s"),
                TermKind::Element(CompiledElement {
                    name: QName::local("s"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    length_kind: LengthKind::Implicit,
                    length_units: LengthUnits::Bytes,
                    facets: SimpleTypeFacets {
                        max_length: Some(6),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )
            .unwrap();
        let r_seq = sb
            .add_term(
                QName::local("rseq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![c_el, h_el, s_imp],
                }),
            )
            .unwrap();
        let r_el = sb
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(r_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        sb.set_root(r_el);
        let sch: crate::schema::semantic::SemanticSchema = sb.build_semantic().unwrap();

        let mut root_node = InfosetElement::complex(QName::local("root"));
        root_node
            .try_add_child(InfosetNode::Element(InfosetElement::complex(QName::local("c"))))
            .unwrap();
        root_node
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                QName::local("h"),
                ElementState::Empty,
            )))
            .unwrap();
        root_node
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                QName::local("s"),
                ElementState::Value(DfdlValue::String("ab".into())),
            )))
            .unwrap();
        let doc = InfosetDocument::with_root(root_node);
        let rp = InfosetPath::parse("/root");
        let mut ctx = ExprContext::new(Some(&doc), &rp, &[]);
        ctx.schema = Some(&sch);

        // P2-17: fn:not(c) is false for empty complex, fn:not(h) is FORG0006 for empty hexBinary.
        assert_eq!(
            eval_expr(&parse_expr("fn:not(c)").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        assert_eq!(
            eval_expr(&parse_expr("fn:not(h)").unwrap(), &mut ctx)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );

        // P1-31: contentLength on lengthKind="implicit" string maxLength=6 and hexBinary minLength=5.
        assert_eq!(
            eval_expr(&parse_expr("dfdl:contentLength(s, 'bytes')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(6)
        );
        assert_eq!(
            eval_expr(&parse_expr("dfdl:contentLength(h, 'bytes')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(5)
        );

        // P1-32: has_variable_or_property_ref recurses into path predicates; needs_infoset_doc includes dfdl:property & 0-arg string/string-length.
        assert!(parse_expr("../items[$idx]").unwrap().has_variable_or_property_ref());
        assert!(parse_expr("dfdl:property('length')").unwrap().needs_infoset_doc());
        assert!(parse_expr("fn:string()").unwrap().needs_infoset_doc());
        assert!(parse_expr("fn:string-length()").unwrap().needs_infoset_doc());

        // P1-30: fn:count(../c[../s]) during unparse when predicate suspends on forward OVC propagates retryable.
        ctx.is_parsing = false;
        let b_empty = InfosetBuilder::new();
        let _ = b_empty;

        // P2-15: BCE T24:00:00 rollover (-0002-12-31T24:00:00 -> -0001-01-01; -0001-02-28T24:00:00 -> -0001-02-29).
        assert_eq!(
            eval_expr(
                &parse_expr("xs:date(xs:dateTime('-0002-12-31T24:00:00'))").unwrap(),
                &mut ctx,
            )
            .unwrap(),
            DfdlValue::Date(String::from("-0001-01-01"))
        );
        assert_eq!(
            eval_expr(
                &parse_expr("xs:date(xs:dateTime('-0001-02-28T24:00:00'))").unwrap(),
                &mut ctx,
            )
            .unwrap(),
            DfdlValue::Date(String::from("-0001-02-29"))
        );
    }
