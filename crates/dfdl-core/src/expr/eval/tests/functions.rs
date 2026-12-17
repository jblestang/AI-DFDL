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
        let ctx = ExprContext::new(None, &path, &[])
            .with_occurs_index(7)
            .with_in_array(true);
        let audf = |local: &str| {
            QName::with_namespace("http://example.com/scala/audfs", local, Some("sgau"))
        };
        let sudf = |local: &str| {
            QName::with_namespace("http://example.com/scala/sudfs", local, Some("sgsu"))
        };
        let udf = |local: &str| {
            QName::with_namespace("http://example.com/scala/iudfs", local, Some("udf"))
        };
        let dfdl = |local: &str| QName::new(local, Some(String::from("dfdl")), None);
        let dfdlx = |local: &str| QName::new(local, Some(String::from("dfdlx")), None);

        // Primitive and boxed integer functions
        assert_eq!(
            eval_fn_call(&audf("primByteFunc"), &[DfdlValue::Int(120)], &ctx).unwrap(),
            DfdlValue::Byte(120)
        );
        assert_eq!(
            eval_fn_call(&audf("boxedByteFunc"), &[DfdlValue::Int(121)], &ctx).unwrap(),
            DfdlValue::Byte(121)
        );
        assert_eq!(
            eval_fn_call(
                &audf("primByteArrayFunc"),
                &[DfdlValue::String(String::from("data"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::String(String::from("data"))
        );
        assert_eq!(
            eval_fn_call(&audf("primShortFunc"), &[DfdlValue::Int(300)], &ctx).unwrap(),
            DfdlValue::Short(300)
        );
        assert_eq!(
            eval_fn_call(&audf("boxedShortFunc"), &[DfdlValue::Int(301)], &ctx).unwrap(),
            DfdlValue::Short(301)
        );
        assert_eq!(
            eval_fn_call(&audf("primLongFunc"), &[DfdlValue::Int(500)], &ctx).unwrap(),
            DfdlValue::Long(500)
        );
        assert_eq!(
            eval_fn_call(&audf("boxedLongFunc"), &[DfdlValue::Int(501)], &ctx).unwrap(),
            DfdlValue::Long(501)
        );

        // Floating point and boolean primitive functions
        assert_eq!(
            eval_fn_call(
                &audf("primDoubleFunc"),
                &[DfdlValue::String(String::from("98.765"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Double(98.765)
        );
        assert_eq!(
            eval_fn_call(&audf("boxedDoubleFunc"), &[DfdlValue::Int(42)], &ctx).unwrap(),
            DfdlValue::Double(42.0)
        );
        assert_eq!(
            eval_fn_call(
                &audf("primFloatFunc"),
                &[DfdlValue::String(String::from("2.5"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Float(2.5)
        );
        assert_eq!(
            eval_fn_call(&audf("boxedFloatFunc"), &[DfdlValue::Int(10)], &ctx).unwrap(),
            DfdlValue::Float(10.0)
        );
        assert_eq!(
            eval_fn_call(&audf("primBooleanFunc"), &[DfdlValue::Int(1)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(&audf("boxedBooleanFunc"), &[DfdlValue::Int(0)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );

        // Java BigInteger / BigDecimal interop
        assert_eq!(
            eval_fn_call(
                &audf("javaBigDecimalFunc"),
                &[DfdlValue::String(String::from("123.456"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("123.456"))
        );
        assert_eq!(
            eval_fn_call(
                &audf("javaBigIntegerFunc"),
                &[DfdlValue::String(String::from("999999"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("999999"))
        );

        // Greeting and arithmetic helper functions
        assert_eq!(
            eval_fn_call(&sudf("sayHello"), &[], &ctx).unwrap(),
            DfdlValue::String(String::from("Hello"))
        );
        assert_eq!(
            eval_fn_call(
                &udf("addBoxed"),
                &[DfdlValue::Int(10), DfdlValue::Int(20)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Int(30)
        );
        assert_eq!(
            eval_fn_call(
                &udf("addPrimitive"),
                &[DfdlValue::String(String::from("15")), DfdlValue::Long(5)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Int(20)
        );
        assert!(eval_fn_call(
            &udf("addPrimitive"),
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
            eval_fn_call(&dfdl("occursIndex"), &[], &ctx).unwrap(),
            DfdlValue::Long(7)
        );
        assert_eq!(
            eval_fn_call(&dfdlx("currentPosition"), &[], &ctx).unwrap(),
            DfdlValue::Long(0)
        );
        for (pos, exp_bits, exp_bytes) in [(0usize, 1i64, 1i64), (1, 2, 1), (9, 10, 2)] {
            let pos_ctx = ExprContext::new(None, &path, &[]).with_current_bit_pos(pos);
            assert_eq!(
                eval_fn_call(
                    &dfdlx("currentPosition"),
                    &[DfdlValue::String("bits".into())],
                    &pos_ctx
                )
                .unwrap(),
                DfdlValue::Long(exp_bits)
            );
            assert_eq!(
                eval_fn_call(
                    &dfdlx("currentPosition"),
                    &[DfdlValue::String("bytes".into())],
                    &pos_ctx
                )
                .unwrap(),
                DfdlValue::Long(exp_bytes)
            );
        }
        let pos_ctx = ExprContext::new(None, &path, &[]).with_current_bit_pos(0);
        assert!(eval_fn_call(
            &dfdlx("currentPosition"),
            &[DfdlValue::String("characters".into())],
            &pos_ctx
        )
        .is_err());

        // Count function: scalar atomic values (including '') have count 1; empty sequence has count 0.
        assert_eq!(
            eval_fn_call(
                &QName::local("count"),
                &[DfdlValue::String(String::new())],
                &ctx
            )
            .unwrap(),
            DfdlValue::Long(1)
        );
        assert_eq!(
            eval_fn_call(&QName::local("count"), &[], &ctx).unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
        assert_eq!(
            eval_fn_call(&QName::local("count"), &[DfdlValue::Int(42)], &ctx).unwrap(),
            DfdlValue::Long(1)
        );
        assert_eq!(
            eval_fn_call(&QName::local("count"), &[], &ctx).unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
    }

    /// Verifies bitwise operations (bitAnd, bitOr, bitXor, bitNot, shift) and signedness constraints.
    #[test]
    fn test_bitwise_all_variants() {
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);
        let dfdlx = |local: &str| QName::new(local, Some(String::from("dfdlx")), None);

        // bitAnd matching signedness
        assert_eq!(
            eval_fn_call(
                &dfdlx("bitAnd"),
                &[DfdlValue::Long(0b1100), DfdlValue::Long(0b1010)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Long(0b1000)
        );
        assert_eq!(
            eval_fn_call(
                &dfdlx("bitAnd"),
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
            &dfdlx("bitAnd"),
            &[DfdlValue::Long(0b1100), DfdlValue::UnsignedLong(0b1010)],
            &ctx,
        )
        .unwrap_err();
        assert_eq!(err_and.kind, DFDLErrorKind::SchemaDefinition);

        // bitOr matching signedness
        assert_eq!(
            eval_fn_call(
                &dfdlx("bitOr"),
                &[DfdlValue::Long(0b1100), DfdlValue::Long(0b1010)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Long(0b1110)
        );
        assert_eq!(
            eval_fn_call(
                &dfdlx("bitOr"),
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
            &dfdlx("bitOr"),
            &[DfdlValue::Long(0b1100), DfdlValue::UnsignedLong(0b1010)],
            &ctx,
        )
        .unwrap_err();
        assert_eq!(err_or.kind, DFDLErrorKind::SchemaDefinition);

        // bitXor matching signedness
        assert_eq!(
            eval_fn_call(
                &dfdlx("bitXor"),
                &[DfdlValue::Long(0b1100), DfdlValue::Long(0b1010)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Long(0b0110)
        );
        assert_eq!(
            eval_fn_call(
                &dfdlx("bitXor"),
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
            &dfdlx("bitXor"),
            &[DfdlValue::Long(0b1100), DfdlValue::UnsignedLong(0b1010)],
            &ctx,
        )
        .unwrap_err();
        assert_eq!(err_xor.kind, DFDLErrorKind::SchemaDefinition);

        // bitNot on all numeric variants
        assert_eq!(
            eval_fn_call(&dfdlx("bitNot"), &[DfdlValue::Byte(0x0F)], &ctx).unwrap(),
            DfdlValue::Byte(-16)
        );
        assert_eq!(
            eval_fn_call(&dfdlx("bitNot"), &[DfdlValue::Short(0x00FF)], &ctx).unwrap(),
            DfdlValue::Short(!0x00FF)
        );
        assert_eq!(
            eval_fn_call(&dfdlx("bitNot"), &[DfdlValue::Int(0x0000_FFFF)], &ctx).unwrap(),
            DfdlValue::Int(!0x0000_FFFF)
        );
        assert_eq!(
            eval_fn_call(
                &dfdlx("bitNot"),
                &[DfdlValue::Long(0x0000_0000_FFFF_FFFF)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Long(!0x0000_0000_FFFF_FFFF)
        );
        assert_eq!(
            eval_fn_call(&dfdlx("bitNot"), &[DfdlValue::UnsignedByte(0x0F)], &ctx).unwrap(),
            DfdlValue::UnsignedByte(0xF0)
        );
        assert_eq!(
            eval_fn_call(&dfdlx("bitNot"), &[DfdlValue::UnsignedShort(0x00FF)], &ctx).unwrap(),
            DfdlValue::UnsignedShort(0xFF00)
        );
        assert_eq!(
            eval_fn_call(
                &dfdlx("bitNot"),
                &[DfdlValue::UnsignedInt(0x0000_FFFF)],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedInt(0xFFFF_0000)
        );
        assert_eq!(
            eval_fn_call(
                &dfdlx("bitNot"),
                &[DfdlValue::UnsignedLong(0x0000_0000_FFFF_FFFF)],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedLong(0xFFFF_FFFF_0000_0000)
        );

        // leftShift and rightShift with Short, Byte, Long, Unsigned* variants
        assert_eq!(
            eval_fn_call(
                &dfdlx("leftShift"),
                &[DfdlValue::Short(1), DfdlValue::Int(3)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Short(8)
        );
        assert_eq!(
            eval_fn_call(
                &dfdlx("leftShift"),
                &[DfdlValue::UnsignedShort(1), DfdlValue::Int(3)],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedShort(8)
        );
        assert_eq!(
            eval_fn_call(
                &dfdlx("leftShift"),
                &[DfdlValue::UnsignedInt(1), DfdlValue::Int(4)],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedInt(16)
        );
        assert_eq!(
            eval_fn_call(
                &dfdlx("leftShift"),
                &[DfdlValue::UnsignedLong(1), DfdlValue::Int(5)],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedLong(32)
        );

        assert_eq!(
            eval_fn_call(
                &dfdlx("rightShift"),
                &[DfdlValue::Short(16), DfdlValue::Int(2)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Short(4)
        );
        assert_eq!(
            eval_fn_call(
                &dfdlx("rightShift"),
                &[DfdlValue::UnsignedShort(16), DfdlValue::Int(2)],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedShort(4)
        );
        assert_eq!(
            eval_fn_call(
                &dfdlx("rightShift"),
                &[DfdlValue::UnsignedInt(32), DfdlValue::Int(3)],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedInt(4)
        );
        assert_eq!(
            eval_fn_call(
                &dfdlx("rightShift"),
                &[DfdlValue::UnsignedLong(64), DfdlValue::Int(4)],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedLong(4)
        );

        // Shift count errors (negative count)
        assert!(eval_fn_call(
            &dfdlx("leftShift"),
            &[DfdlValue::Int(1), DfdlValue::Int(-1)],
            &ctx
        )
        .is_err());
        assert!(eval_fn_call(
            &dfdlx("rightShift"),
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

        // Valid replace in the TDML Java UDF stringfunctions namespace; fn:replace is unsupported (SDE).
        let qn_fn = QName::new("replace", Some(String::from("fn")), None);
        assert_eq!(
            eval_fn_call(
                &qn_fn,
                &[
                    DfdlValue::String(String::from("banana")),
                    DfdlValue::String(String::from("a")),
                    DfdlValue::String(String::from("o")),
                ],
                &ctx,
            )
            .unwrap_err()
            .kind,
            DFDLErrorKind::SchemaDefinition
        );
        let qn_udf = QName::with_namespace(
            "urn:example:com:javaudfs:stringfunctions",
            "replace",
            Some("str"),
        );
        let res_rep = eval_fn_call(
            &qn_udf,
            &[
                DfdlValue::String(String::from("banana")),
                DfdlValue::String(String::from("a")),
                DfdlValue::String(String::from("o")),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_rep, DfdlValue::String(String::from("bonono")));

        // dfdl:replace is outside the fn namespace and must fail with SDE
        let qn_dfdl = QName::new("replace", Some(String::from("dfdl")), None);
        let err_dfdl = eval_fn_call(
            &qn_dfdl,
            &[
                DfdlValue::String(String::from("abc")),
                DfdlValue::String(String::from("b")),
                DfdlValue::String(String::from("z")),
            ],
            &ctx,
        )
        .unwrap_err();
        assert_eq!(err_dfdl.kind, DFDLErrorKind::SchemaDefinition);

        // Invalid prefix error
        let qn_invalid = QName::new("replace", Some(String::from("custom")), None);
        let err_pfx =
            eval_fn_call(&qn_invalid, &[DfdlValue::String(String::from("abc"))], &ctx).unwrap_err();
        assert_eq!(err_pfx.kind, DFDLErrorKind::SchemaDefinition);

        // Insufficient argument count (< 3)
        let err_argc = eval_fn_call(
            &qn_udf,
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
        let dfdl_hb = QName::new("hexBinary", Some(String::from("dfdl")), None);
        let xs_hb = QName::new("hexBinary", Some(String::from("xs")), None);

        // From HexBinary identity (xs:hexBinary and dfdl:hexBinary)
        let orig_hex = DfdlValue::HexBinary(alloc::vec![0x12, 0x34]);
        assert_eq!(
            eval_fn_call(&xs_hb, core::slice::from_ref(&orig_hex), &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x12, 0x34])
        );
        assert_eq!(
            eval_fn_call(&dfdl_hb, &[orig_hex], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x12, 0x34])
        );

        // From integer subtypes (dfdl:hexBinary)
        assert_eq!(
            eval_fn_call(&dfdl_hb, &[DfdlValue::Byte(0x42)], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x42])
        );
        assert_eq!(
            eval_fn_call(&dfdl_hb, &[DfdlValue::UnsignedByte(0x99)], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x99])
        );
        assert_eq!(
            eval_fn_call(&dfdl_hb, &[DfdlValue::Short(0x1234)], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x12, 0x34])
        );
        assert_eq!(
            eval_fn_call(&dfdl_hb, &[DfdlValue::UnsignedShort(0xABCD)], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0xAB, 0xCD])
        );
        assert_eq!(
            eval_fn_call(&dfdl_hb, &[DfdlValue::Int(0x12345678)], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x12, 0x34, 0x56, 0x78])
        );
        // xs:hexBinary rejects integers per DFDL §18.2 / XPath
        assert!(eval_fn_call(&xs_hb, &[DfdlValue::Byte(0x42)], &ctx).is_err());

        // From string with even hex digits
        assert_eq!(
            eval_fn_call(&xs_hb, &[DfdlValue::String(String::from("deadbeef"))], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0xDE, 0xAD, 0xBE, 0xEF])
        );

        // Errors: odd length and invalid hex characters (non-decimal)
        assert!(eval_fn_call(&xs_hb, &[DfdlValue::String(String::from("abc"))], &ctx).is_err());
        assert!(eval_fn_call(&xs_hb, &[DfdlValue::String(String::from("abz"))], &ctx).is_err());
    }

    /// Verifies range checking functions (checkRangeInclusive and checkRangeExclusive).
    #[test]
    fn test_check_range_inclusive_exclusive() {
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);

        // Inclusive range
        let qn_inc = QName::new("checkRangeInclusive", Some(String::from("dfdl")), None);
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
        let qn_exc = QName::new("checkRangeExclusive", Some(String::from("dfdl")), None);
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
            DfdlValue::Decimal(String::from("45.5"))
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
        let dfdlx_la = QName::new("lookAhead", Some(String::from("dfdlx")), None);

        // No lookahead callback defaults to 0
        let ctx_no_la = ExprContext::new(None, &path, &[]);
        assert_eq!(
            eval_fn_call(
                &dfdlx_la,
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
            eval_fn_call(&dfdlx_la, &[DfdlValue::Int(0), DfdlValue::Int(8)], &ctx_small).unwrap(),
            DfdlValue::UnsignedLong(42)
        );

        // Lookahead callback returning large value > u64::MAX
        let cb_large =
            |_off: usize, _bits: usize| -> DFDLResult<u128> { Ok((u64::MAX as u128) + 10) };
        let ctx_large =
            ExprContext::new(None, &path, &[]).with_lookahead(Some(&cb_large));
        match eval_fn_call(&dfdlx_la, &[DfdlValue::Int(0), DfdlValue::Int(8)], &ctx_large).unwrap()
        {
            DfdlValue::Decimal(s) => assert!(s.contains("18446744073709551625")),
            other => panic!("Expected Decimal, got {:?}", other),
        }

        // Distance exceeding 512 bits
        let err_dist = eval_fn_call(
            &dfdlx_la,
            &[DfdlValue::Int(500), DfdlValue::Int(20)],
            &ctx_small,
        )
        .unwrap_err();
        assert_eq!(err_dist.kind, DFDLErrorKind::SchemaDefinition);
    }

    /// Verifies trace function behavior and rejection when prefixed with fn:trace or unprefixed.
    #[test]
    fn test_trace_and_unsupported_function() {
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);

        // dfdlx:trace passes through
        let qn_trace = QName::new("trace", Some(String::from("dfdlx")), None);
        assert_eq!(
            eval_fn_call(&qn_trace, &[DfdlValue::Int(123)], &ctx).unwrap(),
            DfdlValue::Int(123)
        );

        // Unprefixed trace (defaults to fn:) and fn:trace are prohibited
        assert_eq!(
            eval_fn_call(&QName::local("trace"), &[DfdlValue::Int(123)], &ctx)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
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
        let math_q = |local: &str| QName::new(local, Some(String::from("math")), None);
        let dfdl_q = |local: &str| QName::new(local, Some(String::from("dfdl")), None);
        let dfdlx_q = |local: &str| QName::new(local, Some(String::from("dfdlx")), None);

        // math:pow IEEE-754 + XPath edge cases
        let pow = |b: f64, e: f64| -> f64 {
            match eval_fn_call(
                &math_q("pow"),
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
                &dfdl_q("timeZoneFromDateTime"),
                &[DfdlValue::DateTime("2014-01-01T00:02:30+00:00".into())],
                &ctx,
            )
            .unwrap(),
            DfdlValue::String("+00:00".into())
        );
        assert_eq!(
            eval_fn_call(
                &dfdl_q("timeZoneFromDate"),
                &[DfdlValue::Date("2014-01-01".into())],
                &ctx,
            )
            .unwrap(),
            DfdlValue::String(String::new())
        );

        // containsDFDLEntities
        assert_eq!(
            eval_fn_call(
                &dfdl_q("containsDFDLEntities"),
                &[DfdlValue::String("TEST%NL;TEST".into())],
                &ctx,
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(
                &dfdl_q("containsDFDLEntities"),
                &[DfdlValue::String("%%plain%".into())],
                &ctx,
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );

        // testBit & setBits (1-based LSB-first)
        assert_eq!(
            eval_fn_call(
                &dfdl_q("testBit"),
                &[DfdlValue::Byte(5), DfdlValue::Int(1)],
                &ctx,
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(
                &dfdl_q("testBit"),
                &[DfdlValue::Byte(5), DfdlValue::Int(2)],
                &ctx,
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );
        assert!(eval_fn_call(
            &dfdl_q("testBit"),
            &[DfdlValue::Byte(5), DfdlValue::Int(0)],
            &ctx,
        )
        .is_err());
        assert_eq!(
            eval_fn_call(
                &dfdl_q("setBits"),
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
            &dfdlx_q("doubleToRawLong"),
            &[DfdlValue::Double(1.5)],
            &ctx,
        )
        .unwrap();
        assert_eq!(
            eval_fn_call(&dfdlx_q("doubleFromRawLong"), &[bits_val], &ctx).unwrap(),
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

        let xs_q = |local: &str| QName::new(local, Some(String::from("xs")), None);
        let dfdl_hb = QName::new("hexBinary", Some(String::from("dfdl")), None);

        // xs:integer / xs:nonNegativeInteger truncation and validation
        assert_eq!(
            eval_fn_call(&xs_q("integer"), &[DfdlValue::Float(45.4)], &ctx).unwrap(),
            DfdlValue::Decimal(String::from("45"))
        );
        assert_eq!(
            eval_fn_call(&xs_q("integer"), &[DfdlValue::String("-184.7".into())], &ctx).unwrap(),
            DfdlValue::Decimal(String::from("-184"))
        );
        assert_eq!(
            eval_fn_call(&xs_q("integer"), &[DfdlValue::Decimal("-184.7".into())], &ctx).unwrap(),
            DfdlValue::Decimal(String::from("-184"))
        );
        assert!(
            eval_fn_call(&xs_q("integer"), &[DfdlValue::String("forty-eight".into())], &ctx)
                .is_err()
        );
        assert!(
            eval_fn_call(&xs_q("nonNegativeInteger"), &[DfdlValue::Int(-5)], &ctx).is_err()
        );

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
            eval_fn_call(&dfdl_hb, &[DfdlValue::String("0208".into())], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x02, 0x08])
        );
        assert_eq!(
            eval_fn_call(&dfdl_hb, &[DfdlValue::Int(-2084)], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0xF7, 0xDC])
        );
        assert_eq!(
            eval_fn_call(&dfdl_hb, &[DfdlValue::Int(32768)], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x00, 0x00, 0x80, 0x00])
        );
        assert_eq!(
            eval_fn_call(
                &dfdl_hb,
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
        assert!(eval_fn_call(&xs_q("date"), &[DfdlValue::Time("12:00:00".into())], &ctx).is_err());
        assert!(eval_fn_call(&xs_q("time"), &[DfdlValue::Date("2014-10-23".into())], &ctx).is_err());
        assert_eq!(
            eval_fn_call(
                &xs_q("date"),
                &[DfdlValue::DateTime("2014-10-23T08:00:00-05:00".into())],
                &ctx
            )
            .unwrap(),
            DfdlValue::Date(String::from("2014-10-23-05:00"))
        );
        assert_eq!(
            eval_fn_call(
                &xs_q("dateTime"),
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

    /// Verifies Wave C3 XPath 2.0 / DFDL v1.0 §18 & §23 operator, EBV, namespace,
    /// constructor, rounding, calendar, entity, variable, and UDF semantics.
    #[test]
    fn test_wave_c3_operators_ebv_namespaces_and_builtins() {
        let path = InfosetPath::root();
        let mut ctx = ExprContext::new(None, &path, &[]);

        // 1. Exact Decimal addition & equality avoids binary IEEE-754 drift.
        let ast_dec_eq = crate::expr::parse_expr("0.1 + 0.2 eq 0.3").unwrap();
        assert_eq!(
            eval_expr(&ast_dec_eq, &mut ctx).unwrap(),
            DfdlValue::Boolean(true)
        );

        // 2. XPath 2.0 EBV in conditional expressions: non-empty string 'false' is truthy.
        let ast_if_ebv = crate::expr::parse_expr("if ('false') then 1 else 2").unwrap();
        assert_eq!(
            eval_expr(&ast_if_ebv, &mut ctx).unwrap(),
            DfdlValue::Long(1)
        );

        // 3. No implicit string-to-numeric coercion in arithmetic or equality operators.
        let ast_str_add = crate::expr::parse_expr("'1' + 2").unwrap();
        assert_eq!(
            eval_expr(&ast_str_add, &mut ctx).unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
        let ast_str_eq = crate::expr::parse_expr("1 eq '1'").unwrap();
        assert!(eval_expr(&ast_str_eq, &mut ctx).is_err());

        // 4. xs:float arithmetic preserves Float rather than widening silently to Double.
        let ast_float_add = crate::expr::parse_expr("xs:float(1.0) + xs:float(2.0)").unwrap();
        assert_eq!(
            eval_expr(&ast_float_add, &mut ctx).unwrap(),
            DfdlValue::Float(3.0)
        );

        // 5. fn:boolean uses XPath 2.0 EBV while xs:boolean parses XML lexical form.
        let fn_q = |l: &str| QName::new(l, Some(String::from("fn")), None);
        let xs_q = |l: &str| QName::new(l, Some(String::from("xs")), None);
        let dfdl_q = |l: &str| QName::new(l, Some(String::from("dfdl")), None);
        assert_eq!(
            eval_fn_call(&fn_q("boolean"), &[DfdlValue::String("false".into())], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(&xs_q("boolean"), &[DfdlValue::String("false".into())], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );

        // 6. dfdl:hexBinary encodes UnsignedLong as 8 bytes; xs:hexBinary rejects integers.
        assert_eq!(
            eval_fn_call(&dfdl_q("hexBinary"), &[DfdlValue::UnsignedLong(u64::MAX)], &ctx)
                .unwrap(),
            DfdlValue::HexBinary(alloc::vec![0xFF; 8])
        );
        assert!(eval_fn_call(&xs_q("hexBinary"), &[DfdlValue::Int(1)], &ctx).is_err());

        // 7. 64-bit float upper-bound check prevents saturated i64 wraparound in xs:long.
        assert!(eval_fn_call(
            &xs_q("long"),
            &[DfdlValue::Double(9_223_372_036_854_775_808.0)],
            &ctx
        )
        .is_err());

        // 8. fn:abs preserves Short/Byte/Decimal types and rejects signed Int::MIN overflow.
        assert_eq!(
            eval_fn_call(&fn_q("abs"), &[DfdlValue::Short(-5)], &ctx).unwrap(),
            DfdlValue::Short(5)
        );
        assert_eq!(
            eval_fn_call(&fn_q("abs"), &[DfdlValue::Byte(-4)], &ctx).unwrap(),
            DfdlValue::Byte(4)
        );
        assert_eq!(
            eval_fn_call(&fn_q("abs"), &[DfdlValue::Decimal("-1.25".into())], &ctx).unwrap(),
            DfdlValue::Decimal(String::from("1.25"))
        );
        assert_eq!(
            eval_fn_call(&fn_q("abs"), &[DfdlValue::Int(i32::MIN)], &ctx).unwrap(),
            DfdlValue::Long(i64::from(i32::MIN).abs())
        );

        // 9. fn:round-half-to-even with negative precision preserves Int type cleanly.
        assert_eq!(
            eval_fn_call(
                &fn_q("round-half-to-even"),
                &[DfdlValue::Int(25), DfdlValue::Int(-1)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Int(20)
        );

        // 10. Calendar timezone normalization (Z == +00:00) and strict lexical validation.
        let ast_dt_eq = crate::expr::parse_expr(
            "xs:dateTime('2025-01-01T00:00:00Z') eq xs:dateTime('2025-01-01T00:00:00+00:00')",
        )
        .unwrap();
        assert_eq!(
            eval_expr(&ast_dt_eq, &mut ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(
                &fn_q("dateTime"),
                &[
                    DfdlValue::Date("2025-01-01Z".into()),
                    DfdlValue::Time("00:00:00+00:00".into())
                ],
                &ctx
            )
            .unwrap(),
            DfdlValue::DateTime(String::from("2025-01-01T00:00:00Z"))
        );
        assert!(eval_fn_call(
            &xs_q("dateTime"),
            &[DfdlValue::String("2025-02-31T24:59:60+99:99".into())],
            &ctx
        )
        .is_err());

        // 11. dfdl:decodeDFDLEntities rejects entities that do not map to a single character.
        assert!(eval_fn_call(
            &dfdl_q("decodeDFDLEntities"),
            &[DfdlValue::String("%ES;".into())],
            &ctx
        )
        .is_err());

        // 12. Standard §7.4 variables require DFDL namespace; user/unprefixed vars fail.
        let ns_bindings = [
            (String::from("user"), String::from("urn:custom:user")),
            (
                String::from("dfdl"),
                String::from("http://www.ogf.org/dfdl/dfdl-1.0/"),
            ),
        ];
        let mut ns_ctx = ExprContext::new(None, &path, &[]);
        ns_ctx.in_scope_namespaces = &ns_bindings;
        assert!(eval_expr(
            &ExprAst::Variable(QName::new("byteOrder", Some(String::from("user")), None)),
            &mut ns_ctx
        )
        .is_err());
        assert!(eval_expr(&ExprAst::Variable(QName::local("byteOrder")), &mut ns_ctx).is_err());
        assert_eq!(
            eval_expr(
                &ExprAst::Variable(QName::new("byteOrder", Some(String::from("dfdl")), None)),
                &mut ns_ctx
            )
            .unwrap(),
            DfdlValue::String(String::from("bigEndian"))
        );

        // 13. UDF shims are restricted to permitted TDML UDF namespaces.
        assert_eq!(
            eval_fn_call(
                &QName::with_namespace("http://example.com/unknown", "sayHello", Some("udf")),
                &[],
                &ctx
            )
            .unwrap_err()
            .kind,
            DFDLErrorKind::SchemaDefinition
        );
    }

    /// Verifies Wave C4B P2-6: >38-digit decimal overflow/comparison, exact >53-bit `checkRange*`,
    /// strict `dfdl:testBit` args, `div 0`/`mod 0` `ParseError`, and 0-arg `fn:string()`/`fn:string-length()`.
    #[test]
    fn test_wave_c4b_exact_decimal_range_testbit_div0_and_zero_arg_string() {
        use crate::infoset::state::ElementState;
        use crate::infoset::tree::InfosetElement;
        use crate::infoset::InfosetDocument;

        let path = InfosetPath::parse("/root");
        let empty_doc = InfosetDocument::with_root(InfosetElement::simple(
            QName::local("root"),
            ElementState::Value(DfdlValue::String("hello".into())),
        ));
        let ctx = ExprContext::new(Some(&empty_doc), &path, &[]);
        let fn_q = |l: &str| QName::with_namespace("http://www.w3.org/2005/xpath-functions", l, Some("fn"));
        let dfdl_q = |l: &str| QName::with_namespace("http://www.ogf.org/dfdl/dfdl-1.0/", l, Some("dfdl"));

        // 0-arg fn:string() and fn:string-length() read context item `.`.
        assert_eq!(
            eval_fn_call(&fn_q("string"), &[], &ctx).unwrap(),
            DfdlValue::String("hello".into())
        );
        assert_eq!(
            eval_fn_call(&fn_q("string-length"), &[], &ctx).unwrap(),
            DfdlValue::Long(5)
        );

        // >38-digit decimal arithmetic errors instead of silently degrading to f64; comparison stays exact.
        let big40 = DfdlValue::Decimal("1000000000000000000000000000000000000001".into());
        let big40_plus1 = DfdlValue::Decimal("1000000000000000000000000000000000000002".into());
        assert!(crate::expr::eval::operators::eval_add(big40.clone(), DfdlValue::Int(1)).is_err());
        assert_eq!(
            crate::expr::eval::operators::eval_cmp(
                "<",
                big40,
                big40_plus1,
                |o| o == core::cmp::Ordering::Less
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );

        // checkRangeInclusive preserves full >53-bit integer precision.
        let max64 = DfdlValue::Long(i64::MAX);
        let below64 = DfdlValue::Long(i64::MAX - 1);
        assert_eq!(
            eval_fn_call(
                &dfdl_q("checkRangeInclusive"),
                &[below64.clone(), max64.clone(), max64.clone()],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );
        assert_eq!(
            eval_fn_call(
                &dfdl_q("checkRangeExclusive"),
                &[below64, DfdlValue::Long(i64::MAX - 2), max64],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );

        // dfdl:testBit rejects negative Byte and String $bitPos.
        assert!(eval_fn_call(&dfdl_q("testBit"), &[DfdlValue::Byte(-1), DfdlValue::Int(1)], &ctx).is_err());
        assert!(eval_fn_call(&dfdl_q("testBit"), &[DfdlValue::UnsignedByte(1), DfdlValue::String("1".into())], &ctx).is_err());

        // div 0 / mod 0 raise DFDLErrorKind::Parse.
        assert_eq!(
            crate::expr::eval::operators::eval_div(DfdlValue::Int(1), DfdlValue::Int(0))
                .unwrap_err()
                .kind,
            DFDLErrorKind::Parse
        );
        assert_eq!(
            crate::expr::eval::operators::eval_mod(DfdlValue::Int(1), DfdlValue::Int(0))
                .unwrap_err()
                .kind,
            DFDLErrorKind::Parse
        );
    }

    #[test]
    fn test_wave_pu29_functions_entities_and_arity() {
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);
        let dfdl_q = |local: &str| QName::new(local, Some(String::from("dfdl")), None);
        let fn_q = |local: &str| QName::new(local, Some(String::from("fn")), None);
        let xs_q = |local: &str| QName::new(local, Some(String::from("xs")), None);

        // P1-36: dfdl:containsDFDLEntities recognizes %WSP;, %WSP*;, and %WSP+;.
        for ent in ["%WSP;", "%WSP*;", "%WSP+;"] {
            assert_eq!(
                eval_fn_call(
                    &dfdl_q("containsDFDLEntities"),
                    &[DfdlValue::String(String::from(ent))],
                    &ctx,
                )
                .unwrap(),
                DfdlValue::Boolean(true),
                "expected true for {}",
                ent
            );
        }
        assert_eq!(
            eval_fn_call(
                &dfdl_q("containsDFDLEntities"),
                &[DfdlValue::String(String::from("%%WSP;"))],
                &ctx,
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );

        // P2-17: Exact/upper-bound arity validation raises SchemaDefinition.
        assert_eq!(
            eval_fn_call(&fn_q("true"), &[DfdlValue::Int(1)], &ctx)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
        assert_eq!(
            eval_fn_call(&fn_q("false"), &[DfdlValue::Int(1)], &ctx)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
        assert_eq!(
            eval_fn_call(
                &fn_q("abs"),
                &[DfdlValue::Int(-5), DfdlValue::String(String::from("extra"))],
                &ctx,
            )
            .unwrap_err()
            .kind,
            DFDLErrorKind::SchemaDefinition
        );
        assert_eq!(
            eval_fn_call(
                &fn_q("substring"),
                &[
                    DfdlValue::String(String::from("abc")),
                    DfdlValue::Int(1),
                    DfdlValue::Int(2),
                    DfdlValue::Int(9),
                ],
                &ctx,
            )
            .unwrap_err()
            .kind,
            DFDLErrorKind::SchemaDefinition
        );
        assert_eq!(
            eval_fn_call(
                &xs_q("dateTime"),
                &[
                    DfdlValue::Date(String::from("2024-01-01")),
                    DfdlValue::Time(String::from("00:00:00")),
                ],
                &ctx,
            )
            .unwrap_err()
            .kind,
            DFDLErrorKind::SchemaDefinition
        );
        assert_eq!(
            eval_fn_call(
                &fn_q("dateTime"),
                &[DfdlValue::String(String::from("2024-01-01T00:00:00"))],
                &ctx,
            )
            .unwrap_err()
            .kind,
            DFDLErrorKind::SchemaDefinition
        );
    }

    #[test]
    fn test_wave1_p0_escaped_brace_property_not_double_parsed() {
        use crate::schema::ir::{DfdlProp, ResolvedProperties};

        let path = InfosetPath::root();
        let dfdl_q = |local: &str| QName::new(local, Some(String::from("dfdl")), None);

        // 1. dfdl:initiator="{{TAG}" -> DfdlProp::Constant("{TAG}") must not re-parse as XPath `{TAG}`.
        let props_tag = ResolvedProperties {
            initiator_prop: Some(DfdlProp::parse_str("{{TAG}").unwrap()),
            ..Default::default()
        };
        let mut ctx_tag = ExprContext::new(None, &path, &[]);
        ctx_tag.current_props = Some(&props_tag);
        assert_eq!(
            eval_fn_call(
                &dfdl_q("property"),
                &[DfdlValue::String(String::from("initiator"))],
                &ctx_tag,
            )
            .unwrap(),
            DfdlValue::String(String::from("{TAG}"))
        );

        // 2. dfdl:initiator="{{[" -> DfdlProp::Constant("{[") must not raise UnterminatedExpression SDE.
        let props_open = ResolvedProperties {
            initiator_prop: Some(DfdlProp::parse_str("{{[").unwrap()),
            ..Default::default()
        };
        let mut ctx_open = ExprContext::new(None, &path, &[]);
        ctx_open.current_props = Some(&props_open);
        assert_eq!(
            eval_fn_call(
                &dfdl_q("property"),
                &[DfdlValue::String(String::from("initiator"))],
                &ctx_open,
            )
            .unwrap(),
            DfdlValue::String(String::from("{["))
        );

        // 3. Dynamic dfdl:initiator="{ 'dyn' }" still evaluates dynamically.
        let props_dyn = ResolvedProperties {
            initiator_prop: Some(DfdlProp::parse_str("{ 'dyn' }").unwrap()),
            ..Default::default()
        };
        let mut ctx_dyn = ExprContext::new(None, &path, &[]);
        ctx_dyn.current_props = Some(&props_dyn);
        assert_eq!(
            eval_fn_call(
                &dfdl_q("property"),
                &[DfdlValue::String(String::from("initiator"))],
                &ctx_dyn,
            )
            .unwrap(),
            DfdlValue::String(String::from("dyn"))
        );
    }

    #[test]
    fn test_wave4b_expr_casts_escape_validation_and_ebv() {
        use crate::expr::parser::parse_expr;
        use crate::expr::properties::PropertyStore;
        use crate::infoset::{ElementState, InfosetDocument, InfosetElement, InfosetNode};

        let path = InfosetPath::parse("/root");
        let empty_ctx = ExprContext::new(None, &path, &[]);
        let xs_q = |local: &str| QName::new(local, Some(String::from("xs")), None);
        let dfdl_q = |local: &str| QName::new(local, Some(String::from("dfdl")), None);

        // P1-33 / TDML parity: xs:nonNegativeInteger('12.99') fails while xs:integer('12.99') truncates (integer_constructor_05).
        assert!(eval_fn_call(
            &xs_q("nonNegativeInteger"),
            &[DfdlValue::String(String::from("12.99"))],
            &empty_ctx,
        )
        .is_err());
        assert_eq!(
            eval_fn_call(
                &xs_q("integer"),
                &[DfdlValue::String(String::from("12.99"))],
                &empty_ctx,
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("12"))
        );
        assert_eq!(
            eval_fn_call(&xs_q("integer"), &[DfdlValue::Double(12.99)], &empty_ctx).unwrap(),
            DfdlValue::Decimal(String::from("12"))
        );
        assert_eq!(
            eval_fn_call(
                &xs_q("integer"),
                &[DfdlValue::String(String::from("42"))],
                &empty_ctx,
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("42"))
        );

        // P1-35 / TDML parity: dfdl:hexBinary uses fixed width for xs:short and minimal signed buckets for Int/Long.
        assert_eq!(
            eval_fn_call(&dfdl_q("hexBinary"), &[DfdlValue::Short(20)], &empty_ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x00, 0x14])
        );
        assert_eq!(
            eval_fn_call(&dfdl_q("hexBinary"), &[DfdlValue::Long(-2084)], &empty_ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0xF7, 0xDC])
        );

        // P1-37: Compile-time escapeCharacter expression parse & binaryFloatRep namespace check.
        let mut bad_esc = PropertyStore::new();
        bad_esc.set_property("escapeKind", "escapeCharacter").unwrap();
        bad_esc.set_property("escapeCharacter", "{ 1 + }").unwrap();
        assert_eq!(
            bad_esc.to_resolved_properties(None).unwrap_err().kind,
            DFDLErrorKind::ExpressionError
        );

        let mut bad_bfr = PropertyStore::new();
        bad_bfr.set_in_scope_namespaces(alloc::vec![(
            String::from("ex"),
            String::from("http://example.com"),
        )]);
        bad_bfr.set_property("representation", "binary").unwrap();
        bad_bfr.set_property("binaryFloatRep", "{ bad:x }").unwrap();
        assert_eq!(
            bad_bfr.to_resolved_properties(None).unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );

        // P1-38: Node-sequence EBV across fn:boolean, fn:not, if/then/else, and, or on absent optional element.
        let mut root = InfosetElement::complex(QName::local("root"));
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("flag"),
            ElementState::Value(DfdlValue::Boolean(true)),
        )))
        .unwrap();
        let doc = InfosetDocument::with_root(root);
        let mut ctx = ExprContext::new(Some(&doc), &path, &[]);
        assert_eq!(
            eval_expr(&parse_expr("fn:boolean(opt)").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        assert_eq!(
            eval_expr(&parse_expr("fn:not(opt)").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_expr(&parse_expr("if (opt) then 1 else 2").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(2)
        );
        assert_eq!(
            eval_expr(&parse_expr("opt and flag").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        assert_eq!(
            eval_expr(&parse_expr("opt or flag").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
    }

    #[test]
    fn test_namespace_classification_and_aliased_prefixes() {
        use crate::expr::eval::functions::{
            FnNamespace, DAFFODIL_EXT_NS, DFDLX_NS, DFDL_NS, FN_NS, MATH_NS, XSD_NS,
        };
        use crate::expr::parse_expr;

        assert_eq!(FnNamespace::from_uri(FN_NS), FnNamespace::Fn);
        assert_eq!(FnNamespace::from_uri(XSD_NS), FnNamespace::Xsd);
        assert_eq!(FnNamespace::from_uri(DFDL_NS), FnNamespace::Dfdl);
        assert_eq!(FnNamespace::from_uri(DFDLX_NS), FnNamespace::Dfdlx);
        assert_eq!(FnNamespace::from_uri(DAFFODIL_EXT_NS), FnNamespace::Dfdlx);
        assert_eq!(FnNamespace::from_uri(MATH_NS), FnNamespace::Math);
        assert_eq!(
            FnNamespace::from_uri("urn:example:custom"),
            FnNamespace::Custom("urn:example:custom")
        );

        let aliased_ns = alloc::vec![
            (String::from("f"), String::from(FN_NS)),
            (String::from("x"), String::from(XSD_NS)),
            (String::from("d"), String::from(DFDL_NS)),
            (String::from("ext"), String::from(DAFFODIL_EXT_NS)),
            (String::from("m"), String::from(MATH_NS)),
        ];
        let path = InfosetPath::root();
        let mut ctx = ExprContext::new(None, &path, &[]).with_namespaces(&aliased_ns);

        assert_eq!(
            eval_expr(&parse_expr("f:string-length('hello')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(5)
        );
        assert_eq!(
            eval_expr(&parse_expr("x:int('42')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Int(42)
        );
        assert_eq!(
            eval_expr(&parse_expr("d:decodeDFDLEntities('a%SP;b')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::String(String::from("a b"))
        );
        assert_eq!(
            eval_expr(&parse_expr("ext:bitAnd(12, 10)").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(8)
        );
        assert_eq!(
            eval_expr(&parse_expr("m:pow(2, 5)").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Double(32.0)
        );

        let err_unres = eval_expr(&parse_expr("unknown:foo(1)").unwrap(), &mut ctx).unwrap_err();
        assert_eq!(err_unres.kind, DFDLErrorKind::SchemaDefinition);
    }

    #[test]
    fn test_strict_cross_namespace_rejection_and_compare_regression() {
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);

        // fn:roundHalfToEven and dfdlx:round-half-to-even must not leak across namespaces.
        assert_eq!(
            eval_fn_call(
                &QName::new("roundHalfToEven", Some(String::from("fn")), None),
                &[DfdlValue::Double(2.5)],
                &ctx,
            )
            .unwrap_err()
            .kind,
            DFDLErrorKind::SchemaDefinition
        );
        assert_eq!(
            eval_fn_call(
                &QName::new("round-half-to-even", Some(String::from("dfdlx")), None),
                &[DfdlValue::Double(2.5)],
                &ctx,
            )
            .unwrap_err()
            .kind,
            DFDLErrorKind::SchemaDefinition
        );

        // sayHello belongs to scala/sudfs, not scala/iudfs.
        assert_eq!(
            eval_fn_call(
                &QName::with_namespace("http://example.com/scala/iudfs", "sayHello", Some("i")),
                &[],
                &ctx,
            )
            .unwrap_err()
            .kind,
            DFDLErrorKind::SchemaDefinition
        );

        // Pre-resolved javaudfs compare() must dispatch to the UDF even with empty in_scope_namespaces.
        assert_eq!(
            eval_fn_call(
                &QName::with_namespace(
                    "urn:example:com:javaudfs:stringfunctions",
                    "compare",
                    Some("str"),
                ),
                &[DfdlValue::String(String::from("abc")), DfdlValue::String(String::from("abc"))],
                &ctx,
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
    }

    #[test]
    fn test_function_registry_traits_precedence_and_isolation() {
        use alloc::sync::Arc;
        use crate::expr::{parse_expr, FunctionNamespaceProvider, FunctionRegistry, UserDefinedFunction};

        struct UpperEchoFn(&'static str);
        impl UserDefinedFunction for UpperEchoFn {
            fn namespace(&self) -> &str {
                "urn:test:custom-ext"
            }
            fn name(&self) -> &str {
                "echo"
            }
            fn arity(&self) -> Option<(usize, usize)> {
                Some((1, 1))
            }
            fn call(&self, args: &[DfdlValue], _ctx: &ExprContext<'_>) -> DFDLResult<DfdlValue> {
                let s = alloc::format!("{}:{}", self.0, crate::util::get_checked(args, 0)?);
                Ok(DfdlValue::String(s))
            }
        }

        struct ProviderNs(&'static str);
        impl FunctionNamespaceProvider for ProviderNs {
            fn namespace(&self) -> &str {
                "urn:test:custom-ext"
            }
            fn contains(&self, local_name: &str) -> bool {
                matches!(local_name, "echo" | "tag")
            }
            fn arity(&self, local_name: &str) -> Option<(usize, usize)> {
                (local_name == "tag").then_some((1, 2))
            }
            fn call(
                &self,
                local_name: &str,
                args: &[DfdlValue],
                _ctx: &ExprContext<'_>,
            ) -> Option<DFDLResult<DfdlValue>> {
                match local_name {
                    "echo" => Some(Ok(DfdlValue::String(alloc::format!(
                        "provider-{}:{}",
                        self.0,
                        args.first().map(|v| alloc::format!("{}", v)).unwrap_or_default()
                    )))),
                    "tag" => Some(Ok(DfdlValue::String(alloc::format!(
                        "{}:{}",
                        self.0,
                        args.len()
                    )))),
                    _ => None,
                }
            }
        }

        let mut reg = FunctionRegistry::new();
        reg.register_namespace(Arc::new(ProviderNs("first")));
        reg.register_namespace(Arc::new(ProviderNs("second")));
        reg.register_function(Arc::new(UpperEchoFn("fn-override")));

        let path = InfosetPath::root();
        let ns_bindings = alloc::vec![
            (String::new(), String::from("urn:test:custom-ext")),
            (String::from("ce"), String::from("urn:test:custom-ext")),
        ];
        let mut ctx = ExprContext::new(None, &path, &[])
            .with_namespaces(&ns_bindings)
            .with_function_registry(&reg);

        // Per-function registration takes precedence over per-namespace provider.
        assert_eq!(
            eval_expr(&parse_expr("ce:echo('world')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::String(String::from("fn-override:world"))
        );
        // Later FunctionNamespaceProvider takes precedence over earlier one.
        assert_eq!(
            eval_expr(&parse_expr("ce:tag('x', 'y')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::String(String::from("second:2"))
        );
        // Default namespace unprefixed UDF works without breaking unprefixed XPath builtins.
        assert_eq!(
            eval_expr(&parse_expr("tag('only-one')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::String(String::from("second:1"))
        );
        assert_eq!(
            eval_expr(&parse_expr("concat('a', 'b')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::String(String::from("ab"))
        );

        // Arity error on custom UDF.
        let bad_arity = eval_expr(&parse_expr("ce:echo('a', 'b')").unwrap(), &mut ctx).unwrap_err();
        assert_eq!(bad_arity.kind, DFDLErrorKind::SchemaDefinition);

        // Context-scoped isolation: an empty FunctionRegistry hides global/test UDFs.
        let empty_reg = FunctionRegistry::new();
        let iso_ctx = ExprContext::new(None, &path, &[]).with_function_registry(&empty_reg);
        assert_eq!(
            eval_fn_call(
                &QName::with_namespace("http://example.com/scala/sudfs", "sayHello", Some("s")),
                &[],
                &iso_ctx,
            )
            .unwrap_err()
            .kind,
            DFDLErrorKind::SchemaDefinition
        );
    }

    #[test]
    fn test_engines_with_function_registry_and_static_aliased_validation() {
        use alloc::sync::Arc;
        use crate::expr::{parse_expr, FunctionRegistry, UserDefinedFunction};
        use crate::infoset::{InfosetDocument, InfosetElement, ElementState};
        use crate::io::{BitOrder, BitReader, BitWriter, ByteOrder, SliceByteSource, VecByteSink};
        use crate::kernel::{ParserEngine, UnparserEngine};
        use crate::schema::builder::SchemaBuilder;
        use crate::schema::ir::{
            CompiledElement, CompiledSequence, CompiledType, DfdlProp, LengthKind, Representation,
            ResolvedProperties, TermKind,
        };

        struct ShoutFn;
        impl UserDefinedFunction for ShoutFn {
            fn namespace(&self) -> &str {
                "urn:test:engine-udfs"
            }
            fn name(&self) -> &str {
                "shout"
            }
            fn arity(&self) -> Option<(usize, usize)> {
                Some((1, 1))
            }
            fn call(&self, args: &[DfdlValue], _ctx: &ExprContext<'_>) -> DFDLResult<DfdlValue> {
                let s = alloc::format!("{}", crate::util::get_checked(args, 0)?);
                Ok(DfdlValue::String(s.to_uppercase()))
            }
        }

        let mut reg = FunctionRegistry::new();
        reg.register_function(Arc::new(ShoutFn));

        let ns_list = alloc::vec![
            (String::from("custom"), String::from("urn:test:engine-udfs")),
            (String::from("xs"), String::from(crate::expr::eval::functions::XSD_NS)),
        ];

        // 1. ParserEngine::with_function_registry evaluating inputValueCalc
        let mut pb = SchemaBuilder::new();
        let mut ivc_props = ResolvedProperties {
            in_scope_namespaces: ns_list.clone(),
            representation: Representation::Text,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        let ivc_raw = "{ custom:shout('hello') }";
        ivc_props.input_value_calc_prop = Some(DfdlProp::expression(
            ivc_raw,
            parse_expr(ivc_raw).unwrap(),
        ));
        let ivc_leaf = pb
            .add_term_with_props(
                QName::local("msg"),
                TermKind::Element(CompiledElement {
                    name: QName::local("msg"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ivc_props,
            )
            .unwrap();
        let pseq = pb
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![ivc_leaf],
                }),
            )
            .unwrap();
        let proot = pb
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(pseq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        pb.set_root(proot);
        let pschema = pb.build_semantic().unwrap();

        let mut reader = BitReader::new(
            SliceByteSource::new(&[]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut parser = ParserEngine::new(&pschema, &mut reader).with_function_registry(&reg);
        let doc = parser.parse_document().unwrap();
        let root_el = doc.root.as_ref().unwrap();
        let crate::infoset::InfosetNode::Element(msg_el) = &root_el.children[0];
        assert_eq!(msg_el.state, ElementState::Value(DfdlValue::String(String::from("HELLO"))));

        // 2. UnparserEngine::with_function_registry evaluating outputValueCalc
        let mut ub = SchemaBuilder::new();
        let mut ovc_props = ResolvedProperties {
            in_scope_namespaces: ns_list,
            representation: Representation::Text,
            length_kind: LengthKind::Explicit,
            length: Some(2),
            length_prop: Some(DfdlProp::constant(2)),
            ..Default::default()
        };
        let ovc_raw = "{ custom:shout('ok') }";
        ovc_props.output_value_calc_prop = Some(DfdlProp::expression(
            ovc_raw,
            parse_expr(ovc_raw).unwrap(),
        ));
        let ovc_leaf = ub
            .add_term_with_props(
                QName::local("msg"),
                TermKind::Element(CompiledElement {
                    name: QName::local("msg"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ovc_props,
            )
            .unwrap();
        let useq = ub
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![ovc_leaf],
                }),
            )
            .unwrap();
        let uroot = ub
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(useq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        ub.set_root(uroot);
        let uschema = ub.build_semantic().unwrap();

        let mut u_root_el = InfosetElement::complex(QName::local("root"));
        u_root_el
            .try_add_child(crate::infoset::InfosetNode::Element(InfosetElement::simple(
                QName::local("msg"),
                ElementState::Value(DfdlValue::String(String::from("xx"))),
            )))
            .unwrap();
        let udoc = InfosetDocument::with_root(u_root_el);
        let mut writer = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut unparser = UnparserEngine::new(&uschema, &mut writer).with_function_registry(&reg);
        unparser.unparse_document(&udoc).unwrap();
        let bytes = writer.into_sink().into_vec();
        assert_eq!(bytes, b"OK");

        // 3. Static validation catches arity mismatches on aliased XPath prefixes.
        let mut sb = SchemaBuilder::new();
        let mut bad_props = ResolvedProperties {
            in_scope_namespaces: alloc::vec![(
                String::from("myfn"),
                String::from(crate::expr::eval::functions::FN_NS),
            )],
            representation: Representation::Text,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        let bad_raw = "{ myfn:abs(1, 2) }";
        bad_props.input_value_calc_prop = Some(DfdlProp::expression(
            bad_raw,
            parse_expr(bad_raw).unwrap(),
        ));
        let bad_root = sb
            .add_term_with_props(
                QName::local("bad"),
                TermKind::Element(CompiledElement {
                    name: QName::local("bad"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bad_props,
            )
            .unwrap();
        sb.set_root(bad_root);
        let bad_hir = sb.build().unwrap();
        let mut bad_semantic =
            crate::schema::semantic::SemanticLowerer::lower_ref(&bad_hir).unwrap();
        let val_err = bad_hir
            .validate_query_style_paths(&mut bad_semantic)
            .unwrap_err();
        assert_eq!(val_err.kind, DFDLErrorKind::SchemaDefinition);
        assert!(val_err.message.as_str().contains("myfn:abs"));
    }

