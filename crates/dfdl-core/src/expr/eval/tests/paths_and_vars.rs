use super::*;

    /// Verifies path resolution states (Value, Empty, NoValue, Absent, Complex, OVC map, and errors).
    #[test]
    fn test_resolve_path_all_states_and_errors() {
        use crate::infoset::state::ElementState;
        use crate::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};

        let path = InfosetPath::parse("/root/child");

        // 1. No document provided
        let ctx_nodoc = ExprContext::new(None, &path, &[]);
        let err_nodoc = resolve_path(&path, &ctx_nodoc).unwrap_err();
        assert!(err_nodoc.message.as_str().contains("No Infoset document"));

        // Build document with root, child (Value), empty_child (Empty), noval_child (NoValue), and complex_child
        let simple_val = InfosetElement::simple(
            QName::local("child"),
            ElementState::Value(DfdlValue::Int(42)),
        );
        let empty_val = InfosetElement::simple(QName::local("empty_child"), ElementState::Empty);
        let noval_val = InfosetElement::simple(QName::local("noval_child"), ElementState::NoValue);
        let mut complex_el = InfosetElement::complex(QName::local("complex_child"));
        complex_el
            .children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("inner"),
                ElementState::Value(DfdlValue::String(String::from("inside"))),
            )));

        let mut root = InfosetElement::complex(QName::local("root"));
        root.children.push(InfosetNode::Element(simple_val));
        root.children.push(InfosetNode::Element(empty_val));
        root.children.push(InfosetNode::Element(noval_val));
        root.children.push(InfosetNode::Element(complex_el));

        let doc = InfosetDocument {
            root: Some(root),
            total_nodes: 5,
        };

        let curr_path = InfosetPath::parse("/root");
        let ctx = ExprContext::new(Some(&doc), &curr_path, &[]);

        // 2. Resolve value
        assert_eq!(
            resolve_path(&InfosetPath::parse("/root/child"), &ctx).unwrap(),
            DfdlValue::Int(42)
        );

        // 3. Resolve empty element
        assert_eq!(
            resolve_path(&InfosetPath::parse("/root/empty_child"), &ctx).unwrap(),
            DfdlValue::String(String::new())
        );

        // 4. Resolve NoValue simple element
        let err_noval = resolve_path(&InfosetPath::parse("/root/noval_child"), &ctx).unwrap_err();
        assert!(err_noval.message.as_str().contains("does not have a value"));

        // 5. Resolve complex element (does not have a simple value)
        let err_complex =
            resolve_path(&InfosetPath::parse("/root/complex_child"), &ctx).unwrap_err();
        assert!(err_complex.message.as_str().contains("Complex element"));

        // 6. Path not found (DFDL §23.3: runtime missing node is a backtrackable ExpressionError)
        let err_notfound = resolve_path(&InfosetPath::parse("/root/missing"), &ctx).unwrap_err();
        assert_eq!(err_notfound.kind, DFDLErrorKind::ExpressionError);
        assert!(!err_notfound.is_fatal());

        // 7. Self referencing without value
        let noval_path = InfosetPath::parse("/root/noval_child");
        let self_ctx = ExprContext::new(Some(&doc), &noval_path, &[]);
        let err_self = resolve_path(&InfosetPath::parse("."), &self_ctx).unwrap_err();
        assert!(
            err_self.message.as_str().contains("Circular reference")
                || err_self.message.as_str().contains("Self referencing")
        );

        // 8. OVC map override
        let mut ovc_map = alloc::collections::BTreeMap::new();
        ovc_map.insert(String::from("/root/noval_child"), DfdlValue::Int(100));
        let ctx_ovc = ExprContext::new(Some(&doc), &curr_path, &[])
            .with_ovc_values(Some(&ovc_map));
        assert_eq!(
            resolve_path(&InfosetPath::parse("/root/noval_child"), &ctx_ovc).unwrap(),
            DfdlValue::Int(100)
        );
    }

    /// Verifies normalize_infoset_path error handling (navigating past root, self mismatches, invalid index).
    #[test]
    fn test_normalize_infoset_path_steps_and_errors() {
        use crate::infoset::tree::{InfosetDocument, InfosetElement};

        let root = InfosetElement::complex(QName::local("root"));
        let doc = InfosetDocument {
            root: Some(root),
            total_nodes: 1,
        };
        let path = InfosetPath::parse("/root");
        let ctx = ExprContext::new(Some(&doc), &path, &[]);

        // Relative '..' past root error
        let rel_past_root =
            InfosetPath::from_parts(alloc::vec![String::from(".."), String::from("..")], false);
        let err_past_root = normalize_infoset_path(&rel_past_root, &ctx, Some(&doc)).unwrap_err();
        assert_eq!(err_past_root.kind, DFDLErrorKind::SchemaDefinition);

        // self::mismatch error: .(expected) when current is different
        let rel_self_mismatch =
            InfosetPath::from_parts(alloc::vec![String::from(".(wrong)")], false);
        let err_self_mismatch = normalize_infoset_path(&rel_self_mismatch, &ctx, Some(&doc)).unwrap_err();
        assert_eq!(err_self_mismatch.kind, DFDLErrorKind::SchemaDefinition);

        // Indexing on dot: .[1] error
        let rel_idx_dot = InfosetPath::from_parts(alloc::vec![String::from(".[1]")], false);
        let err_idx_dot = normalize_infoset_path(&rel_idx_dot, &ctx, Some(&doc)).unwrap_err();
        assert_eq!(err_idx_dot.kind, DFDLErrorKind::SchemaDefinition);

        // Indexing on dotdot: ..[1] error
        let rel_idx_dotdot = InfosetPath::from_parts(alloc::vec![String::from("..[1]")], false);
        let err_idx_dotdot = normalize_infoset_path(&rel_idx_dotdot, &ctx, Some(&doc)).unwrap_err();
        assert_eq!(err_idx_dotdot.kind, DFDLErrorKind::SchemaDefinition);
    }

    /// Verifies built-in XPath path-based functions (count, exists, empty, trace, valueLength).
    #[test]
    fn test_eval_expr_fncall_path_forms() {
        use crate::infoset::state::ElementState;
        use crate::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};

        let child1 =
            InfosetElement::simple(QName::local("item"), ElementState::Value(DfdlValue::Int(1)));
        let child2 =
            InfosetElement::simple(QName::local("item"), ElementState::Value(DfdlValue::Int(2)));
        let mut parent = InfosetElement::complex(QName::local("root"));
        parent.children.push(InfosetNode::Element(child1));
        parent.children.push(InfosetNode::Element(child2));
        let mut subgroup = InfosetElement::complex(QName::local("subgroup"));
        subgroup
            .children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("sub_item"),
                ElementState::Value(DfdlValue::Int(9)),
            )));
        parent.children.push(InfosetNode::Element(subgroup));

        let doc = InfosetDocument {
            root: Some(parent),
            total_nodes: 4,
        };

        let path = InfosetPath::parse("/root");
        let mut ctx = ExprContext::new(Some(&doc), &path, &[]);

        // fn:count with wildcard path
        let ast_count_star = ExprAst::FnCall {
            name: QName::local("count"),
            args: alloc::vec![ExprAst::Path(InfosetPath::from_parts(
                alloc::vec![String::from("root"), String::from("*")],
                true
            ))],
        };
        assert_eq!(
            eval_expr(&ast_count_star, &mut ctx).unwrap(),
            DfdlValue::Long(3)
        );

        // fn:count with specific child name
        let ast_count_item = ExprAst::FnCall {
            name: QName::local("count"),
            args: alloc::vec![ExprAst::Path(InfosetPath::from_parts(
                alloc::vec![String::from("root"), String::from("item")],
                true
            ))],
        };
        assert_eq!(
            eval_expr(&ast_count_item, &mut ctx).unwrap(),
            DfdlValue::Long(2)
        );

        // fn:exists with existing path
        let ast_exists_true = ExprAst::FnCall {
            name: QName::local("exists"),
            args: alloc::vec![ExprAst::Path(InfosetPath::parse("/root/item[1]"))],
        };
        assert_eq!(
            eval_expr(&ast_exists_true, &mut ctx).unwrap(),
            DfdlValue::Boolean(true)
        );

        // fn:exists with non-existing path
        let ast_exists_false = ExprAst::FnCall {
            name: QName::local("exists"),
            args: alloc::vec![ExprAst::Path(InfosetPath::parse("/root/nonexistent"))],
        };
        assert_eq!(
            eval_expr(&ast_exists_false, &mut ctx).unwrap(),
            DfdlValue::Boolean(false)
        );

        // fn:empty with existing path
        let ast_empty_false = ExprAst::FnCall {
            name: QName::local("empty"),
            args: alloc::vec![ExprAst::Path(InfosetPath::parse("/root/item[1]"))],
        };
        assert_eq!(
            eval_expr(&ast_empty_false, &mut ctx).unwrap(),
            DfdlValue::Boolean(false)
        );

        // fn:empty with non-existing path
        let ast_empty_true = ExprAst::FnCall {
            name: QName::local("empty"),
            args: alloc::vec![ExprAst::Path(InfosetPath::parse("/root/nonexistent"))],
        };
        assert_eq!(
            eval_expr(&ast_empty_true, &mut ctx).unwrap(),
            DfdlValue::Boolean(true)
        );

        // dfdlx:trace on simple value (fn:trace is prohibited)
        let dfdlx = |l: &str| QName::new(l, Some(String::from("dfdlx")), None);
        let ast_trace_simple = ExprAst::FnCall {
            name: dfdlx("trace"),
            args: alloc::vec![ExprAst::Path(InfosetPath::parse("/root/item[1]"))],
        };
        assert_eq!(
            eval_expr(&ast_trace_simple, &mut ctx).unwrap(),
            DfdlValue::Int(1)
        );

        // dfdlx:trace on complex element returns element name string
        let ast_trace_complex = ExprAst::FnCall {
            name: dfdlx("trace"),
            args: alloc::vec![ExprAst::Path(InfosetPath::parse("/root/subgroup"))],
        };
        assert_eq!(
            eval_expr(&ast_trace_complex, &mut ctx).unwrap(),
            DfdlValue::String(String::from("subgroup"))
        );

        // valueLength with enclosing_lengths
        let enc_lengths = [(
            String::from("root"),
            16usize,
            crate::schema::ir::LengthUnits::Bits,
            crate::encoding::EncodingKind::Ascii,
        )];
        let mut ctx_enc = ExprContext::new(Some(&doc), &path, &[])
            .with_enclosing_lengths(&enc_lengths);
        let dfdl_vl = QName::new("valueLength", Some(String::from("dfdl")), None);
        let ast_vl_bits = ExprAst::FnCall {
            name: dfdl_vl.clone(),
            args: alloc::vec![
                ExprAst::Path(InfosetPath::parse("/root")),
                ExprAst::Literal(DfdlValue::String(String::from("bits"))),
            ],
        };
        assert_eq!(
            eval_expr(&ast_vl_bits, &mut ctx_enc).unwrap(),
            DfdlValue::Long(16)
        );
        let ast_vl_bytes = ExprAst::FnCall {
            name: dfdl_vl,
            args: alloc::vec![
                ExprAst::Path(InfosetPath::parse("/root")),
                ExprAst::Literal(DfdlValue::String(String::from("bytes"))),
            ],
        };
        assert_eq!(
            eval_expr(&ast_vl_bytes, &mut ctx_enc).unwrap(),
            DfdlValue::Long(2)
        );
    }

    #[test]
    fn test_eval_builtin_functions_comprehensive() {
        let path = crate::types::InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);

        // String functions
        let res_cat = eval_fn_call(
            &QName::local("concat"),
            &[
                DfdlValue::String("a".into()),
                DfdlValue::String("b".into()),
                DfdlValue::Int(1),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_cat, DfdlValue::String("ab1".into()));

        let res_len = eval_fn_call(
            &QName::local("string-length"),
            &[DfdlValue::String("hello".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_len, DfdlValue::Long(5));

        let res_sub = eval_fn_call(
            &QName::local("substring"),
            &[
                DfdlValue::String("hello world".into()),
                DfdlValue::Int(1),
                DfdlValue::Int(5),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_sub, DfdlValue::String("hello".into()));

        let res_before = eval_fn_call(
            &QName::local("substring-before"),
            &[
                DfdlValue::String("abc-def".into()),
                DfdlValue::String("-".into()),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_before, DfdlValue::String("abc".into()));

        let res_after = eval_fn_call(
            &QName::local("substring-after"),
            &[
                DfdlValue::String("abc-def".into()),
                DfdlValue::String("-".into()),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_after, DfdlValue::String("def".into()));

        let res_has = eval_fn_call(
            &QName::local("contains"),
            &[
                DfdlValue::String("testing".into()),
                DfdlValue::String("est".into()),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_has, DfdlValue::Boolean(true));

        let res_sw = eval_fn_call(
            &QName::local("starts-with"),
            &[
                DfdlValue::String("testing".into()),
                DfdlValue::String("test".into()),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_sw, DfdlValue::Boolean(true));

        let res_ew = eval_fn_call(
            &QName::local("ends-with"),
            &[
                DfdlValue::String("testing".into()),
                DfdlValue::String("ing".into()),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_ew, DfdlValue::Boolean(true));

        let res_up = eval_fn_call(
            &QName::local("upper-case"),
            &[DfdlValue::String("abc".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_up, DfdlValue::String("ABC".into()));

        let res_low = eval_fn_call(
            &QName::local("lower-case"),
            &[DfdlValue::String("ABC".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_low, DfdlValue::String("abc".into()));

        let res_rep = eval_fn_call(
            &QName::with_namespace("urn:example:com:javaudfs:stringfunctions", "replace", Some("str")),
            &[
                DfdlValue::String("a-b-c".into()),
                DfdlValue::String("-".into()),
                DfdlValue::String("_".into()),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_rep, DfdlValue::String("a_b_c".into()));

        // Math functions
        let res_abs = eval_fn_call(&QName::local("abs"), &[DfdlValue::Int(-42)], &ctx).unwrap();
        assert_eq!(res_abs, DfdlValue::Int(42));

        let res_ceil =
            eval_fn_call(&QName::local("ceiling"), &[DfdlValue::Double(3.2)], &ctx).unwrap();
        assert_eq!(res_ceil, DfdlValue::Double(4.0));

        let res_fl = eval_fn_call(&QName::local("floor"), &[DfdlValue::Double(3.8)], &ctx).unwrap();
        assert_eq!(res_fl, DfdlValue::Double(3.0));

        let res_rnd =
            eval_fn_call(&QName::local("round"), &[DfdlValue::Double(3.5)], &ctx).unwrap();
        assert_eq!(res_rnd, DfdlValue::Double(4.0));

        // Logic & Compare
        let res_cmp = eval_fn_call(
            &QName::local("compare"),
            &[DfdlValue::String("a".into()), DfdlValue::String("b".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_cmp, DfdlValue::Int(-1));

        let res_not =
            eval_fn_call(&QName::local("not"), &[DfdlValue::Boolean(false)], &ctx).unwrap();
        assert_eq!(res_not, DfdlValue::Boolean(true));

        let res_bool = eval_fn_call(
            &QName::local("boolean"),
            &[DfdlValue::String("true".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_bool, DfdlValue::Boolean(true));

        // Calendar extraction
        let res_dt = eval_fn_call(
            &QName::local("year-from-date"),
            &[DfdlValue::Date("2026-10-08".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_dt, DfdlValue::Long(2026));

        let res_m = eval_fn_call(
            &QName::local("month-from-date"),
            &[DfdlValue::Date("2026-10-08".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_m, DfdlValue::Long(10));

        let res_d = eval_fn_call(
            &QName::local("day-from-date"),
            &[DfdlValue::Date("2026-10-08".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_d, DfdlValue::Long(8));

        let res_h = eval_fn_call(
            &QName::local("hours-from-time"),
            &[DfdlValue::Time("14:30:15".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_h, DfdlValue::Long(14));

        let res_min = eval_fn_call(
            &QName::local("minutes-from-time"),
            &[DfdlValue::Time("14:30:15".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_min, DfdlValue::Long(30));

        let res_sec = eval_fn_call(
            &QName::local("seconds-from-time"),
            &[DfdlValue::Time("14:30:15".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_sec, DfdlValue::Decimal("15".into()));

        // xs casts (use xs: prefix)
        let xs = |l: &str| QName::new(l, Some(String::from("xs")), None);
        let dfdlx = |l: &str| QName::new(l, Some(String::from("dfdlx")), None);
        let res_i = eval_fn_call(
            &xs("int"),
            &[DfdlValue::String("123".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_i, DfdlValue::Int(123));

        let res_l = eval_fn_call(&xs("long"), &[DfdlValue::Int(123)], &ctx).unwrap();
        assert_eq!(res_l, DfdlValue::Long(123));

        let res_sh = eval_fn_call(&xs("short"), &[DfdlValue::Int(123)], &ctx).unwrap();
        assert_eq!(res_sh, DfdlValue::Short(123));

        let res_by = eval_fn_call(&xs("byte"), &[DfdlValue::Int(123)], &ctx).unwrap();
        assert_eq!(res_by, DfdlValue::Byte(123));

        let res_ub =
            eval_fn_call(&xs("unsignedByte"), &[DfdlValue::Int(250)], &ctx).unwrap();
        assert_eq!(res_ub, DfdlValue::UnsignedByte(250));

        let res_us = eval_fn_call(
            &xs("unsignedShort"),
            &[DfdlValue::Int(60000)],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_us, DfdlValue::UnsignedShort(60000));

        let res_ui = eval_fn_call(
            &xs("unsignedInt"),
            &[DfdlValue::Long(100000)],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_ui, DfdlValue::UnsignedInt(100000));

        let res_ul = eval_fn_call(
            &xs("unsignedLong"),
            &[DfdlValue::Long(100000)],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_ul, DfdlValue::UnsignedLong(100000));

        let res_flt = eval_fn_call(
            &xs("float"),
            &[DfdlValue::String("1.5".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_flt, DfdlValue::Float(1.5));

        let res_str = eval_fn_call(&QName::local("string"), &[DfdlValue::Int(99)], &ctx).unwrap();
        assert_eq!(res_str, DfdlValue::String("99".into()));

        // Bitwise operations (use dfdlx: prefix)
        let res_band = eval_fn_call(
            &dfdlx("bitAnd"),
            &[DfdlValue::Long(0b1100), DfdlValue::Long(0b1010)],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_band, DfdlValue::Long(0b1000));

        let res_bor = eval_fn_call(
            &dfdlx("bitOr"),
            &[DfdlValue::Long(0b1100), DfdlValue::Long(0b1010)],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_bor, DfdlValue::Long(0b1110));

        let res_bxor = eval_fn_call(
            &dfdlx("bitXor"),
            &[DfdlValue::Long(0b1100), DfdlValue::Long(0b1010)],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_bxor, DfdlValue::Long(0b0110));

        let res_bnot = eval_fn_call(&dfdlx("bitNot"), &[DfdlValue::Byte(0)], &ctx).unwrap();
        assert_eq!(res_bnot, DfdlValue::Byte(-1));

        let res_shl = eval_fn_call(
            &dfdlx("leftShift"),
            &[DfdlValue::Int(1), DfdlValue::Int(3)],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_shl, DfdlValue::Int(8));

        let res_shr = eval_fn_call(
            &dfdlx("rightShift"),
            &[DfdlValue::Int(8), DfdlValue::Int(3)],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_shr, DfdlValue::Int(1));

        // Entities & Helpers
        let res_ent = eval_fn_call(
            &QName::new("decodeDFDLEntities", Some(String::from("dfdl")), None),
            &[DfdlValue::String("%SP;".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_ent, DfdlValue::String(" ".into()));

        let sudf = |l: &str| {
            QName::with_namespace(
                "http://example.com/scala/sudfs",
                l,
                Some("sgsu"),
            )
        };
        let udf_q = |l: &str| {
            QName::with_namespace(
                "http://example.com/scala/iudfs",
                l,
                Some("udf"),
            )
        };
        let res_hello = eval_fn_call(&sudf("sayHello"), &[], &ctx).unwrap();
        assert_eq!(res_hello, DfdlValue::String("Hello".into()));

        let res_add = eval_fn_call(
            &udf_q("addPrimitive"),
            &[DfdlValue::Int(10), DfdlValue::Int(20)],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_add, DfdlValue::Int(30));

        // Unqualified compare defaults to XPath integer ordering without UDF default namespace
        let res_cmp_std = eval_fn_call(
            &QName::local("compare"),
            &[DfdlValue::String("a".into()), DfdlValue::String("a".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_cmp_std, DfdlValue::Int(0));

        // With default namespace bound to javaudfs:stringfunctions, compare returns boolean
        let ns = alloc::vec![(
            String::new(),
            String::from("urn:example:com:javaudfs:stringfunctions"),
        )];
        let ctx_udf = ExprContext::new(None, &path, &[]).with_namespaces(&ns);
        let res_cmp_udf = eval_fn_call(
            &QName::local("compare"),
            &[DfdlValue::String("a".into()), DfdlValue::String("a".into())],
            &ctx_udf,
        )
        .unwrap();
        assert_eq!(res_cmp_udf, DfdlValue::Boolean(true));
    }

    #[test]
    fn test_wave_pu29_empty_typed_path_and_exactly_one() {
        use crate::infoset::{DfdlSimpleType, ElementState, InfosetDocument, InfosetElement, InfosetNode};
        use crate::schema::builder::SchemaBuilder;
        use crate::schema::ir::{CompiledElement, CompiledSequence, CompiledType, TermKind};

        let mut sb = SchemaBuilder::new();
        let hb_id = sb
            .add_term(
                QName::local("hb"),
                TermKind::Element(CompiledElement {
                    name: QName::local("hb"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        let num_id = sb
            .add_term(
                QName::local("num"),
                TermKind::Element(CompiledElement {
                    name: QName::local("num"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        let s_id = sb
            .add_term(
                QName::local("s"),
                TermKind::Element(CompiledElement {
                    name: QName::local("s"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        let seq_id = sb
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![hb_id, num_id, s_id],
                }),
            )
            .unwrap();
        let root_id = sb
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        sb.set_root(root_id);
        let sch = sb.build_semantic().unwrap();

        let mut root_el = InfosetElement::complex(QName::local("root"));
        root_el.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("hb"),
            ElementState::Empty,
        )));
        root_el.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("num"),
            ElementState::Empty,
        )));
        root_el.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("s"),
            ElementState::Empty,
        )));
        let doc = InfosetDocument::with_root(root_el);
        let cur = InfosetPath::parse("/root");
        let mut ctx = ExprContext::new(Some(&doc), &cur, &[]).with_schema(&sch);

        // P1-37: Empty xs:hexBinary resolves to HexBinary([]), allowing eq xs:hexBinary('').
        let ast_eq = crate::expr::parse_expr("./hb eq xs:hexBinary('')").unwrap();
        assert_eq!(eval_expr(&ast_eq, &mut ctx).unwrap(), DfdlValue::Boolean(true));

        let ast_exo_hb = crate::expr::parse_expr("fn:exactly-one(./hb)").unwrap();
        assert_eq!(eval_expr(&ast_exo_hb, &mut ctx).unwrap(), DfdlValue::HexBinary(alloc::vec![]));

        // Empty xs:string resolves to "".
        let ast_s = crate::expr::parse_expr("./s").unwrap();
        assert_eq!(eval_expr(&ast_s, &mut ctx).unwrap(), DfdlValue::String(String::new()));

        // Empty xs:int raises ExpressionError instead of returning "".
        let ast_num = crate::expr::parse_expr("./num").unwrap();
        assert_eq!(
            eval_expr(&ast_num, &mut ctx).unwrap_err().kind,
            DFDLErrorKind::ExpressionError
        );
        let ast_exo_num = crate::expr::parse_expr("fn:exactly-one(./num)").unwrap();
        assert_eq!(
            eval_expr(&ast_exo_num, &mut ctx).unwrap_err().kind,
            DFDLErrorKind::ExpressionError
        );
    }

