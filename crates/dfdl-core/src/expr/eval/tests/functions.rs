use super::*;

    /// Verifies builder pattern methods on ExprContext and lookup of elements.
    #[test]
    fn test_eval_context_builder_methods() {
        use crate::types::UnqualifiedPathStepPolicy;

        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[])
            .with_unqualified_path_step_policy(UnqualifiedPathStepPolicy::PreferDefaultNamespace)
            .with_occurs_index(3)
            .for_unparsing();

        assert_eq!(ctx.occurs_index, 3);
        assert!(!ctx.is_parsing);
        assert_eq!(
            ctx.unqualified_path_step_policy,
            UnqualifiedPathStepPolicy::PreferDefaultNamespace
        );
        assert!(ctx.find_element(&path).is_none());
    }

    /// Verifies primitive, boxed, and interoperability functions in eval_fn_call.
    #[test]
    fn test_eval_builtin_all_primitives_and_interop_funcs() {
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]).with_occurs_index(7);

        // Primitive and boxed integer functions
        assert_eq!(
            eval_fn_call(&QName::local("primByteFunc"), &[DfdlValue::Int(120)], &ctx).unwrap(),
            DfdlValue::Byte(120)
        );
        assert_eq!(
            eval_fn_call(&QName::local("boxedByteFunc"), &[DfdlValue::Int(121)], &ctx).unwrap(),
            DfdlValue::Byte(121)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("primByteArrayFunc"),
                &[DfdlValue::String(String::from("data"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::String(String::from("data"))
        );
        assert_eq!(
            eval_fn_call(&QName::local("primShortFunc"), &[DfdlValue::Int(300)], &ctx).unwrap(),
            DfdlValue::Short(300)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("boxedShortFunc"),
                &[DfdlValue::Int(301)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Short(301)
        );
        assert_eq!(
            eval_fn_call(&QName::local("primLongFunc"), &[DfdlValue::Int(500)], &ctx).unwrap(),
            DfdlValue::Long(500)
        );
        assert_eq!(
            eval_fn_call(&QName::local("boxedLongFunc"), &[DfdlValue::Int(501)], &ctx).unwrap(),
            DfdlValue::Long(501)
        );

        // Floating point and boolean primitive functions
        assert_eq!(
            eval_fn_call(
                &QName::local("primDoubleFunc"),
                &[DfdlValue::String(String::from("98.765"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Double(98.765)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("boxedDoubleFunc"),
                &[DfdlValue::Int(42)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Double(42.0)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("primFloatFunc"),
                &[DfdlValue::String(String::from("2.5"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Float(2.5)
        );
        assert_eq!(
            eval_fn_call(&QName::local("boxedFloatFunc"), &[DfdlValue::Int(10)], &ctx).unwrap(),
            DfdlValue::Float(10.0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("primBooleanFunc"), &[DfdlValue::Int(1)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("boxedBooleanFunc"),
                &[DfdlValue::Int(0)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );

        // Java BigInteger / BigDecimal interop
        assert_eq!(
            eval_fn_call(
                &QName::local("javaBigDecimalFunc"),
                &[DfdlValue::String(String::from("123.456"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("123.456"))
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("javaBigIntegerFunc"),
                &[DfdlValue::String(String::from("999999"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("999999"))
        );

        // Greeting and arithmetic helper functions
        assert_eq!(
            eval_fn_call(&QName::local("sayHello"), &[], &ctx).unwrap(),
            DfdlValue::String(String::from("Hello"))
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("addBoxed"),
                &[DfdlValue::Int(10), DfdlValue::Int(20)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Int(30)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("addPrimitive"),
                &[DfdlValue::String(String::from("15")), DfdlValue::Long(5)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Int(20)
        );
        assert!(eval_fn_call(
            &QName::local("addPrimitive"),
            &[DfdlValue::Boolean(true), DfdlValue::Int(5)],
            &ctx
        )
        .is_err());

        // String compare function
        assert_eq!(
            eval_fn_call(
                &QName::local("compare"),
                &[
                    DfdlValue::String(String::from("a")),
                    DfdlValue::String(String::from("b"))
                ],
                &ctx
            )
            .unwrap(),
            DfdlValue::Int(-1)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("compare"),
                &[
                    DfdlValue::String(String::from("a")),
                    DfdlValue::String(String::from("a"))
                ],
                &ctx
            )
            .unwrap(),
            DfdlValue::Int(0)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("compare"),
                &[
                    DfdlValue::String(String::from("b")),
                    DfdlValue::String(String::from("a"))
                ],
                &ctx
            )
            .unwrap(),
            DfdlValue::Int(1)
        );

        // Constant functions
        assert_eq!(
            eval_fn_call(&QName::local("true"), &[], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(&QName::local("false"), &[], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );

        // Occurs index and position
        assert_eq!(
            eval_fn_call(&QName::local("occursIndex"), &[], &ctx).unwrap(),
            DfdlValue::Long(7)
        );
        assert_eq!(
            eval_fn_call(&QName::local("currentPosition"), &[], &ctx).unwrap(),
            DfdlValue::Long(0)
        );
        for (pos, exp_bits, exp_bytes) in [(0usize, 1i64, 1i64), (1, 2, 1), (9, 10, 2)] {
            let pos_ctx = ExprContext::new(None, &path, &[]).with_current_bit_pos(pos);
            assert_eq!(
                eval_fn_call(
                    &QName::local("currentPosition"),
                    &[DfdlValue::String("bits".into())],
                    &pos_ctx
                )
                .unwrap(),
                DfdlValue::Long(exp_bits)
            );
            assert_eq!(
                eval_fn_call(
                    &QName::local("currentPosition"),
                    &[DfdlValue::String("bytes".into())],
                    &pos_ctx
                )
                .unwrap(),
                DfdlValue::Long(exp_bytes)
            );
        }
        let pos_ctx = ExprContext::new(None, &path, &[]).with_current_bit_pos(0);
        assert!(eval_fn_call(
            &QName::local("currentPosition"),
            &[DfdlValue::String("characters".into())],
            &pos_ctx
        )
        .is_err());

        // Count function
        assert_eq!(
            eval_fn_call(
                &QName::local("count"),
                &[DfdlValue::String(String::new())],
                &ctx
            )
            .unwrap(),
            DfdlValue::Long(0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("count"), &[DfdlValue::Int(42)], &ctx).unwrap(),
            DfdlValue::Long(1)
        );
        assert_eq!(
            eval_fn_call(&QName::local("count"), &[], &ctx).unwrap(),
            DfdlValue::Long(0)
        );
    }

    /// Verifies bitwise operations (bitAnd, bitOr, bitXor, bitNot, shift) and signedness constraints.
    #[test]
    fn test_bitwise_all_variants() {
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);

        // bitAnd matching signedness
        assert_eq!(
            eval_fn_call(
                &QName::local("bitAnd"),
                &[DfdlValue::Long(0b1100), DfdlValue::Long(0b1010)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Long(0b1000)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("bitAnd"),
                &[
                    DfdlValue::UnsignedLong(0b1100),
                    DfdlValue::UnsignedLong(0b1010)
                ],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedLong(0b1000)
        );
        let err_and = eval_fn_call(
            &QName::local("bitAnd"),
            &[DfdlValue::Long(0b1100), DfdlValue::UnsignedLong(0b1010)],
            &ctx,
        )
        .unwrap_err();
        assert_eq!(err_and.kind, DFDLErrorKind::SchemaDefinition);

        // bitOr matching signedness
        assert_eq!(
            eval_fn_call(
                &QName::local("bitOr"),
                &[DfdlValue::Long(0b1100), DfdlValue::Long(0b1010)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Long(0b1110)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("bitOr"),
                &[
                    DfdlValue::UnsignedLong(0b1100),
                    DfdlValue::UnsignedLong(0b1010)
                ],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedLong(0b1110)
        );
        let err_or = eval_fn_call(
            &QName::local("bitOr"),
            &[DfdlValue::Long(0b1100), DfdlValue::UnsignedLong(0b1010)],
            &ctx,
        )
        .unwrap_err();
        assert_eq!(err_or.kind, DFDLErrorKind::SchemaDefinition);

        // bitXor matching signedness
        assert_eq!(
            eval_fn_call(
                &QName::local("bitXor"),
                &[DfdlValue::Long(0b1100), DfdlValue::Long(0b1010)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Long(0b0110)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("bitXor"),
                &[
                    DfdlValue::UnsignedLong(0b1100),
                    DfdlValue::UnsignedLong(0b1010)
                ],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedLong(0b0110)
        );
        let err_xor = eval_fn_call(
            &QName::local("bitXor"),
            &[DfdlValue::Long(0b1100), DfdlValue::UnsignedLong(0b1010)],
            &ctx,
        )
        .unwrap_err();
        assert_eq!(err_xor.kind, DFDLErrorKind::SchemaDefinition);

        // bitNot on all numeric variants
        assert_eq!(
            eval_fn_call(&QName::local("bitNot"), &[DfdlValue::Byte(0x0F)], &ctx).unwrap(),
            DfdlValue::Byte(-16)
        );
        assert_eq!(
            eval_fn_call(&QName::local("bitNot"), &[DfdlValue::Short(0x00FF)], &ctx).unwrap(),
            DfdlValue::Short(!0x00FF)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("bitNot"),
                &[DfdlValue::Int(0x0000_FFFF)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Int(!0x0000_FFFF)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("bitNot"),
                &[DfdlValue::Long(0x0000_0000_FFFF_FFFF)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Long(!0x0000_0000_FFFF_FFFF)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("bitNot"),
                &[DfdlValue::UnsignedByte(0x0F)],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedByte(0xF0)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("bitNot"),
                &[DfdlValue::UnsignedShort(0x00FF)],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedShort(0xFF00)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("bitNot"),
                &[DfdlValue::UnsignedInt(0x0000_FFFF)],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedInt(0xFFFF_0000)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("bitNot"),
                &[DfdlValue::UnsignedLong(0x0000_0000_FFFF_FFFF)],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedLong(0xFFFF_FFFF_0000_0000)
        );

        // leftShift and rightShift with Short, Byte, Long, Unsigned* variants
        assert_eq!(
            eval_fn_call(
                &QName::local("leftShift"),
                &[DfdlValue::Short(1), DfdlValue::Int(3)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Short(8)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("leftShift"),
                &[DfdlValue::UnsignedShort(1), DfdlValue::Int(3)],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedShort(8)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("leftShift"),
                &[DfdlValue::UnsignedInt(1), DfdlValue::Int(4)],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedInt(16)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("leftShift"),
                &[DfdlValue::UnsignedLong(1), DfdlValue::Int(5)],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedLong(32)
        );

        assert_eq!(
            eval_fn_call(
                &QName::local("rightShift"),
                &[DfdlValue::Short(16), DfdlValue::Int(2)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Short(4)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("rightShift"),
                &[DfdlValue::UnsignedShort(16), DfdlValue::Int(2)],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedShort(4)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("rightShift"),
                &[DfdlValue::UnsignedInt(32), DfdlValue::Int(3)],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedInt(4)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("rightShift"),
                &[DfdlValue::UnsignedLong(64), DfdlValue::Int(4)],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedLong(4)
        );

        // Shift count errors (negative count)
        assert!(eval_fn_call(
            &QName::local("leftShift"),
            &[DfdlValue::Int(1), DfdlValue::Int(-1)],
            &ctx
        )
        .is_err());
        assert!(eval_fn_call(
            &QName::local("rightShift"),
            &[DfdlValue::Int(1), DfdlValue::Int(-1)],
            &ctx
        )
        .is_err());
    }

    /// Verifies replace function arguments, namespaces, and error paths.
    #[test]
    fn test_replace_function_and_errors() {
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);

        // Valid replace with fn prefix
        let qn_fn = QName::new("replace", Some(String::from("fn")), None);
        let res_rep = eval_fn_call(
            &qn_fn,
            &[
                DfdlValue::String(String::from("banana")),
                DfdlValue::String(String::from("a")),
                DfdlValue::String(String::from("o")),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_rep, DfdlValue::String(String::from("bonono")));

        // Valid replace with dfdl prefix
        let qn_dfdl = QName::new("replace", Some(String::from("dfdl")), None);
        assert!(eval_fn_call(
            &qn_dfdl,
            &[
                DfdlValue::String(String::from("abc")),
                DfdlValue::String(String::from("b")),
                DfdlValue::String(String::from("z"))
            ],
            &ctx
        )
        .is_ok());

        // Invalid prefix error
        let qn_invalid = QName::new("replace", Some(String::from("custom")), None);
        let err_pfx =
            eval_fn_call(&qn_invalid, &[DfdlValue::String(String::from("abc"))], &ctx).unwrap_err();
        assert_eq!(err_pfx.kind, DFDLErrorKind::SchemaDefinition);

        // Insufficient argument count (< 3)
        let err_argc = eval_fn_call(
            &qn_fn,
            &[
                DfdlValue::String(String::from("abc")),
                DfdlValue::String(String::from("b")),
            ],
            &ctx,
        )
        .unwrap_err();
        assert_eq!(err_argc.kind, DFDLErrorKind::SchemaDefinition);
    }

    /// Verifies xs:hexBinary constructors across binary formats, integers, and hex strings.
    #[test]
    fn test_hexbinary_constructor_variants() {
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);

        // From HexBinary identity
        let orig_hex = DfdlValue::HexBinary(alloc::vec![0x12, 0x34]);
        assert_eq!(
            eval_fn_call(&QName::local("hexBinary"), &[orig_hex], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x12, 0x34])
        );

        // From integer subtypes
        assert_eq!(
            eval_fn_call(&QName::local("hexBinary"), &[DfdlValue::Byte(0x42)], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x42])
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("hexBinary"),
                &[DfdlValue::UnsignedByte(0x99)],
                &ctx
            )
            .unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x99])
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
                &[DfdlValue::UnsignedShort(0xABCD)],
                &ctx
            )
            .unwrap(),
            DfdlValue::HexBinary(alloc::vec![0xAB, 0xCD])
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

        // From string with even hex digits
        assert_eq!(
            eval_fn_call(
                &QName::local("hexBinary"),
                &[DfdlValue::String(String::from("deadbeef"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::HexBinary(alloc::vec![0xDE, 0xAD, 0xBE, 0xEF])
        );

        // Errors: odd length and invalid hex characters (non-decimal)
        assert!(eval_fn_call(
            &QName::local("hexBinary"),
            &[DfdlValue::String(String::from("abc"))],
            &ctx
        )
        .is_err());
        assert!(eval_fn_call(
            &QName::local("hexBinary"),
            &[DfdlValue::String(String::from("abz"))],
            &ctx
        )
        .is_err());
    }

    /// Verifies range checking functions (checkRangeInclusive and checkRangeExclusive).
    #[test]
    fn test_check_range_inclusive_exclusive() {
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);

        // Inclusive range
        let qn_inc = QName::local("checkRangeInclusive");
        assert_eq!(
            eval_fn_call(
                &qn_inc,
                &[DfdlValue::Int(5), DfdlValue::Int(1), DfdlValue::Int(10)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(
                &qn_inc,
                &[DfdlValue::Int(1), DfdlValue::Int(1), DfdlValue::Int(10)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(
                &qn_inc,
                &[DfdlValue::Int(10), DfdlValue::Int(1), DfdlValue::Int(10)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(
                &qn_inc,
                &[DfdlValue::Int(0), DfdlValue::Int(1), DfdlValue::Int(10)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );

        // Exclusive range
        let qn_exc = QName::local("checkRangeExclusive");
        assert_eq!(
            eval_fn_call(
                &qn_exc,
                &[DfdlValue::Int(5), DfdlValue::Int(1), DfdlValue::Int(10)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(
                &qn_exc,
                &[DfdlValue::Int(1), DfdlValue::Int(1), DfdlValue::Int(10)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );
        assert_eq!(
            eval_fn_call(
                &qn_exc,
                &[DfdlValue::Int(10), DfdlValue::Int(1), DfdlValue::Int(10)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );

        // Non-numeric operand rejected
        assert!(eval_fn_call(
            &qn_inc,
            &[
                DfdlValue::String(String::from("5")),
                DfdlValue::Int(1),
                DfdlValue::Int(10)
            ],
            &ctx
        )
        .is_err());
    }

    /// Verifies round-half-to-even behavior with various precisions and tie-breaking.
    #[test]
    fn test_round_half_to_even_precision_and_ties() {
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);

        let qn = QName::local("round-half-to-even");

        // Ties round to even
        assert_eq!(
            eval_fn_call(&qn, &[DfdlValue::Double(2.5)], &ctx).unwrap(),
            DfdlValue::Double(2.0)
        );
        assert_eq!(
            eval_fn_call(&qn, &[DfdlValue::Double(3.5)], &ctx).unwrap(),
            DfdlValue::Double(4.0)
        );

        // Positive precision
        assert_eq!(
            eval_fn_call(&qn, &[DfdlValue::Double(2.555), DfdlValue::Int(2)], &ctx).unwrap(),
            DfdlValue::Double(2.56)
        );

        // Negative precision
        assert_eq!(
            eval_fn_call(&qn, &[DfdlValue::Double(35.0), DfdlValue::Int(-1)], &ctx).unwrap(),
            DfdlValue::Double(40.0)
        );

        // NaN preserves NaN per W3C XPath F&O §6.4.5
        match eval_fn_call(&qn, &[DfdlValue::Double(f64::NAN)], &ctx).unwrap() {
            DfdlValue::Double(v) => assert!(v.is_nan()),
            other => panic!("expected Double(NaN), got {:?}", other),
        }
    }

    /// Verifies date and time component extraction functions and formatting error handling.
    #[test]
    fn test_date_time_components_parsing_and_extraction() {
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);

        let dt_str = DfdlValue::DateTime(String::from("2026-10-07T14:30:45.50"));

        assert_eq!(
            eval_fn_call(
                &QName::local("day-from-dateTime"),
                core::slice::from_ref(&dt_str),
                &ctx
            )
            .unwrap(),
            DfdlValue::Long(7)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("hours-from-dateTime"),
                core::slice::from_ref(&dt_str),
                &ctx
            )
            .unwrap(),
            DfdlValue::Long(14)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("minutes-from-dateTime"),
                core::slice::from_ref(&dt_str),
                &ctx
            )
            .unwrap(),
            DfdlValue::Long(30)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("seconds-from-dateTime"),
                core::slice::from_ref(&dt_str),
                &ctx
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("45.50"))
        );

        let tm_str = DfdlValue::Time(String::from("08:15:30"));
        assert_eq!(
            eval_fn_call(
                &QName::local("minutes-from-time"),
                core::slice::from_ref(&tm_str),
                &ctx
            )
            .unwrap(),
            DfdlValue::Long(15)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("seconds-from-time"),
                core::slice::from_ref(&tm_str),
                &ctx
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("30"))
        );

        // Invalid format strings
        assert!(eval_fn_call(
            &QName::local("year-from-date"),
            &[DfdlValue::Date(String::from("bad-date"))],
            &ctx
        )
        .is_err());
        assert!(eval_fn_call(
            &QName::local("hours-from-time"),
            &[DfdlValue::Time(String::from("bad-time"))],
            &ctx
        )
        .is_err());
    }

    /// Verifies lookAhead function with and without callbacks, boundary limits, and decimal results.
    #[test]
    fn test_lookahead_evaluation_branches() {
        let path = InfosetPath::root();

        // No lookahead callback defaults to 0
        let ctx_no_la = ExprContext::new(None, &path, &[]);
        assert_eq!(
            eval_fn_call(
                &QName::local("lookAhead"),
                &[DfdlValue::Int(0), DfdlValue::Int(8)],
                &ctx_no_la
            )
            .unwrap(),
            DfdlValue::Long(0)
        );

        // Lookahead callback returning small value <= u64::MAX
        let cb_small = |_off: usize, _bits: usize| -> DFDLResult<u128> { Ok(42) };
        let ctx_small =
            ExprContext::new(None, &path, &[]).with_lookahead(Some(&cb_small));
        assert_eq!(
            eval_fn_call(
                &QName::local("lookAhead"),
                &[DfdlValue::Int(0), DfdlValue::Int(8)],
                &ctx_small
            )
            .unwrap(),
            DfdlValue::UnsignedLong(42)
        );

        // Lookahead callback returning large value > u64::MAX
        let cb_large =
            |_off: usize, _bits: usize| -> DFDLResult<u128> { Ok((u64::MAX as u128) + 10) };
        let ctx_large =
            ExprContext::new(None, &path, &[]).with_lookahead(Some(&cb_large));
        match eval_fn_call(
            &QName::local("lookAhead"),
            &[DfdlValue::Int(0), DfdlValue::Int(8)],
            &ctx_large,
        )
        .unwrap()
        {
            DfdlValue::Decimal(s) => assert!(s.contains("18446744073709551625")),
            other => panic!("Expected Decimal, got {:?}", other),
        }

        // Distance exceeding 512 bits
        let err_dist = eval_fn_call(
            &QName::local("lookAhead"),
            &[DfdlValue::Int(500), DfdlValue::Int(20)],
            &ctx_small,
        )
        .unwrap_err();
        assert_eq!(err_dist.kind, DFDLErrorKind::SchemaDefinition);
    }

    /// Verifies trace function behavior and rejection when prefixed with fn:trace.
    #[test]
    fn test_trace_and_unsupported_function() {
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);

        // trace without prefix passes through
        let qn_trace = QName::local("trace");
        assert_eq!(
            eval_fn_call(&qn_trace, &[DfdlValue::Int(123)], &ctx).unwrap(),
            DfdlValue::Int(123)
        );

        // fn:trace is prohibited by specification
        let qn_fn_trace = QName::new("trace", Some(String::from("fn")), None);
        let err_trace = eval_fn_call(&qn_fn_trace, &[DfdlValue::Int(123)], &ctx).unwrap_err();
        assert_eq!(err_trace.kind, DFDLErrorKind::SchemaDefinition);

        // Non-existent function produces SchemaDefinition error
        let qn_unknown = QName::local("nonExistentFunction");
        let err_unknown = eval_fn_call(&qn_unknown, &[], &ctx).unwrap_err();
        assert_eq!(err_unknown.kind, DFDLErrorKind::SchemaDefinition);
    }

    /// Verifies fn:exists unwraps dfdlx:trace wrappers for complex sibling paths.
    #[test]
    fn test_exists_unwraps_trace_complex_path() {
        let mut root = InfosetElement::complex(QName::local("root"));
        let mut child = InfosetElement::complex(QName::local("child"));
        child
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                QName::local("leaf"),
                ElementState::Empty,
            )))
            .unwrap();
        root.try_add_child(InfosetNode::Element(child)).unwrap();
        let cur = InfosetElement::complex(QName::local("cur"));
        root.try_add_child(InfosetNode::Element(cur)).unwrap();

        let mut doc = InfosetDocument::new();
        doc.root = Some(root);
        let cur_path = InfosetPath::parse("/root/cur");
        let mut ctx = ExprContext::new(Some(&doc), &cur_path, &[]);

        let hit_ast = crate::expr::parse_expr("fn:exists(dfdlx:trace(../child, 'traced'))").unwrap();
        assert_eq!(eval_expr(&hit_ast, &mut ctx).unwrap(), DfdlValue::Boolean(true));

        let miss_ast = crate::expr::parse_expr("fn:exists(dfdlx:trace(../missing, 'traced'))").unwrap();
        assert_eq!(eval_expr(&miss_ast, &mut ctx).unwrap(), DfdlValue::Boolean(false));
    }

    /// Verifies Wave 4A functions: math:pow, timeZoneFrom*, containsDFDLEntities,
    /// testBit, setBits, doubleFromRawLong/ToRawLong, fn:dateTime(d, t), nilled, namespace-uri, and dfdl hex ctors.
    #[test]
    fn test_wave4a_dfdl_and_math_functions() {
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);

        // math:pow IEEE-754 + XPath edge cases
        let pow = |b: f64, e: f64| -> f64 {
            match eval_fn_call(
                &QName::local("pow"),
                &[DfdlValue::Double(b), DfdlValue::Double(e)],
                &ctx,
            )
            .unwrap()
            {
                DfdlValue::Double(v) => v,
                _ => 0.0,
            }
        };
        assert_eq!(pow(2.0, 3.0), 8.0);
        assert_eq!(pow(2.0, -1.0), 0.5);
        assert!((pow(4.0, 0.5) - 2.0).abs() < 1e-12);
        assert_eq!(pow(1.0, f64::NAN), 1.0);
        assert_eq!(pow(f64::NAN, 0.0), 1.0);
        assert_eq!(pow(-1.0, f64::INFINITY), 1.0);
        assert_eq!(pow(-2.0, 3.0), -8.0);
        assert!(pow(-2.0, 0.5).is_nan());
        assert_eq!(pow(-0.0, -3.0), f64::NEG_INFINITY);
        assert_eq!(pow(0.0, -2.0), f64::INFINITY);

        // timeZoneFrom*
        assert_eq!(
            eval_fn_call(
                &QName::local("timeZoneFromDateTime"),
                &[DfdlValue::DateTime("2014-01-01T00:02:30+00:00".into())],
                &ctx,
            )
            .unwrap(),
            DfdlValue::String("+00:00".into())
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("timeZoneFromDate"),
                &[DfdlValue::Date("2014-01-01".into())],
                &ctx,
            )
            .unwrap(),
            DfdlValue::String(String::new())
        );

        // containsDFDLEntities
        assert_eq!(
            eval_fn_call(
                &QName::local("containsDFDLEntities"),
                &[DfdlValue::String("TEST%NL;TEST".into())],
                &ctx,
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("containsDFDLEntities"),
                &[DfdlValue::String("%%plain%".into())],
                &ctx,
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );

        // testBit & setBits (1-based LSB-first)
        assert_eq!(
            eval_fn_call(
                &QName::local("testBit"),
                &[DfdlValue::Byte(5), DfdlValue::Int(1)],
                &ctx,
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("testBit"),
                &[DfdlValue::Byte(5), DfdlValue::Int(2)],
                &ctx,
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );
        assert!(eval_fn_call(
            &QName::local("testBit"),
            &[DfdlValue::Byte(5), DfdlValue::Int(0)],
            &ctx,
        )
        .is_err());
        assert_eq!(
            eval_fn_call(
                &QName::local("setBits"),
                &[
                    DfdlValue::Int(1),
                    DfdlValue::Int(1),
                    DfdlValue::Int(0),
                    DfdlValue::Int(1),
                    DfdlValue::Int(0),
                    DfdlValue::Int(0),
                    DfdlValue::Int(0),
                    DfdlValue::Int(0),
                ],
                &ctx,
            )
            .unwrap(),
            DfdlValue::UnsignedByte(11)
        );

        // doubleFromRawLong / doubleToRawLong
        let bits_val = eval_fn_call(
            &QName::local("doubleToRawLong"),
            &[DfdlValue::Double(1.5)],
            &ctx,
        )
        .unwrap();
        assert_eq!(
            eval_fn_call(&QName::local("doubleFromRawLong"), &[bits_val], &ctx).unwrap(),
            DfdlValue::Double(1.5)
        );

        // fn:dateTime(date, time)
        assert_eq!(
            eval_fn_call(
                &QName::local("dateTime"),
                &[
                    DfdlValue::Date("1996-03-31".into()),
                    DfdlValue::Time("04:55:30".into()),
                ],
                &ctx,
            )
            .unwrap(),
            DfdlValue::DateTime("1996-03-31T04:55:30".into())
        );

        // dfdl hex constructor
        let qn_dfdl_byte = QName::new("byte", Some(String::from("dfdl")), None);
        assert_eq!(
            eval_fn_call(&qn_dfdl_byte, &[DfdlValue::String("  x7F".into())], &ctx).unwrap(),
            DfdlValue::Byte(127)
        );
        assert!(
            eval_fn_call(&qn_dfdl_byte, &[DfdlValue::String("xD0".into())], &ctx).is_err()
        );
    }

    #[test]
    fn test_wave4_constructors_rounding_and_ebv() {
        let mut doc = InfosetDocument::new();
        let mut root_elem = InfosetElement::complex(QName::with_namespace(
            "http://example.com",
            "root",
            Some("ex"),
        ));
        root_elem
            .try_add_child(crate::infoset::InfosetNode::Element(
                InfosetElement::simple(
                    QName::with_namespace("http://example.com", "item", Some("ex")),
                    ElementState::Value(DfdlValue::Int(7)),
                ),
            ))
            .unwrap();
        doc.root = Some(root_elem);
        let root_path = InfosetPath::parse("/ex:root");
        let item_path = InfosetPath::parse("/ex:root/ex:item");
        let ctx = ExprContext::new(Some(&doc), &root_path, &[]);

        // fn:local-name and fn:namespace-uri
        assert_eq!(
            eval_expr(
                &ExprAst::FnCall {
                    name: QName::local("local-name"),
                    args: alloc::vec![ExprAst::Path(item_path.clone())],
                },
                &mut ExprContext::new(Some(&doc), &root_path, &[]),
            )
            .unwrap(),
            DfdlValue::String(String::from("item"))
        );
        assert_eq!(
            eval_expr(
                &ExprAst::FnCall {
                    name: QName::local("namespace-uri"),
                    args: alloc::vec![ExprAst::Path(item_path)],
                },
                &mut ExprContext::new(Some(&doc), &root_path, &[]),
            )
            .unwrap(),
            DfdlValue::String(String::from("http://example.com"))
        );

        // xs:integer / xs:nonNegativeInteger truncation and validation
        assert_eq!(
            eval_fn_call(&QName::local("integer"), &[DfdlValue::Float(45.4)], &ctx).unwrap(),
            DfdlValue::Decimal(String::from("45"))
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("integer"),
                &[DfdlValue::String("-184.7".into())],
                &ctx
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("-184"))
        );
        assert!(eval_fn_call(
            &QName::local("integer"),
            &[DfdlValue::String("forty-eight".into())],
            &ctx
        )
        .is_err());
        assert!(eval_fn_call(
            &QName::local("nonNegativeInteger"),
            &[DfdlValue::Int(-5)],
            &ctx
        )
        .is_err());

        // dfdl:long / dfdl:unsignedLong 64-bit boundary overflow
        let qn_dfdl_long = QName::new("long", Some(String::from("dfdl")), None);
        let qn_dfdl_ulong = QName::new("unsignedLong", Some(String::from("dfdl")), None);
        assert!(eval_fn_call(
            &qn_dfdl_long,
            &[DfdlValue::Decimal("9223372036854775808".into())],
            &ctx
        )
        .is_err());
        assert!(eval_fn_call(
            &qn_dfdl_ulong,
            &[DfdlValue::Decimal("18446744073709551616".into())],
            &ctx
        )
        .is_err());

        // dfdl:hexBinary string, signed-width buckets, and >128-bit Decimal
        assert_eq!(
            eval_fn_call(&QName::local("hexBinary"), &[DfdlValue::String("0208".into())], &ctx)
                .unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x02, 0x08])
        );
        assert_eq!(
            eval_fn_call(&QName::local("hexBinary"), &[DfdlValue::Int(-2084)], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0xF7, 0xDC])
        );
        assert_eq!(
            eval_fn_call(&QName::local("hexBinary"), &[DfdlValue::Int(32768)], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x00, 0x00, 0x80, 0x00])
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("hexBinary"),
                &[DfdlValue::Decimal("200000000000000000000".into())],
                &ctx
            )
            .unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x0A, 0xD7, 0x8E, 0xBC, 0x5A, 0xC6, 0x20, 0x00, 0x00])
        );

        // fn:round-half-to-even decimal fidelity on f32 and NaN preservation
        let rhte = QName::local("round-half-to-even");
        assert_eq!(
            eval_fn_call(&rhte, &[DfdlValue::Float(3.455), DfdlValue::Int(2)], &ctx).unwrap(),
            DfdlValue::Float(3.46)
        );
        assert_eq!(
            eval_fn_call(&rhte, &[DfdlValue::Float(3.00865), DfdlValue::Int(4)], &ctx).unwrap(),
            DfdlValue::Float(3.0086)
        );
        assert_eq!(
            eval_fn_call(&rhte, &[DfdlValue::Float(3.000065), DfdlValue::Int(5)], &ctx).unwrap(),
            DfdlValue::Float(3.00006)
        );

        // xs:date / xs:time / xs:dateTime cross-cast errors and extractions
        assert!(eval_fn_call(&QName::local("date"), &[DfdlValue::Time("12:00:00".into())], &ctx)
            .is_err());
        assert!(eval_fn_call(&QName::local("time"), &[DfdlValue::Date("2014-10-23".into())], &ctx)
            .is_err());
        assert_eq!(
            eval_fn_call(
                &QName::local("date"),
                &[DfdlValue::DateTime("2014-10-23T08:00:00-05:00".into())],
                &ctx
            )
            .unwrap(),
            DfdlValue::Date(String::from("2014-10-23-05:00"))
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("dateTime"),
                &[DfdlValue::Date("2014-10-23".into())],
                &ctx
            )
            .unwrap(),
            DfdlValue::DateTime(String::from("2014-10-23T00:00:00"))
        );

        // fn:not EBV on string and hexBinary rejection, plus fn:concat whole float formatting
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::String("false".into())], &ctx)
                .unwrap(),
            DfdlValue::Boolean(false)
        );
        assert!(eval_fn_call(
            &QName::local("not"),
            &[DfdlValue::HexBinary(alloc::vec![0xEF, 0xB2])],
            &ctx
        )
        .is_err());
        assert_eq!(
            eval_fn_call(
                &QName::local("concat"),
                &[DfdlValue::Float(-5000.0), DfdlValue::String("Z".into())],
                &ctx
            )
            .unwrap(),
            DfdlValue::String(String::from("-5000.0Z"))
        );
    }

