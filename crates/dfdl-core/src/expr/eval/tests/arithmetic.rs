use super::*;

    #[test]
    fn test_eval_new_functions() {
        let path = crate::types::InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);
        let dfdl = |l: &str| QName::new(l, Some(alloc::string::String::from("dfdl")), None);
        let dfdlx = |l: &str| QName::new(l, Some(alloc::string::String::from("dfdlx")), None);

        let res_inc = eval_fn_call(
            &dfdl("checkRangeInclusive"),
            &[DfdlValue::Int(5), DfdlValue::Int(1), DfdlValue::Int(10)],
            &ctx,
        )
        .expect("checkRangeInclusive evaluation failed");
        assert_eq!(res_inc, DfdlValue::Boolean(true));

        let res_exc = eval_fn_call(
            &dfdl("checkRangeExclusive"),
            &[DfdlValue::Int(10), DfdlValue::Int(1), DfdlValue::Int(10)],
            &ctx,
        )
        .expect("checkRangeExclusive evaluation failed");
        assert_eq!(res_exc, DfdlValue::Boolean(false));

        let res_hex = eval_fn_call(
            &dfdl("hexBinary"),
            &[DfdlValue::String(alloc::string::String::from("A1B2"))],
            &ctx,
        )
        .expect("hexBinary evaluation failed");
        assert_eq!(res_hex, DfdlValue::HexBinary(alloc::vec![0xA1, 0xB2]));

        let res_round = eval_fn_call(
            &QName::local("round-half-to-even"),
            &[DfdlValue::Double(2.5)],
            &ctx,
        )
        .expect("round-half-to-even evaluation failed");
        assert_eq!(res_round, DfdlValue::Double(2.0));

        let res_trace = eval_fn_call(
            &dfdlx("trace"),
            &[
                DfdlValue::Int(42),
                DfdlValue::String(alloc::string::String::from("label")),
            ],
            &ctx,
        )
        .expect("trace evaluation failed");
        assert_eq!(res_trace, DfdlValue::Int(42));
    }

    #[test]
    fn test_eval_division_by_zero_error() {
        let err_div = eval_div(DfdlValue::Int(10), DfdlValue::Int(0)).unwrap_err();
        assert!(err_div.message.to_string().contains("integer division"));
        assert!(err_div.message.to_string().contains("NaN"));

        let dbl_inf = eval_div(DfdlValue::Double(10.0), DfdlValue::Double(0.0)).unwrap();
        assert_eq!(dbl_inf, DfdlValue::Double(f64::INFINITY));
    }

    #[test]
    fn test_constructor_function_range_and_errors() {
        let path = crate::types::InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);
        let xs = |l: &str| QName::new(l, Some(alloc::string::String::from("xs")), None);

        // Valid conversions
        assert_eq!(
            eval_fn_call(
                &xs("short"),
                &[DfdlValue::String(alloc::string::String::from("32767"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Short(32767)
        );

        // Out of range errors
        assert!(eval_fn_call(
            &xs("short"),
            &[DfdlValue::String(alloc::string::String::from("-32769"))],
            &ctx
        )
        .is_err());

        assert!(eval_fn_call(
            &xs("byte"),
            &[DfdlValue::String(alloc::string::String::from("128"))],
            &ctx
        )
        .is_err());

        assert!(eval_fn_call(
            &xs("unsignedByte"),
            &[DfdlValue::String(alloc::string::String::from("-1"))],
            &ctx
        )
        .is_err());

        assert!(eval_fn_call(&xs("unsignedInt"), &[DfdlValue::Long(-5)], &ctx).is_err());

        assert!(eval_fn_call(
            &xs("int"),
            &[DfdlValue::Long(5_000_000_000)],
            &ctx
        )
        .is_err());

        // Invalid string formats
        assert!(eval_fn_call(
            &xs("int"),
            &[DfdlValue::String(alloc::string::String::from("abc"))],
            &ctx
        )
        .is_err());

        assert!(eval_fn_call(
            &xs("double"),
            &[DfdlValue::String(alloc::string::String::from(
                "not_a_number"
            ))],
            &ctx
        )
        .is_err());
    }

    #[test]
    fn test_bitwise_functions_validation() {
        let path = crate::types::InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);
        let dfdlx = |l: &str| QName::new(l, Some(alloc::string::String::from("dfdlx")), None);

        // Matching signed integers
        let or_res = eval_fn_call(
            &dfdlx("bitOr"),
            &[DfdlValue::Byte(1), DfdlValue::Short(256)],
            &ctx,
        )
        .unwrap();
        assert_eq!(or_res, DfdlValue::Long(257));

        // Matching unsigned integers
        let and_res = eval_fn_call(
            &dfdlx("bitAnd"),
            &[DfdlValue::UnsignedInt(0xF0), DfdlValue::UnsignedByte(0x33)],
            &ctx,
        )
        .unwrap();
        assert_eq!(and_res, DfdlValue::UnsignedLong(0x30));

        // Signedness mismatch error
        let err = eval_fn_call(
            &dfdlx("bitOr"),
            &[DfdlValue::Long(1), DfdlValue::UnsignedLong(1)],
            &ctx,
        )
        .unwrap_err();
        assert!(err.to_string().contains("must match in signedness"));

        // Unbounded integer rejection
        let err2 = eval_fn_call(
            &dfdlx("bitOr"),
            &[
                DfdlValue::Decimal(alloc::string::String::from("1")),
                DfdlValue::Long(1),
            ],
            &ctx,
        )
        .unwrap_err();
        assert!(err2.to_string().contains("xs:unsignedLong or xs:long"));
    }

    /// bitNot keeps the operand type, so unsigned/signed subtypes stay within their width.
    #[test]
    fn test_bit_not_preserves_operand_width() {
        let path = crate::types::InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);
        let dfdlx = |l: &str| QName::new(l, Some(alloc::string::String::from("dfdlx")), None);
        let not = |v: DfdlValue| eval_fn_call(&dfdlx("bitNot"), &[v], &ctx).unwrap();
        assert_eq!(
            not(DfdlValue::UnsignedByte(1)),
            DfdlValue::UnsignedByte(254)
        );
        assert_eq!(
            not(DfdlValue::UnsignedShort(2)),
            DfdlValue::UnsignedShort(65533)
        );
        assert_eq!(
            not(DfdlValue::UnsignedInt(2)),
            DfdlValue::UnsignedInt(u32::MAX - 2)
        );
        assert_eq!(
            not(DfdlValue::UnsignedLong(0)),
            DfdlValue::UnsignedLong(u64::MAX)
        );
        assert_eq!(not(DfdlValue::Byte(1)), DfdlValue::Byte(-2));
        assert_eq!(not(DfdlValue::Int(3)), DfdlValue::Int(-4));
        assert_eq!(not(DfdlValue::Long(0)), DfdlValue::Long(-1));
    }

    #[test]
    fn test_path_past_root_error() {
        let path = crate::types::InfosetPath::root();
        let doc = crate::infoset::InfosetDocument::new();
        let ctx = ExprContext::new(Some(&doc), &path, &[]);

        // Attempting to evaluate path with '..' past root
        let ipath = crate::types::InfosetPath::parse("../foo");
        let res = resolve_path(&ipath, &ctx);
        assert!(res.is_err());
        let err = res.unwrap_err();
        assert!(err.to_string().contains("past root element"));
    }

    #[test]
    fn test_lookahead_negative_arguments_rejection() {
        let path = crate::types::InfosetPath::root();
        let doc = crate::infoset::InfosetDocument::new();
        let ctx = ExprContext::new(Some(&doc), &path, &[]);
        let dfdlx_la = QName::new("lookAhead", Some(alloc::string::String::from("dfdlx")), None);

        // 1. Negative offset
        let err1 = eval_fn_call(
            &dfdlx_la,
            &[DfdlValue::Int(-1), DfdlValue::Int(8)],
            &ctx,
        )
        .unwrap_err();
        assert!(err1.to_string().contains("out of range"));
        assert!(err1.to_string().contains("xs:unsignedInt"));

        // 2. Negative bitLength
        let err2 = eval_fn_call(
            &dfdlx_la,
            &[DfdlValue::Int(0), DfdlValue::Int(-1)],
            &ctx,
        )
        .unwrap_err();
        assert!(err2.to_string().contains("out of range"));
        assert!(err2.to_string().contains("xs:unsignedInt"));
    }

    #[test]
    fn test_nan_and_infinity_arithmetic() {
        let path = crate::types::InfosetPath::root();
        let doc = crate::infoset::InfosetDocument::new();
        let ctx = ExprContext::new(Some(&doc), &path, &[]);

        // fn:round(NaN), fn:floor(NaN), fn:ceiling(NaN) raise Parse Error on NaN in Daffodil
        let err_round =
            eval_fn_call(&QName::local("round"), &[DfdlValue::Double(f64::NAN)], &ctx).unwrap_err();
        assert!(err_round.to_string().contains("NaN"));

        let err_floor =
            eval_fn_call(&QName::local("floor"), &[DfdlValue::Float(f32::NAN)], &ctx).unwrap_err();
        assert!(err_floor.to_string().contains("NaN"));

        let err_ceil = eval_fn_call(
            &QName::local("ceiling"),
            &[DfdlValue::Double(f64::NAN)],
            &ctx,
        )
        .unwrap_err();
        assert!(err_ceil.to_string().contains("NaN"));

        // idiv with NaN
        let err_idiv_nan =
            eval_idiv(DfdlValue::Double(f64::NAN), DfdlValue::Double(2.0)).unwrap_err();
        assert!(err_idiv_nan.to_string().contains("integer division"));
        assert!(err_idiv_nan.to_string().contains("NaN"));

        // idiv with Infinity
        let err_idiv_inf =
            eval_idiv(DfdlValue::Double(f64::INFINITY), DfdlValue::Double(2.0)).unwrap_err();
        assert!(err_idiv_inf.to_string().contains("integer division"));
        assert!(err_idiv_inf.to_string().contains("Infinity"));

        // idiv division by Infinity -> 0
        let res_idiv_zero =
            eval_idiv(DfdlValue::Double(5.0), DfdlValue::Double(f64::INFINITY)).unwrap();
        assert_eq!(res_idiv_zero, DfdlValue::Long(0));
    }

    #[test]
    fn test_substring_before_after_and_constructors() {
        let path = crate::types::InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);

        // substring-before
        let res_sb = eval_fn_call(
            &QName::local("substring-before"),
            &[
                DfdlValue::String(String::from("192.168.1.1")),
                DfdlValue::String(String::from(".")),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_sb, DfdlValue::String(String::from("192")));

        // substring-before not found
        let res_sb_none = eval_fn_call(
            &QName::local("substring-before"),
            &[
                DfdlValue::String(String::from("hello")),
                DfdlValue::String(String::from("xyz")),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_sb_none, DfdlValue::String(String::new()));

        // substring-after
        let res_sa = eval_fn_call(
            &QName::local("substring-after"),
            &[
                DfdlValue::String(String::from("192.168.1.1")),
                DfdlValue::String(String::from(".")),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_sa, DfdlValue::String(String::from("168.1.1")));

        let xs = |l: &str| QName::new(l, Some(String::from("xs")), None);
        // date constructor
        let res_date = eval_fn_call(
            &xs("date"),
            &[DfdlValue::String(String::from("2026-10-03"))],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_date, DfdlValue::Date(String::from("2026-10-03")));

        // boolean EBV function
        let res_b1 = eval_fn_call(&QName::local("boolean"), &[DfdlValue::Int(1)], &ctx).unwrap();
        assert_eq!(res_b1, DfdlValue::Boolean(true));
        let res_b0 = eval_fn_call(&QName::local("boolean"), &[DfdlValue::Int(0)], &ctx).unwrap();
        assert_eq!(res_b0, DfdlValue::Boolean(false));
    }

    #[test]
    fn test_calc_elem_value_length_text_numeric_coercion() {
        let elem = InfosetElement::simple(
            QName::local("z"),
            ElementState::Value(DfdlValue::String(String::from("5.0"))),
        );

        let mut props = crate::schema::ir::ResolvedProperties {
            representation: crate::schema::ir::Representation::Text,
            text_number_rep: crate::schema::ir::TextNumberRep::Standard,
            ..Default::default()
        };
        props.text_number_extras_mut().text_number_pattern = Some(String::from("'$'#0.0"));
        props.text_number_extras_mut().text_standard_decimal_separator_prop = "Z".into();

        let term = crate::schema::ir::CompiledTerm {
            id: crate::schema::NodeId(0),
            name: QName::local("z"),
            kind: crate::schema::ir::TermKind::Element(crate::schema::ir::CompiledElement {
                name: QName::local("z"),
                type_ir: crate::schema::ir::CompiledType::Simple(
                    crate::infoset::DfdlSimpleType::Float,
                ),
                min_occurs: 1,
                max_occurs: Some(1),
                default_value: None,
                is_nillable: false,
            }),
            properties: alloc::sync::Arc::new(props),
        };

        let schema = crate::schema::ir::CompiledSchema {
            root_element_id: crate::schema::NodeId(0),
            terms: alloc::vec![term],
            variable_map: Default::default(),
            disallow_signed_integer_length_1bit: false,
            max_occurs_bounds: None,
            unqualified_path_step_policy: Default::default(),
            max_hex_binary_length_in_bytes: None,
            max_skip_length_in_bytes: crate::limits::DEFAULT_MAX_SKIP_LENGTH_IN_BYTES,
            disallow_expression_result_coercion: false,
            term_representation: Vec::new(),
            term_can_suspend: Vec::new(),
            needs_unparsed_start_bits: false,
            warnings: Vec::new(),
            source_name: None,
        };

        let path = InfosetPath::parse("/z");
        let len = calc_elem_value_length(&elem, Some(&schema), &path, None);
        // "$5Z0" has 4 bytes
        assert_eq!(len, 4);
    }

    #[test]
    fn test_decode_and_encode_dfdl_entities_eval() {
        let path = crate::types::InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);
        let dfdl = |l: &str| QName::new(l, Some(String::from("dfdl")), None);

        // decodeDFDLEntities allows single-char entities (%SP;, %LF;, %NEL;) and %%
        let decoded = eval_fn_call(
            &dfdl("decodeDFDLEntities"),
            &[DfdlValue::String("%NEL;%LF;".to_string())],
            &ctx,
        )
        .unwrap();
        assert_eq!(decoded, DfdlValue::String("\u{0085}\n".to_string()));

        // Multi/zero-char entity %NL; or %ES; is rejected in dfdl:decodeDFDLEntities
        assert!(eval_fn_call(
            &dfdl("decodeDFDLEntities"),
            &[DfdlValue::String("%NL;".to_string())],
            &ctx,
        )
        .is_err());

        let encoded = eval_fn_call(
            &dfdl("encodeDFDLEntities"),
            &[DfdlValue::String("\u{0085}\n".to_string())],
            &ctx,
        )
        .unwrap();
        assert_eq!(encoded, DfdlValue::String("%NEL;%LF;".to_string()));
    }

    #[test]
    fn test_left_and_right_shift_operations() {
        let path = crate::types::InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);
        let dfdlx = |l: &str| QName::new(l, Some(String::from("dfdlx")), None);

        // Int shifts
        let res_ls_int = eval_fn_call(
            &dfdlx("leftShift"),
            &[DfdlValue::Int(4), DfdlValue::Int(2)],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_ls_int, DfdlValue::Int(16));

        let res_rs_int = eval_fn_call(
            &dfdlx("rightShift"),
            &[DfdlValue::Int(16), DfdlValue::Int(2)],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_rs_int, DfdlValue::Int(4));

        // UnsignedByte shifts
        let res_ls_ub = eval_fn_call(
            &dfdlx("leftShift"),
            &[DfdlValue::UnsignedByte(4), DfdlValue::Int(2)],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_ls_ub, DfdlValue::UnsignedByte(16));

        // Out of bounds shift amount rejected with bit width in message
        let err_ls_byte = eval_fn_call(
            &dfdlx("leftShift"),
            &[DfdlValue::Byte(2), DfdlValue::Int(8)],
            &ctx,
        )
        .unwrap_err();
        assert!(err_ls_byte.message.to_string().contains("8"));

        let err_rs_int = eval_fn_call(
            &dfdlx("rightShift"),
            &[DfdlValue::Int(2), DfdlValue::Int(32)],
            &ctx,
        )
        .unwrap_err();
        assert!(err_rs_int.message.to_string().contains("32"));

        // Non-integer operand rejected
        let err_float = eval_fn_call(
            &dfdlx("leftShift"),
            &[DfdlValue::Float(1.0), DfdlValue::Int(1)],
            &ctx,
        )
        .unwrap_err();
        assert!(err_float
            .message
            .to_string()
            .contains("xs:unsignedLong or xs:long"));
    }

    #[test]
    fn test_decimal_arithmetic_precision() {
        // Decimal mul
        let mul_res = eval_mul(
            DfdlValue::Decimal("9".to_string()),
            DfdlValue::Decimal("5".to_string()),
        )
        .unwrap();
        assert_eq!(mul_res, DfdlValue::Decimal("45".to_string()));

        // Decimal div
        let div_res =
            eval_div(DfdlValue::Decimal("45".to_string()), DfdlValue::Long(1600)).unwrap();
        assert_eq!(div_res, DfdlValue::Decimal("0.028125".to_string()));

        // Float division by zero produces IEEE 754 values, not errors
        let dbl_div_zero = eval_div(DfdlValue::Double(5.0), DfdlValue::Double(0.0)).unwrap();
        assert_eq!(dbl_div_zero, DfdlValue::Double(f64::INFINITY));

        let flt_div_zero = eval_div(DfdlValue::Float(5.0), DfdlValue::Float(0.0)).unwrap();
        assert_eq!(flt_div_zero, DfdlValue::Float(f32::INFINITY));
    }

    #[test]
    fn test_boolean_comparison_ordering() {
        assert_eq!(
            eval_cmp(
                "lt",
                DfdlValue::Boolean(false),
                DfdlValue::Boolean(true),
                |o| o.is_lt()
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_cmp(
                "lt",
                DfdlValue::Boolean(true),
                DfdlValue::Boolean(false),
                |o| o.is_lt()
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );
        assert_eq!(
            eval_cmp(
                "ge",
                DfdlValue::Boolean(true),
                DfdlValue::Boolean(true),
                |o| o.is_ge()
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_cmp(
                "le",
                DfdlValue::Boolean(false),
                DfdlValue::Boolean(false),
                |o| o.is_le()
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
    }

    #[test]
    fn test_date_time_extraction_functions() {
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);

        let y_date = eval_fn_call(
            &QName::local("year-from-date"),
            &[DfdlValue::Date(String::from("2026-10-05"))],
            &ctx,
        )
        .unwrap();
        assert_eq!(y_date, DfdlValue::Long(2026));

        let m_date = eval_fn_call(
            &QName::local("month-from-date"),
            &[DfdlValue::Date(String::from("2026-10-05"))],
            &ctx,
        )
        .unwrap();
        assert_eq!(m_date, DfdlValue::Long(10));

        let d_date = eval_fn_call(
            &QName::local("day-from-date"),
            &[DfdlValue::Date(String::from("2026-10-05"))],
            &ctx,
        )
        .unwrap();
        assert_eq!(d_date, DfdlValue::Long(5));

        let y_dt = eval_fn_call(
            &QName::local("year-from-dateTime"),
            &[DfdlValue::DateTime(String::from(
                "1999-05-31T13:20:05.18-05:00",
            ))],
            &ctx,
        )
        .unwrap();
        assert_eq!(y_dt, DfdlValue::Long(1999));

        let sec_dt = eval_fn_call(
            &QName::local("seconds-from-dateTime"),
            &[DfdlValue::DateTime(String::from(
                "1999-05-31T13:20:05.18-05:00",
            ))],
            &ctx,
        )
        .unwrap();
        assert_eq!(sec_dt, DfdlValue::Decimal(String::from("5.18")));

        let h_time = eval_fn_call(
            &QName::local("hours-from-time"),
            &[DfdlValue::Time(String::from("13:20:00Z"))],
            &ctx,
        )
        .unwrap();
        assert_eq!(h_time, DfdlValue::Long(13));

        // Type misuse should return SchemaDefinition error
        let err_misuse = eval_fn_call(
            &QName::local("year-from-date"),
            &[DfdlValue::DateTime(String::from("1999-05-31T13:20:00"))],
            &ctx,
        )
        .unwrap_err();
        assert!(err_misuse
            .message
            .as_str()
            .contains("DateTime cannot be converted to Date"));
    }

    /// Verifies unary plus and unary minus operations across all numeric and non-numeric types.
    #[test]
    fn test_eval_unary_all_variants_and_errors() {
        // Unary plus on various types
        assert_eq!(
            eval_unary(UnaryOp::Plus, DfdlValue::Int(10)).unwrap(),
            DfdlValue::Int(10)
        );
        assert_eq!(
            eval_unary(UnaryOp::Plus, DfdlValue::Long(20)).unwrap(),
            DfdlValue::Long(20)
        );
        assert_eq!(
            eval_unary(UnaryOp::Plus, DfdlValue::Short(5)).unwrap(),
            DfdlValue::Short(5)
        );
        assert_eq!(
            eval_unary(UnaryOp::Plus, DfdlValue::Byte(2)).unwrap(),
            DfdlValue::Byte(2)
        );
        assert_eq!(
            eval_unary(UnaryOp::Plus, DfdlValue::UnsignedLong(100)).unwrap(),
            DfdlValue::UnsignedLong(100)
        );
        assert_eq!(
            eval_unary(UnaryOp::Plus, DfdlValue::UnsignedInt(50)).unwrap(),
            DfdlValue::UnsignedInt(50)
        );
        assert_eq!(
            eval_unary(UnaryOp::Plus, DfdlValue::UnsignedShort(25)).unwrap(),
            DfdlValue::UnsignedShort(25)
        );
        assert_eq!(
            eval_unary(UnaryOp::Plus, DfdlValue::UnsignedByte(10)).unwrap(),
            DfdlValue::UnsignedByte(10)
        );
        assert_eq!(
            eval_unary(UnaryOp::Plus, DfdlValue::Float(1.5)).unwrap(),
            DfdlValue::Float(1.5)
        );
        assert_eq!(
            eval_unary(UnaryOp::Plus, DfdlValue::Double(2.5)).unwrap(),
            DfdlValue::Double(2.5)
        );
        assert_eq!(
            eval_unary(UnaryOp::Plus, DfdlValue::Decimal(String::from("42.5"))).unwrap(),
            DfdlValue::Decimal(String::from("42.5"))
        );

        // Invalid type for unary plus
        let err_plus =
            eval_unary(UnaryOp::Plus, DfdlValue::String(String::from("abc"))).unwrap_err();
        assert_eq!(err_plus.kind, DFDLErrorKind::TypeError);

        // Unary negate on scalar types
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Int(10)).unwrap(),
            DfdlValue::Int(-10)
        );
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Long(20)).unwrap(),
            DfdlValue::Long(-20)
        );
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Short(5)).unwrap(),
            DfdlValue::Short(-5)
        );
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Byte(2)).unwrap(),
            DfdlValue::Byte(-2)
        );
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::UnsignedInt(50)).unwrap(),
            DfdlValue::Long(-50)
        );
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::UnsignedShort(25)).unwrap(),
            DfdlValue::Int(-25)
        );
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::UnsignedByte(10)).unwrap(),
            DfdlValue::Int(-10)
        );
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Float(1.5)).unwrap(),
            DfdlValue::Float(-1.5)
        );
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Double(2.5)).unwrap(),
            DfdlValue::Double(-2.5)
        );

        // UnsignedLong negation edge cases: i64::MIN boundary, small u64, and large u64
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::UnsignedLong(100)).unwrap(),
            DfdlValue::Long(-100)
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
            eval_unary(UnaryOp::Negate, DfdlValue::UnsignedLong(u64::MAX)).unwrap(),
            DfdlValue::Decimal(alloc::format!("-{}", u64::MAX))
        );

        // Decimal negation (both positive and negative values)
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Decimal(String::from("10.5"))).unwrap(),
            DfdlValue::Decimal(String::from("-10.5"))
        );
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Decimal(String::from("-10.5"))).unwrap(),
            DfdlValue::Decimal(String::from("10.5"))
        );

        // Negation of signed MIN values widens instead of overflowing (P2-38)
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

        // Invalid type for unary negate
        let err_neg = eval_unary(UnaryOp::Negate, DfdlValue::Boolean(true)).unwrap_err();
        assert_eq!(err_neg.kind, DFDLErrorKind::TypeError);

        // Unary not operator
        assert_eq!(
            eval_unary(UnaryOp::Not, DfdlValue::Boolean(true)).unwrap(),
            DfdlValue::Boolean(false)
        );
        assert_eq!(
            eval_unary(UnaryOp::Not, DfdlValue::Boolean(false)).unwrap(),
            DfdlValue::Boolean(true)
        );
        let err_not = eval_unary(UnaryOp::Not, DfdlValue::Int(1)).unwrap_err();
        assert_eq!(err_not.kind, DFDLErrorKind::TypeError);
    }

    /// Verifies coercion of numeric representations to long or double.
    #[test]
    fn test_coerce_numeric_all_variants() {
        assert_eq!(coerce_numeric(DfdlValue::Int(5)), DfdlValue::Long(5));
        assert_eq!(coerce_numeric(DfdlValue::Short(5)), DfdlValue::Long(5));
        assert_eq!(coerce_numeric(DfdlValue::Byte(5)), DfdlValue::Long(5));
        assert_eq!(
            coerce_numeric(DfdlValue::UnsignedInt(5)),
            DfdlValue::Long(5)
        );
        assert_eq!(
            coerce_numeric(DfdlValue::UnsignedShort(5)),
            DfdlValue::Long(5)
        );
        assert_eq!(
            coerce_numeric(DfdlValue::UnsignedByte(5)),
            DfdlValue::Long(5)
        );
        assert_eq!(
            coerce_numeric(DfdlValue::UnsignedLong(5)),
            DfdlValue::UnsignedLong(5)
        );
        assert_eq!(
            coerce_numeric(DfdlValue::Float(1.5)),
            DfdlValue::Float(1.5)
        );
        assert_eq!(
            coerce_numeric(DfdlValue::String(String::from("100"))),
            DfdlValue::String(String::from("100"))
        );
        assert_eq!(
            coerce_numeric(DfdlValue::String(String::from("2.5"))),
            DfdlValue::String(String::from("2.5"))
        );
        assert_eq!(
            coerce_numeric(DfdlValue::String(String::from("not_num"))),
            DfdlValue::String(String::from("not_num"))
        );
    }

    #[test]
    fn test_exact_decimal_scale_above_38_canonical_formatting() {
        let tiny = DfdlValue::Decimal(String::from("0.00000000000000000001"));
        let res = eval_binary(BinaryOp::Mul, tiny.clone(), tiny).unwrap();
        assert_eq!(
            res,
            DfdlValue::Decimal(String::from("0.0000000000000000000000000000000000000001"))
        );

        // P1-9: IEEE float/double mod 0.0 returns NaN
        match eval_binary(BinaryOp::Mod, DfdlValue::Double(5.0), DfdlValue::Double(0.0)).unwrap() {
            DfdlValue::Double(v) => assert!(v.is_nan()),
            other => panic!("expected NaN Double, got {:?}", other),
        }
        match eval_mod(DfdlValue::Float(5.0), DfdlValue::Float(-0.0)).unwrap() {
            DfdlValue::Float(v) => assert!(v.is_nan()),
            other => panic!("expected NaN Float, got {:?}", other),
        }
    }

    #[test]
    fn test_wave_pu11_eq_hexbinary_and_exact_rounding() {
        // P0-28: hexBinary == string is a TypeError (must NOT cross-coerce).
        let eq_err = eval_binary(
            BinaryOp::Eq,
            DfdlValue::HexBinary(alloc::vec![0xAB, 0xCD]),
            DfdlValue::String(String::from("ABCD")),
        )
        .unwrap_err();
        assert_eq!(eq_err.kind, DFDLErrorKind::SchemaDefinition);

        // P0-30: Exact base-10 rounding for xs:decimal and IEEE floats without f64 drift.
        let doc = InfosetDocument::with_root(InfosetElement::complex(QName::local("root")));
        let path = InfosetPath::parse("/root");
        let mut ctx = ExprContext::new(Some(&doc), &path, &[]);
        assert_eq!(
            eval_expr(
                &crate::expr::parse_expr("fn:round-half-to-even(xs:decimal('1.005'), 2)").unwrap(),
                &mut ctx
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("1"))
        );
        assert_eq!(
            eval_expr(
                &crate::expr::parse_expr("fn:round-half-to-even(xs:decimal('1.015'), 2)").unwrap(),
                &mut ctx
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("1.02"))
        );
        assert_eq!(
            eval_expr(
                &crate::expr::parse_expr("fn:ceiling(xs:decimal('9007199254740993.1'))").unwrap(),
                &mut ctx
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("9007199254740994"))
        );
        assert_eq!(
            eval_expr(
                &crate::expr::parse_expr("fn:floor(xs:decimal('-9007199254740993.1'))").unwrap(),
                &mut ctx
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("-9007199254740994"))
        );
    }

