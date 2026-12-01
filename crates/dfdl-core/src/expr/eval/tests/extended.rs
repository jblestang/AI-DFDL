use super::*;

    /// Verifies mathematical rounding functions, type conversions, and logical error branches.
    #[test]
    fn test_eval_extended_functions_and_branches() {
        let path = crate::types::InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);

        // 1. ceiling function across Float and Double with NaN, INF, and finite values
        assert_eq!(
            eval_fn_call(&QName::local("ceiling"), &[DfdlValue::Float(3.2)], &ctx).unwrap(),
            DfdlValue::Float(4.0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("ceiling"), &[DfdlValue::Double(3.2)], &ctx).unwrap(),
            DfdlValue::Double(4.0)
        );
        assert!(eval_fn_call(
            &QName::local("ceiling"),
            &[DfdlValue::Float(f32::NAN)],
            &ctx
        )
        .is_err());
        assert!(eval_fn_call(
            &QName::local("ceiling"),
            &[DfdlValue::Double(f64::NAN)],
            &ctx
        )
        .is_err());
        assert_eq!(
            eval_fn_call(
                &QName::local("ceiling"),
                &[DfdlValue::Float(f32::INFINITY)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Float(f32::INFINITY)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("ceiling"),
                &[DfdlValue::Double(f64::INFINITY)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Double(f64::INFINITY)
        );

        // 2. floor function across Float and Double with NaN, INF, and finite values
        assert_eq!(
            eval_fn_call(&QName::local("floor"), &[DfdlValue::Float(3.8)], &ctx).unwrap(),
            DfdlValue::Float(3.0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("floor"), &[DfdlValue::Double(3.8)], &ctx).unwrap(),
            DfdlValue::Double(3.0)
        );
        assert!(eval_fn_call(&QName::local("floor"), &[DfdlValue::Float(f32::NAN)], &ctx).is_err());
        assert!(
            eval_fn_call(&QName::local("floor"), &[DfdlValue::Double(f64::NAN)], &ctx).is_err()
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("floor"),
                &[DfdlValue::Float(f32::INFINITY)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Float(f32::INFINITY)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("floor"),
                &[DfdlValue::Double(f64::INFINITY)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Double(f64::INFINITY)
        );

        // 3. round function across Float and Double with NaN, INF, positive, and negative values
        assert_eq!(
            eval_fn_call(&QName::local("round"), &[DfdlValue::Float(3.6)], &ctx).unwrap(),
            DfdlValue::Float(4.0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("round"), &[DfdlValue::Double(3.6)], &ctx).unwrap(),
            DfdlValue::Double(4.0)
        );
        // W3C XPath 2.0 §6.4.4: -3.6 rounds to -4.0 (closest integer, distance 0.4 vs 0.6)
        assert_eq!(
            eval_fn_call(&QName::local("round"), &[DfdlValue::Float(-3.6)], &ctx).unwrap(),
            DfdlValue::Float(-4.0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("round"), &[DfdlValue::Double(-3.6)], &ctx).unwrap(),
            DfdlValue::Double(-4.0)
        );
        // XPath 2.0 tie-breaking: round half towards positive infinity
        assert_eq!(
            eval_fn_call(&QName::local("round"), &[DfdlValue::Double(-1.5)], &ctx).unwrap(),
            DfdlValue::Double(-1.0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("round"), &[DfdlValue::Double(-2.5)], &ctx).unwrap(),
            DfdlValue::Double(-2.0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("round"), &[DfdlValue::Double(1.5)], &ctx).unwrap(),
            DfdlValue::Double(2.0)
        );
        // Preserves -0.0 for -0.5 <= x < 0.0
        assert_eq!(
            eval_fn_call(&QName::local("round"), &[DfdlValue::Double(-0.5)], &ctx).unwrap(),
            DfdlValue::Double(-0.0)
        );
        // Large values >= 2^52 without i64 saturation
        assert_eq!(
            eval_fn_call(&QName::local("round"), &[DfdlValue::Double(1e20)], &ctx).unwrap(),
            DfdlValue::Double(1e20)
        );
        assert_eq!(
            eval_fn_call(&QName::local("floor"), &[DfdlValue::Double(1e20)], &ctx).unwrap(),
            DfdlValue::Double(1e20)
        );
        assert_eq!(
            eval_fn_call(&QName::local("ceiling"), &[DfdlValue::Double(1e20)], &ctx).unwrap(),
            DfdlValue::Double(1e20)
        );
        // xs:decimal rounding
        assert_eq!(
            eval_fn_call(
                &QName::local("round"),
                &[DfdlValue::Decimal("0.125".into())],
                &ctx
            )
            .unwrap(),
            DfdlValue::Decimal("0".into())
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("round"),
                &[DfdlValue::Decimal("0.5".into())],
                &ctx
            )
            .unwrap(),
            DfdlValue::Decimal("1".into())
        );
        assert!(eval_fn_call(&QName::local("round"), &[DfdlValue::Float(f32::NAN)], &ctx).is_err());
        assert!(
            eval_fn_call(&QName::local("round"), &[DfdlValue::Double(f64::NAN)], &ctx).is_err()
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("round"),
                &[DfdlValue::Float(f32::INFINITY)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Float(f32::INFINITY)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("round"),
                &[DfdlValue::Double(f64::INFINITY)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Double(f64::INFINITY)
        );

        // 4. xs:double and xs:float type casting error branches (lowercase nan, inf, -inf)
        assert!(eval_fn_call(
            &QName::local("double"),
            &[DfdlValue::String("nan".into())],
            &ctx
        )
        .is_err());
        assert!(eval_fn_call(
            &QName::local("double"),
            &[DfdlValue::String("inf".into())],
            &ctx
        )
        .is_err());
        assert!(eval_fn_call(
            &QName::local("double"),
            &[DfdlValue::String("-inf".into())],
            &ctx
        )
        .is_err());
        assert!(eval_fn_call(
            &QName::local("float"),
            &[DfdlValue::String("nan".into())],
            &ctx
        )
        .is_err());
        assert!(eval_fn_call(
            &QName::local("float"),
            &[DfdlValue::String("inf".into())],
            &ctx
        )
        .is_err());
        assert!(eval_fn_call(
            &QName::local("float"),
            &[DfdlValue::String("-inf".into())],
            &ctx
        )
        .is_err());

        // Valid integer and boolean casts to double
        assert_eq!(
            eval_fn_call(&QName::local("double"), &[DfdlValue::Short(10)], &ctx).unwrap(),
            DfdlValue::Double(10.0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("double"), &[DfdlValue::Byte(5)], &ctx).unwrap(),
            DfdlValue::Double(5.0)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("double"),
                &[DfdlValue::UnsignedLong(100)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Double(100.0)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("double"),
                &[DfdlValue::UnsignedShort(50)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Double(50.0)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("double"),
                &[DfdlValue::UnsignedByte(25)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Double(25.0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("double"), &[DfdlValue::Boolean(true)], &ctx).unwrap(),
            DfdlValue::Double(1.0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("double"), &[DfdlValue::Boolean(false)], &ctx).unwrap(),
            DfdlValue::Double(0.0)
        );

        // Valid integer and boolean casts to float
        assert_eq!(
            eval_fn_call(&QName::local("float"), &[DfdlValue::Double(12.5)], &ctx).unwrap(),
            DfdlValue::Float(12.5)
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
            eval_fn_call(&QName::local("float"), &[DfdlValue::Short(15)], &ctx).unwrap(),
            DfdlValue::Float(15.0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("float"), &[DfdlValue::Byte(7)], &ctx).unwrap(),
            DfdlValue::Float(7.0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("float"), &[DfdlValue::UnsignedLong(30)], &ctx).unwrap(),
            DfdlValue::Float(30.0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("float"), &[DfdlValue::UnsignedInt(40)], &ctx).unwrap(),
            DfdlValue::Float(40.0)
        );
        assert_eq!(
            eval_fn_call(
                &QName::local("float"),
                &[DfdlValue::UnsignedShort(50)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Float(50.0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("float"), &[DfdlValue::UnsignedByte(60)], &ctx).unwrap(),
            DfdlValue::Float(60.0)
        );
        assert_eq!(
            eval_fn_call(&QName::local("float"), &[DfdlValue::Boolean(true)], &ctx).unwrap(),
            DfdlValue::Float(1.0)
        );

        // 5. xs:boolean across diverse data types
        assert_eq!(
            eval_fn_call(&QName::local("boolean"), &[DfdlValue::Int(1)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(&QName::local("boolean"), &[DfdlValue::Int(0)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        assert_eq!(
            eval_fn_call(&QName::local("boolean"), &[DfdlValue::Long(100)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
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
            eval_fn_call(&QName::local("boolean"), &[DfdlValue::Double(1.0)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert!(eval_fn_call(
            &QName::local("boolean"),
            &[DfdlValue::String("not_a_bool".into())],
            &ctx
        )
        .is_err());

        // 6. fn:not function across diverse data types
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::Boolean(false)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::Int(0)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::Long(0)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::Short(0)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::Byte(0)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::UnsignedLong(0)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::UnsignedInt(0)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::UnsignedShort(0)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::UnsignedByte(0)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::Float(0.0)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::Double(0.0)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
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

        // 7. fn:replace function
        let rep_res = eval_fn_call(
            &QName::local("replace"),
            &[
                DfdlValue::String("banana".into()),
                DfdlValue::String("a".into()),
                DfdlValue::String("o".into()),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(rep_res, DfdlValue::String("bonono".into()));

        // 8. addBoxed helper
        let add_b = eval_fn_call(
            &QName::local("addBoxed"),
            &[DfdlValue::Int(10), DfdlValue::Int(25)],
            &ctx,
        )
        .unwrap();
        assert_eq!(add_b, DfdlValue::Int(35));

        // 9. Logical operators error handling on non-boolean operands
        let mut ctx2 = ExprContext::new(None, &path, &[]);
        let and_bad1 = ExprAst::Binary {
            op: BinaryOp::And,
            left: Box::new(ExprAst::Literal(DfdlValue::Boolean(true))),
            right: Box::new(ExprAst::Literal(DfdlValue::Int(42))),
        };
        assert!(eval_expr(&and_bad1, &mut ctx2).is_err());

        let and_bad2 = ExprAst::Binary {
            op: BinaryOp::And,
            left: Box::new(ExprAst::Literal(DfdlValue::Int(42))),
            right: Box::new(ExprAst::Literal(DfdlValue::Boolean(true))),
        };
        assert!(eval_expr(&and_bad2, &mut ctx2).is_err());

        let or_bad1 = ExprAst::Binary {
            op: BinaryOp::Or,
            left: Box::new(ExprAst::Literal(DfdlValue::Boolean(false))),
            right: Box::new(ExprAst::Literal(DfdlValue::Int(42))),
        };
        assert!(eval_expr(&or_bad1, &mut ctx2).is_err());

        let or_bad2 = ExprAst::Binary {
            op: BinaryOp::Or,
            left: Box::new(ExprAst::Literal(DfdlValue::Int(42))),
            right: Box::new(ExprAst::Literal(DfdlValue::Boolean(false))),
        };
        assert!(eval_expr(&or_bad2, &mut ctx2).is_err());

        // 10. ExprContext::find_element helper method (lines 182-193)
        let mut doc_find = InfosetDocument::new();
        let mut root_find = InfosetElement::complex(QName::local("root"));
        let child_find = InfosetElement::simple(
            QName::local("child"),
            ElementState::Value(DfdlValue::Int(99)),
        );
        root_find
            .try_add_child(InfosetNode::Element(child_find))
            .unwrap();
        doc_find.root = Some(root_find);

        let p_child = InfosetPath::from_parts(alloc::vec!["root".into(), "child".into()], true);
        let ctx_find = ExprContext::new(Some(&doc_find), &p_child, &[]);
        let found_elem = ctx_find.find_element(&p_child);
        assert!(found_elem.is_some());
        if let Some(el) = found_elem {
            assert_eq!(el.state, ElementState::Value(DfdlValue::Int(99)));
        }

        // 11. fn:trace error (lines 328-331)
        let ast_trace = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.w3.org/2005/xpath-functions",
                "trace",
                Some("fn"),
            ),
            args: alloc::vec![ExprAst::Literal(DfdlValue::Int(1))],
        };
        let err_trace = eval_expr(&ast_trace, &mut ctx2).unwrap_err();
        assert!(err_trace
            .message
            .as_str()
            .contains("Unsupported function: fn:trace"));

        // 12. dfdl:valueLength with bits units (lines 549-555, 573-576)
        let ast_vlen = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.ogf.org/dfdl/dfdl-1.0/",
                "valueLength",
                Some("dfdl"),
            ),
            args: alloc::vec![
                ExprAst::Path(p_child.clone()),
                ExprAst::Literal(DfdlValue::String("bits".into())),
            ],
        };
        let mut ctx_vlen = ExprContext::new(Some(&doc_find), &p_child, &[]);
        let res_vlen = eval_expr(&ast_vlen, &mut ctx_vlen).unwrap();
        assert_eq!(res_vlen, DfdlValue::Long(32)); // 4 bytes * 8 bits

        // 13. dfdl:valueLength enclosing element error (lines 486-499)
        let mut ctx_enclosing = ExprContext::new(Some(&doc_find), &p_child, &[]);
        let p_parent = InfosetPath::from_parts(alloc::vec!["..".into()], false);
        let ast_vlen_enc = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.ogf.org/dfdl/dfdl-1.0/",
                "valueLength",
                Some("dfdl"),
            ),
            args: alloc::vec![
                ExprAst::Path(p_parent),
                ExprAst::Literal(DfdlValue::String("bytes".into())),
            ],
        };
        let err_enc = eval_expr(&ast_vlen_enc, &mut ctx_enclosing).unwrap_err();
        assert!(err_enc
            .message
            .as_str()
            .contains("Value Length cannot be computed for enclosing element"));

        // 14. dfdl:valueLength with characters units and enclosing_lengths (lines 444-451)
        let mut ctx_chars = ExprContext::new(Some(&doc_find), &p_child, &[]);
        let enc_lengths = [(
            alloc::string::String::from("child"),
            16, // 16 bits
            crate::schema::ir::LengthUnits::Bits,
            crate::encoding::EncodingKind::Utf8,
        )];
        ctx_chars.enclosing_lengths = &enc_lengths;
        let ast_vlen_chars = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.ogf.org/dfdl/dfdl-1.0/",
                "valueLength",
                Some("dfdl"),
            ),
            args: alloc::vec![
                ExprAst::Path(p_child.clone()),
                ExprAst::Literal(DfdlValue::String("characters".into())),
            ],
        };
        let res_chars = eval_expr(&ast_vlen_chars, &mut ctx_chars).unwrap();
        assert_eq!(res_chars, DfdlValue::Long(2)); // 16 bits / 8 bits per char = 2 chars

        // 15. dfdl:checkConstraints on absolute path, relative with .., and nil element (lines 583-608)
        let mut doc_nil = InfosetDocument::new();
        let nil_elem = InfosetElement::simple(QName::local("nil_elem"), ElementState::Nil);
        doc_nil.root = Some(nil_elem);
        let p_nil = InfosetPath::from_parts(alloc::vec!["nil_elem".into()], true); // absolute path /nil_elem
        let ast_cc_abs = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.ogf.org/dfdl/dfdl-1.0/",
                "checkConstraints",
                Some("dfdl"),
            ),
            args: alloc::vec![ExprAst::Path(p_nil)],
        };
        let p_curr = InfosetPath::root();
        let mut ctx_nil = ExprContext::new(Some(&doc_nil), &p_curr, &[]);
        let res_cc_nil = eval_expr(&ast_cc_abs, &mut ctx_nil).unwrap();
        assert_eq!(res_cc_nil, DfdlValue::Boolean(true));

        // 16. eval_prop_str_with_ctx with double curly braces (lines 662-663)
        let res_curlies = eval_prop_str_with_ctx("{{hello", Some(&ctx_nil), &p_curr);
        assert_eq!(res_curlies, Some("{hello".into()));

        // 17. fn:empty returning !exists (lines 343-351)
        let ast_empty = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.w3.org/2005/xpath-functions",
                "empty",
                Some("fn"),
            ),
            args: alloc::vec![ExprAst::Path(p_child.clone())],
        };
        let mut ctx_empty = ExprContext::new(Some(&doc_find), &p_child, &[]);
        assert_eq!(
            eval_expr(&ast_empty, &mut ctx_empty).unwrap(),
            DfdlValue::Boolean(false)
        );

        // 18. fn:count with parent step .. (lines 367-378)
        let p_count_parent =
            InfosetPath::from_parts(alloc::vec!["..".into(), "child".into()], false);
        let ast_count = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.w3.org/2005/xpath-functions",
                "count",
                Some("fn"),
            ),
            args: alloc::vec![ExprAst::Path(p_count_parent)],
        };
        let mut ctx_count = ExprContext::new(Some(&doc_find), &p_child, &[]);
        assert_eq!(
            eval_expr(&ast_count, &mut ctx_count).unwrap(),
            DfdlValue::Long(1)
        );

        // 19. dfdl:valueLength without units argument defaulting to bytes (lines 405-415)
        let ast_vlen_nounits = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.ogf.org/dfdl/dfdl-1.0/",
                "valueLength",
                Some("dfdl"),
            ),
            args: alloc::vec![ExprAst::Path(p_child.clone())],
        };
        let mut ctx_vlen_nounits = ExprContext::new(Some(&doc_find), &p_child, &[]);
        assert_eq!(
            eval_expr(&ast_vlen_nounits, &mut ctx_vlen_nounits).unwrap(),
            DfdlValue::Long(4)
        );

        // 20. fn:string on non-existent element returns Err (line 339)
        let p_missing = InfosetPath::from_parts(alloc::vec!["nonexistent".into()], false);
        let ast_str_missing = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.w3.org/2005/xpath-functions",
                "string",
                Some("fn"),
            ),
            args: alloc::vec![ExprAst::Path(p_missing)],
        };
        let mut ctx_str_missing = ExprContext::new(Some(&doc_find), &p_child, &[]);
        assert!(eval_expr(&ast_str_missing, &mut ctx_str_missing).is_err());

        // 21. fn:ceiling and fn:floor with NaN and Infinity (lines 2430-2485)
        let mut ctx_math = ExprContext::new(None, &p_curr, &[]);

        let ast_ceil_nan = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.w3.org/2005/xpath-functions",
                "ceiling",
                Some("fn"),
            ),
            args: alloc::vec![ExprAst::Literal(DfdlValue::Double(f64::NAN))],
        };
        assert!(eval_expr(&ast_ceil_nan, &mut ctx_math).is_err());

        let ast_ceil_inf = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.w3.org/2005/xpath-functions",
                "ceiling",
                Some("fn"),
            ),
            args: alloc::vec![ExprAst::Literal(DfdlValue::Double(f64::INFINITY))],
        };
        assert_eq!(
            eval_expr(&ast_ceil_inf, &mut ctx_math).unwrap(),
            DfdlValue::Double(f64::INFINITY)
        );

        let ast_floor_nan = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.w3.org/2005/xpath-functions",
                "floor",
                Some("fn"),
            ),
            args: alloc::vec![ExprAst::Literal(DfdlValue::Float(f32::NAN))],
        };
        assert!(eval_expr(&ast_floor_nan, &mut ctx_math).is_err());

        let ast_floor_inf = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.w3.org/2005/xpath-functions",
                "floor",
                Some("fn"),
            ),
            args: alloc::vec![ExprAst::Literal(DfdlValue::Float(f32::NEG_INFINITY))],
        };
        assert_eq!(
            eval_expr(&ast_floor_inf, &mut ctx_math).unwrap(),
            DfdlValue::Float(f32::NEG_INFINITY)
        );

        // 22. Standard variables (lines 685-691)
        for (var_name, expected_val) in [
            ("encoding", "UTF-8"),
            ("byteOrder", "bigEndian"),
            ("binaryFloatRep", "ieee"),
            ("outputNewLine", "\n"),
        ] {
            let ast_var = ExprAst::Variable(QName::local(var_name));
            let val = eval_expr(&ast_var, &mut ctx_math).unwrap();
            assert_eq!(val, DfdlValue::String(expected_val.into()));
        }

        // 23. dfdl:valueLength circular reference error (lines 507-520)
        let mut b_circ = crate::schema::builder::SchemaBuilder::new();
        let circ_props = crate::schema::ResolvedProperties {
            truncate_specified_length_string: true,
            length_prop: Some(
                crate::schema::ir::DfdlProp::parse_with("{ ../elemA }", |_| Ok(0)).unwrap(),
            ),
            ..Default::default()
        };
        let circ_elem = crate::schema::ir::TermKind::Element(crate::schema::ir::CompiledElement {
            name: QName::local("elemB"),
            type_ir: crate::schema::ir::CompiledType::Simple(
                crate::infoset::DfdlSimpleType::String,
            ),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        });
        let circ_id = b_circ
            .add_term_with_props(QName::local("elemB"), circ_elem, circ_props)
            .unwrap();
        b_circ.set_root(circ_id);
        let schema_circ = b_circ.build().unwrap();

        let ast_vl_circ = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.ogf.org/dfdl/dfdl-1.0/",
                "valueLength",
                Some("dfdl"),
            ),
            args: alloc::vec![ExprAst::Path(InfosetPath::from_parts(
                alloc::vec!["elemB".into()],
                false
            ))],
        };
        let p_elema = InfosetPath::from_parts(alloc::vec!["elemA".into()], false);
        let mut ctx_circ =
            ExprContext::new(None, &p_elema, &[]).with_schema(&schema_circ);
        let err_circ = eval_expr(&ast_vl_circ, &mut ctx_circ).unwrap_err();
        assert!(err_circ
            .message
            .as_str()
            .contains("Circular reference / circular dependency"));

        // 24. dfdl:valueLength self length calculation error (lines 470-477)
        let ast_vl_self = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.ogf.org/dfdl/dfdl-1.0/",
                "valueLength",
                Some("dfdl"),
            ),
            args: alloc::vec![ExprAst::Path(InfosetPath::parse("."))],
        };
        let p_elemb = InfosetPath::from_parts(alloc::vec!["elemB".into()], false);
        let mut ctx_self =
            ExprContext::new(None, &p_elemb, &[]).with_schema(&schema_circ);
        let err_self = eval_expr(&ast_vl_self, &mut ctx_self).unwrap_err();
        assert!(err_self
            .message
            .as_str()
            .contains("Value length unknown: cannot evaluate dfdl:valueLength"));

        // 25. fn:count with parent path . and .. (lines 368-378)
        let ast_count_parent = ExprAst::FnCall {
            name: QName::local("count"),
            args: alloc::vec![ExprAst::Path(InfosetPath::from_parts(
                alloc::vec!["..".into(), ".".into(), "item".into()],
                false
            ))],
        };
        let doc_count = crate::infoset::tree::InfosetDocument::new();
        let p_sub = InfosetPath::from_parts(alloc::vec!["root".into(), "sub".into()], false);
        let mut ctx_count = ExprContext::new(Some(&doc_count), &p_sub, &[]);
        assert_eq!(
            eval_expr(&ast_count_parent, &mut ctx_count).unwrap(),
            DfdlValue::Long(0)
        );

        // 26. dfdl:valueLength with characters units from enclosing_lengths (lines 440-449)
        let ast_vl_chars = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.ogf.org/dfdl/dfdl-1.0/",
                "valueLength",
                Some("dfdl"),
            ),
            args: alloc::vec![
                ExprAst::Path(InfosetPath::from_parts(alloc::vec!["target".into()], false)),
                ExprAst::Literal(DfdlValue::String("characters".into())),
            ],
        };
        let p_root = InfosetPath::root();
        let enc_lengths = [(
            "target".into(),
            10usize,
            crate::schema::ir::LengthUnits::Characters,
            "UTF-8".into(),
        )];
        let mut ctx_chars = ExprContext::new(None, &p_root, &[])
            .with_enclosing_lengths(&enc_lengths);
        assert_eq!(
            eval_expr(&ast_vl_chars, &mut ctx_chars).unwrap(),
            DfdlValue::Long(10)
        );
    }

    #[test]
    fn test_expr_eval_broad_edge_cases() {
        // 1. Predicate indexing with typed integers (Byte, Short, Long, Unsigned*)
        // Validates occurrences indexing using numeric subtypes.
        let mut doc = InfosetDocument::new();
        let mut root_elem = InfosetElement::complex(crate::types::QName::local("root"));
        let item1 = InfosetElement::simple(
            crate::types::QName::local("item"),
            ElementState::Value(DfdlValue::String("first".into())),
        );
        let item2 = InfosetElement::simple(
            crate::types::QName::local("item"),
            ElementState::Value(DfdlValue::String("second".into())),
        );
        root_elem.children.push(InfosetNode::Element(item1));
        root_elem.children.push(InfosetNode::Element(item2));
        doc.root = Some(root_elem);

        let p_root = InfosetPath::root();
        let mut ctx = ExprContext::new(Some(&doc), &p_root, &[]);

        // Test path expressions with predicate evaluating to expressions
        for pred_expr in [
            "item[xs:byte(2)]",
            "item[xs:short(2)]",
            "item[xs:long(2)]",
            "item[xs:unsignedByte(2)]",
            "item[xs:unsignedShort(2)]",
            "item[xs:unsignedInt(2)]",
            "item[xs:unsignedLong(2)]",
        ] {
            let ast = crate::expr::parse_expr(pred_expr).unwrap();
            assert_eq!(
                eval_expr(&ast, &mut ctx).unwrap(),
                DfdlValue::String("second".into())
            );
        }

        // 2. Binary AND/OR type errors with non-boolean operands
        // DFDL expression spec strictly requires boolean types for logical conjunction.
        let ast_bad_and = crate::expr::parse_expr("1 and fn:true()").unwrap();
        assert!(eval_expr(&ast_bad_and, &mut ctx).is_err());
        let ast_bad_or = crate::expr::parse_expr("fn:false() or 'abc'").unwrap();
        assert!(eval_expr(&ast_bad_or, &mut ctx).is_err());

        // 3. String length and value length on scalar variants
        // Verifies byte and bit length conversions on HexBinary, Short, Long, Byte.
        let ast_str_len =
            crate::expr::parse_expr("dfdl:valueLength(xs:hexBinary('AABBCC'), 'bits')").unwrap();
        assert_eq!(
            eval_expr(&ast_str_len, &mut ctx).unwrap(),
            DfdlValue::Long(24)
        );

        let ast_str_short = crate::expr::parse_expr("dfdl:valueLength(xs:short(1234))").unwrap();
        assert_eq!(
            eval_expr(&ast_str_short, &mut ctx).unwrap(),
            DfdlValue::Long(2)
        );
        let ast_str_ushort =
            crate::expr::parse_expr("dfdl:valueLength(xs:unsignedShort(1234))").unwrap();
        assert_eq!(
            eval_expr(&ast_str_ushort, &mut ctx).unwrap(),
            DfdlValue::Long(2)
        );
        let ast_str_float = crate::expr::parse_expr("dfdl:valueLength(xs:float(1.5))").unwrap();
        assert_eq!(
            eval_expr(&ast_str_float, &mut ctx).unwrap(),
            DfdlValue::Long(4)
        );
        let ast_str_chars =
            crate::expr::parse_expr("dfdl:valueLength('café', 'characters')").unwrap();
        assert_eq!(
            eval_expr(&ast_str_chars, &mut ctx).unwrap(),
            DfdlValue::Long(4)
        );

        let ast_str_byte = crate::expr::parse_expr("dfdl:valueLength(xs:byte(42))").unwrap();
        assert_eq!(
            eval_expr(&ast_str_byte, &mut ctx).unwrap(),
            DfdlValue::Long(1)
        );

        let ast_str_long = crate::expr::parse_expr("dfdl:valueLength(xs:long(9999))").unwrap();
        assert_eq!(
            eval_expr(&ast_str_long, &mut ctx).unwrap(),
            DfdlValue::Long(8)
        );

        // 4. Substring with float special values (NaN, -INF, +INF)
        // XPath 2.0 substring semantics on infinite and NaN indices.
        let ast_sub_nan =
            crate::expr::parse_expr("fn:substring('hello', xs:float('NaN'))").unwrap();
        assert_eq!(
            eval_expr(&ast_sub_nan, &mut ctx).unwrap(),
            DfdlValue::String(String::new())
        );
        let ast_sub_posinf =
            crate::expr::parse_expr("fn:substring('hello', xs:float('INF'), 2.0)").unwrap();
        assert_eq!(
            eval_expr(&ast_sub_posinf, &mut ctx).unwrap(),
            DfdlValue::String(String::new())
        );
        let ast_sub_neginf =
            crate::expr::parse_expr("fn:substring('hello', xs:float('-INF'), 2.0)").unwrap();
        assert_eq!(
            eval_expr(&ast_sub_neginf, &mut ctx).unwrap(),
            DfdlValue::String(String::new())
        );
        let ast_sub_neginf_2 =
            crate::expr::parse_expr("fn:substring('hello', xs:float('-INF'))").unwrap();
        assert_eq!(
            eval_expr(&ast_sub_neginf_2, &mut ctx).unwrap(),
            DfdlValue::String("hello".into())
        );

        // 5. checkRangeInclusive with various numeric types
        // Evaluates boundary validation across distinct integer representations.
        for val_expr in [
            "xs:short(5)",
            "xs:byte(5)",
            "xs:unsignedLong(5)",
            "xs:unsignedInt(5)",
            "xs:unsignedShort(5)",
            "xs:unsignedByte(5)",
        ] {
            let expr_str = format!(
                "dfdl:checkRangeInclusive({}, xs:short(1), xs:short(10))",
                val_expr
            );
            let ast_range = crate::expr::parse_expr(&expr_str).unwrap();
            assert_eq!(
                eval_expr(&ast_range, &mut ctx).unwrap(),
                DfdlValue::Boolean(true)
            );
        }

        // 6. Type constructor macro edge cases (xs:short, xs:byte, xs:unsigned*)
        // Verifies cross-conversion between signed and unsigned primitives.
        let ast_conv1 = crate::expr::parse_expr("xs:int(xs:short(10))").unwrap();
        assert_eq!(eval_expr(&ast_conv1, &mut ctx).unwrap(), DfdlValue::Int(10));
        let ast_conv2 = crate::expr::parse_expr("xs:int(xs:byte(10))").unwrap();
        assert_eq!(eval_expr(&ast_conv2, &mut ctx).unwrap(), DfdlValue::Int(10));
        let ast_conv3 = crate::expr::parse_expr("xs:int(xs:unsignedLong(10))").unwrap();
        assert_eq!(eval_expr(&ast_conv3, &mut ctx).unwrap(), DfdlValue::Int(10));
        let ast_conv4 = crate::expr::parse_expr("xs:int(xs:unsignedInt(10))").unwrap();
        assert_eq!(eval_expr(&ast_conv4, &mut ctx).unwrap(), DfdlValue::Int(10));
        let ast_conv5 = crate::expr::parse_expr("xs:int(xs:unsignedShort(10))").unwrap();
        assert_eq!(eval_expr(&ast_conv5, &mut ctx).unwrap(), DfdlValue::Int(10));
        let ast_conv6 = crate::expr::parse_expr("xs:int(xs:unsignedByte(10))").unwrap();
        assert_eq!(eval_expr(&ast_conv6, &mut ctx).unwrap(), DfdlValue::Int(10));

        // 7. Value conversions in value_to_i64 and value_to_f64
        // Bit shifts and rounding operations accepting unsigned types and decimals.
        let ast_shift =
            crate::expr::parse_expr("dfdl:leftShift(xs:unsignedShort(10), xs:unsignedByte(2))")
                .unwrap();
        assert_eq!(
            eval_expr(&ast_shift, &mut ctx).unwrap(),
            DfdlValue::UnsignedShort(40)
        );

        let ast_floor = crate::expr::parse_expr("fn:floor(xs:unsignedInt(42))").unwrap();
        assert_eq!(
            eval_expr(&ast_floor, &mut ctx).unwrap(),
            DfdlValue::UnsignedInt(42)
        );

        let ast_ceil = crate::expr::parse_expr("fn:ceiling(xs:short(17))").unwrap();
        assert_eq!(
            eval_expr(&ast_ceil, &mut ctx).unwrap(),
            DfdlValue::Short(17)
        );

        // 8. Complex element value length with prefixed child terms
        // Tests recursive valueLength calculation across nested complex elements with prefix types.
        let mut comp_elem = InfosetElement::complex(crate::types::QName::local("complexRoot"));
        let sub_child1 = InfosetElement::simple(
            crate::types::QName::local("sub1"),
            ElementState::Value(DfdlValue::String("data".into())),
        );
        let sub_child2 = InfosetElement::simple(
            crate::types::QName::local("sub2"),
            ElementState::Value(DfdlValue::String("more".into())),
        );
        comp_elem.children.push(InfosetNode::Element(sub_child1));
        comp_elem.children.push(InfosetNode::Element(sub_child2));

        let child1_props = crate::schema::ir::ResolvedProperties {
            length_kind: crate::schema::ir::LengthKind::Prefixed,
            prefix_length_type: Some(alloc::boxed::Box::new(
                crate::schema::ir::PrefixLengthDescriptor::from_legacy_desc(
                    "prefix:len:16:bits",
                ),
            )),
            initiator_prop: Some("[".into()),
            terminator_prop: Some("]".into()),
            ..Default::default()
        };

        let child2_props = crate::schema::ir::ResolvedProperties {
            length_kind: crate::schema::ir::LengthKind::Prefixed,
            prefix_length_type: Some(alloc::boxed::Box::new(
                crate::schema::ir::PrefixLengthDescriptor::from_legacy_desc("xs:int"),
            )),
            ..Default::default()
        };

        let mut builder = crate::schema::builder::SchemaBuilder::new();
        let elem1 = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("sub1"),
            type_ir: crate::schema::ir::CompiledType::Simple(
                crate::infoset::value::DfdlSimpleType::String,
            ),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let id1 = builder
            .add_term_with_props(
                crate::types::QName::local("sub1"),
                crate::schema::ir::TermKind::Element(elem1),
                child1_props,
            )
            .unwrap();

        let elem2 = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("sub2"),
            type_ir: crate::schema::ir::CompiledType::Simple(
                crate::infoset::value::DfdlSimpleType::String,
            ),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let id2 = builder
            .add_term_with_props(
                crate::types::QName::local("sub2"),
                crate::schema::ir::TermKind::Element(elem2),
                child2_props,
            )
            .unwrap();

        let seq_id = builder
            .add_term(
                crate::types::QName::local("seq"),
                crate::schema::ir::TermKind::Sequence(crate::schema::ir::CompiledSequence {
                    members: alloc::vec![id1, id2],
                }),
            )
            .unwrap();

        let root_elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("complexRoot"),
            type_ir: crate::schema::ir::CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term(
                crate::types::QName::local("complexRoot"),
                crate::schema::ir::TermKind::Element(root_elem),
            )
            .unwrap();
        builder.set_root(root_id);
        let sch = builder.build().unwrap();

        let mut doc2 = InfosetDocument::new();
        doc2.root = Some(comp_elem);
        let mut ctx2 = ExprContext::new(Some(&doc2), &p_root, &[]).with_schema(&sch);

        let ast_vl_comp =
            crate::expr::parse_expr("dfdl:valueLength(complexRoot, 'bytes')").unwrap();
        let res_vl = eval_expr(&ast_vl_comp, &mut ctx2).unwrap();
        // sub1: 4 data + 2 prefix + 1 init + 1 term = 8
        // sub2: 4 data + 4 prefix = 8
        // total = 16
        assert_eq!(res_vl, DfdlValue::Long(16));

        // 9. checkConstraints self-referencing error
        // Self-referencing constraint verification without an element value throws an error.
        let mut p_empty = InfosetPath::root();
        p_empty.try_push("missingElem").unwrap();
        let mut ctx3 = ExprContext::new(None, &p_empty, &[]);
        let ast_cc = crate::expr::parse_expr("dfdl:checkConstraints()").unwrap();
        assert!(eval_expr(&ast_cc, &mut ctx3).is_err());
    }

