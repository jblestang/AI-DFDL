#![allow(clippy::unwrap_used, clippy::panic)]
    use super::*;
    use alloc::string::{String, ToString};
    use crate::error::DFDLErrorKind;
    use crate::infoset::events::{InfosetEvent, InfosetEventSink};
    use crate::infoset::tree::InfosetBuilder;
    use crate::infoset::value::DfdlValue;
    use crate::types::{InfosetPath, QName};

    #[test]
    fn test_pest_expression_parsing_literals() {
        let ast = parse_expr("{ 123 + 456 }").unwrap();
        assert_eq!(
            ast,
            ExprAst::Binary {
                op: BinaryOp::Add,
                left: alloc::boxed::Box::new(ExprAst::Literal(DfdlValue::Long(123))),
                right: alloc::boxed::Box::new(ExprAst::Literal(DfdlValue::Long(456))),
            }
        );
        assert_eq!(
            parse_expr("{ 'don''t' }").unwrap(),
            ExprAst::Literal(DfdlValue::String("don't".into()))
        );
        assert_eq!(
            parse_expr(r#"{ "a""b" }"#).unwrap(),
            ExprAst::Literal(DfdlValue::String("a\"b".into()))
        );
        assert_eq!(
            parse_expr(r"{ 'C:\path\' }").unwrap(),
            ExprAst::Literal(DfdlValue::String(r"C:\path\".into()))
        );
    }

    #[test]
    fn test_pest_expression_parsing_relational_and_logic() {
        let ast = parse_expr("{ ($x ge 10) and ($y lt 20) }").unwrap();
        match ast {
            ExprAst::Binary {
                op: BinaryOp::And,
                left,
                right,
            } => {
                assert!(matches!(
                    *left,
                    ExprAst::Binary {
                        op: BinaryOp::Ge,
                        ..
                    }
                ));
                assert!(matches!(
                    *right,
                    ExprAst::Binary {
                        op: BinaryOp::Lt,
                        ..
                    }
                ));
            }
            _ => panic!("Expected And binary ast node"),
        }
    }

    #[test]
    fn test_pest_expression_parsing_function_calls() {
        let ast = parse_expr("{ fn:concat('hello ', $name) }").unwrap();
        match ast {
            ExprAst::FnCall { name, args } => {
                assert_eq!(name.local_name, "concat");
                assert_eq!(args.len(), 2);
            }
            _ => panic!("Expected FnCall AST node"),
        }
    }

    #[test]
    fn test_pest_path_with_predicate() {
        let ast = parse_expr(r#"{ ../../E1Word[1]/contents eq "a" }"#).unwrap();
        match ast {
            ExprAst::Binary { ref left, .. } => {
                if let ExprAst::Path(ref p) = **left {
                    assert_eq!(&p.segments()[..], &["..", "..", "E1Word[1]", "contents"]);
                } else {
                    panic!("Expected Path, got {:?}", left);
                }
            }
            _ => panic!("Expected Binary AST node"),
        }

        let mut builder = InfosetBuilder::new();
        builder
            .push_event_with_hidden(
                InfosetEvent::StartElement {
                    name: QName::local("msgA"),
                    is_nil: false,
                },
                false,
            )
            .unwrap();

        builder
            .push_event_with_hidden(
                InfosetEvent::StartElement {
                    name: QName::local("E1Word"),
                    is_nil: false,
                },
                false,
            )
            .unwrap();
        builder
            .push_event_with_hidden(
                InfosetEvent::SimpleValue {
                    name: QName::local("contents"),
                    value: DfdlValue::String(alloc::string::String::from("a")),
                },
                false,
            )
            .unwrap();
        builder
            .push_event_with_hidden(
                InfosetEvent::EndElement {
                    name: QName::local("E1Word"),
                },
                false,
            )
            .unwrap();

        builder
            .push_event_with_hidden(
                InfosetEvent::StartElement {
                    name: QName::local("E1Word"),
                    is_nil: false,
                },
                false,
            )
            .unwrap();
        builder
            .push_event_with_hidden(
                InfosetEvent::SimpleValue {
                    name: QName::local("contents"),
                    value: DfdlValue::String(alloc::string::String::from("b")),
                },
                false,
            )
            .unwrap();
        builder
            .push_event_with_hidden(
                InfosetEvent::EndElement {
                    name: QName::local("E1Word"),
                },
                false,
            )
            .unwrap();

        builder
            .push_event_with_hidden(
                InfosetEvent::StartElement {
                    name: QName::local("C3Word"),
                    is_nil: false,
                },
                false,
            )
            .unwrap();
        builder
            .push_event_with_hidden(
                InfosetEvent::StartElement {
                    name: QName::local("A"),
                    is_nil: false,
                },
                false,
            )
            .unwrap();

        let doc = builder.try_active_doc().unwrap();
        let curr_path = builder.try_current_path().unwrap();
        let mut ctx = ExprContext::new(Some(&doc), &curr_path, &[]);

        let res = eval_expr(&ast, &mut ctx);
        assert_eq!(res.unwrap(), DfdlValue::Boolean(true));
    }

    #[test]
    fn test_pest_path_with_dots_in_qname() {
        // Valid XML NCNames can contain dots, e.g. STANAG 5516 / Link 16 Word_J2.0I.
        let expr_str = "{ ../ms:Word_J2.0I/ms:OriginatorEnvironment_275-001 eq 0 }";
        let res = parse_expr(expr_str);
        assert!(res.is_ok(), "parse expression with dot in QName local name: {:?}", res);
        if let Ok(ast) = res {
            match ast {
                ExprAst::Binary { op, ref left, ref right } => {
                    assert_eq!(op, BinaryOp::Eq);
                    assert!(matches!(&**left, ExprAst::Path(_)), "Expected Path on left side of comparison, got {:?}", left);
                    if let ExprAst::Path(ref p) = **left {
                        assert_eq!(
                            &p.segments()[..],
                            &["..", "ms:Word_J2.0I", "ms:OriginatorEnvironment_275-001"]
                        );
                    }
                    assert_eq!(**right, ExprAst::Literal(DfdlValue::Long(0)));
                }
                other => assert!(matches!(other, ExprAst::Binary { .. }), "Expected Binary AST node, got {:?}", other),
            }
        }
    }

    #[test]
    fn test_expression_evaluation() {
        let ast = parse_expr("{ $a + ($b * 2) }").unwrap();
        let path = InfosetPath::root();
        let vars = [("a", DfdlValue::Long(10)), ("b", DfdlValue::Long(5))];

        let mut ctx = ExprContext::new(None, &path, &vars);
        let res = eval_expr(&ast, &mut ctx).unwrap();
        assert_eq!(res, DfdlValue::Long(20));
    }

    #[test]
    fn test_expression_fn_not() {
        let ast1 = parse_expr("{ fn:not(fn:true()) }").unwrap();
        let ast2 = parse_expr("{ fn:not(1 eq 2) }").unwrap();
        let path = InfosetPath::root();

        let mut ctx1 = ExprContext::new(None, &path, &[]);
        assert_eq!(
            eval_expr(&ast1, &mut ctx1).unwrap(),
            DfdlValue::Boolean(false)
        );

        let mut ctx2 = ExprContext::new(None, &path, &[]);
        assert_eq!(
            eval_expr(&ast2, &mut ctx2).unwrap(),
            DfdlValue::Boolean(true)
        );
    }

    #[test]
    fn test_expression_udfs_and_bitwise_functions() {
        let ast_replace = parse_expr("{ str:replace('Hello World', 'World', 'DFDL') }").unwrap();
        let ast_bitand = parse_expr("{ dfdlx:bitAnd(12, 10) }").unwrap();
        let ast_bitor = parse_expr("{ dfdlx:bitOr(12, 10) }").unwrap();
        let ast_bitxor = parse_expr("{ dfdlx:bitXor(12, 10) }").unwrap();
        let ast_add = parse_expr("{ sgiu:addBoxed(31, 11) }").unwrap();

        let path = InfosetPath::root();
        let udf_ns = [
            (
                alloc::string::String::from("sgiu"),
                alloc::string::String::from("http://example.com/scala/iudfs"),
            ),
            (
                alloc::string::String::from("str"),
                alloc::string::String::from("urn:example:com:javaudfs:stringfunctions"),
            ),
        ];
        let mut ctx = ExprContext::new(None, &path, &[]).with_namespaces(&udf_ns);

        assert_eq!(
            eval_expr(&ast_replace, &mut ctx).unwrap(),
            DfdlValue::String(alloc::string::String::from("Hello DFDL"))
        );
        assert_eq!(
            eval_expr(&ast_bitand, &mut ctx).unwrap(),
            DfdlValue::Long(8)
        );
        assert_eq!(
            eval_expr(&ast_bitor, &mut ctx).unwrap(),
            DfdlValue::Long(14)
        );
        assert_eq!(
            eval_expr(&ast_bitxor, &mut ctx).unwrap(),
            DfdlValue::Long(6)
        );
        assert_eq!(eval_expr(&ast_add, &mut ctx).unwrap(), DfdlValue::Int(42));
    }

    #[test]
    fn test_expression_evaluation_with_infoset_doc() {
        use crate::limits::ResourceLimits;
        let mut builder = InfosetBuilder::with_limits(ResourceLimits::default());
        builder.push_event(InfosetEvent::StartDocument).unwrap();
        builder
            .push_event(InfosetEvent::StartElement {
                name: QName::local("root"),
                is_nil: false,
            })
            .unwrap();
        builder
            .push_event(InfosetEvent::SimpleValue {
                name: QName::local("len"),
                value: DfdlValue::Long(42),
            })
            .unwrap();
        builder
            .push_event(InfosetEvent::EndElement {
                name: QName::local("root"),
            })
            .unwrap();
        builder.push_event(InfosetEvent::EndDocument).unwrap();
        let doc = builder.build().unwrap();

        let ast = parse_expr("{ /root/len * 2 }").unwrap();
        let path = InfosetPath::root();
        let vars = [];

        let mut ctx = ExprContext::new(Some(&doc), &path, &vars);
        let res = eval_expr(&ast, &mut ctx).unwrap();
        assert_eq!(res, DfdlValue::Long(84));
    }

    #[test]
    fn test_property_store_inheritance() {
        let mut parent = PropertyStore::new();
        parent.set_property("representation", "text").unwrap();
        parent.set_property("byteOrder", "bigEndian").unwrap();
        parent.set_property("alignment", "4").unwrap();

        let mut child = PropertyStore::new();
        child.set_property("alignment", "8").unwrap();

        assert_eq!(
            child.resolve_property(Some(&parent), "byteOrder", "littleEndian"),
            "bigEndian"
        );
        assert_eq!(child.resolve_property(Some(&parent), "alignment", "1"), "8");

        let resolved = child.to_resolved_properties(Some(&parent)).unwrap();
        assert_eq!(resolved.alignment, 8);
        assert_eq!(resolved.byte_order, crate::io::traits::ByteOrder::BigEndian);
    }

    #[test]
    fn test_expression_if_then_else_and_idiv() {
        let ast = parse_expr("{ if ($x gt 10) then ($x idiv 2) else ($x + 1) }").unwrap();
        let path = InfosetPath::root();

        let vars_high = [("x", DfdlValue::Long(25))];
        let mut ctx_high = ExprContext::new(None, &path, &vars_high);
        assert_eq!(eval_expr(&ast, &mut ctx_high).unwrap(), DfdlValue::Long(12));

        let vars_low = [("x", DfdlValue::Long(4))];
        let mut ctx_low = ExprContext::new(None, &path, &vars_low);
        assert_eq!(eval_expr(&ast, &mut ctx_low).unwrap(), DfdlValue::Long(5));
    }

    #[test]
    fn test_xpath_numeric_coercion_and_string_operands() {
        let path = InfosetPath::root();

        // DFDL §23 / XPath 2.0: arithmetic operators require numeric operands; strings are not implicitly coerced.
        let ast1 = parse_expr("{ $a * $b }").unwrap();
        let vars1 = [
            ("a", DfdlValue::String(alloc::string::String::from("7"))),
            ("b", DfdlValue::String(alloc::string::String::from("7"))),
        ];
        let mut ctx1 = ExprContext::new(None, &path, &vars1);
        let err1 = eval_expr(&ast1, &mut ctx1).unwrap_err();
        assert!(err1.message.to_string().contains("requires numeric operands"));

        // Mixed Int and String addition must also be rejected
        let ast2 = parse_expr("{ $x + 5 }").unwrap();
        let vars2 = [("x", DfdlValue::String(alloc::string::String::from("10")))];
        let mut ctx2 = ExprContext::new(None, &path, &vars2);
        let err2 = eval_expr(&ast2, &mut ctx2).unwrap_err();
        assert!(err2.message.to_string().contains("requires numeric operands"));
    }

    #[test]
    fn test_dfdl_length_functions() {
        let path = InfosetPath::root();

        // dfdl:valueLength('hello', 'bytes') -> 5
        let ast1 = parse_expr("{ dfdl:valueLength('hello', 'bytes') }").unwrap();
        let mut ctx1 = ExprContext::new(None, &path, &[]);
        assert_eq!(eval_expr(&ast1, &mut ctx1).unwrap(), DfdlValue::Long(5));

        // dfdl:valueLength('hello', 'bits') -> 40
        let ast2 = parse_expr("{ dfdl:valueLength('hello', 'bits') }").unwrap();
        let mut ctx2 = ExprContext::new(None, &path, &[]);
        assert_eq!(eval_expr(&ast2, &mut ctx2).unwrap(), DfdlValue::Long(40));

        // dfdl:contentLength('abc', 'bytes') -> 3; 1-arg omits required lengthUnits -> SDE
        let ast3 = parse_expr("{ dfdl:contentLength('abc', 'bytes') }").unwrap();
        let mut ctx3 = ExprContext::new(None, &path, &[]);
        assert_eq!(eval_expr(&ast3, &mut ctx3).unwrap(), DfdlValue::Long(3));
        let ast_missing_units = parse_expr("{ dfdl:contentLength('abc') }").unwrap();
        let mut ctx4 = ExprContext::new(None, &path, &[]);
        assert_eq!(
            eval_expr(&ast_missing_units, &mut ctx4).unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
    }

    #[test]
    fn test_relative_path_navigation_nested() {
        use crate::infoset::state::ElementState;
        use crate::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
        let mut root = InfosetElement::complex(QName::local("e2"));
        let mut header = InfosetElement::complex(QName::local("header"));
        let msg_size = InfosetElement::simple(
            QName::local("message_size"),
            ElementState::Value(DfdlValue::UnsignedInt(7)),
        );
        let _ = header.children.try_reserve(1);
        header.children.push(InfosetNode::Element(msg_size));
        let _ = root.children.try_reserve(1);
        root.children.push(InfosetNode::Element(header));

        let doc = InfosetDocument {
            root: Some(root),
            total_nodes: 3,
        };

        let mut current_path = InfosetPath::root();
        let _ = current_path.try_push("e2");
        let _ = current_path.try_push("message");

        let ast = parse_expr("{ ../header/message_size - 4 }").unwrap();
        let mut ctx = ExprContext::new(Some(&doc), &current_path, &[]);

        assert_eq!(eval_expr(&ast, &mut ctx).unwrap(), DfdlValue::Long(3));
    }

    #[test]
    fn test_xpath_string_functions_and_edge_cases() {
        let path = InfosetPath::root();

        // Standard 1-based substring
        let ast1 = parse_expr("{ fn:substring('hello world', 1, 5) }").unwrap();
        let mut ctx1 = ExprContext::new(None, &path, &[]);
        assert_eq!(
            eval_expr(&ast1, &mut ctx1).unwrap(),
            DfdlValue::String(alloc::string::String::from("hello"))
        );

        // Missing length parameter -> remainder of string
        let ast2 = parse_expr("{ fn:substring('hello world', 7) }").unwrap();
        let mut ctx2 = ExprContext::new(None, &path, &[]);
        assert_eq!(
            eval_expr(&ast2, &mut ctx2).unwrap(),
            DfdlValue::String(alloc::string::String::from("world"))
        );

        // Out-of-bounds start index -> empty string
        let ast3 = parse_expr("{ fn:substring('hello world', 50, 5) }").unwrap();
        let mut ctx3 = ExprContext::new(None, &path, &[]);
        assert_eq!(
            eval_expr(&ast3, &mut ctx3).unwrap(),
            DfdlValue::String(alloc::string::String::new())
        );

        // Length exceeding available string bounds -> truncated to available length
        let ast4 = parse_expr("{ fn:substring('hello world', 1, 100) }").unwrap();
        let mut ctx4 = ExprContext::new(None, &path, &[]);
        assert_eq!(
            eval_expr(&ast4, &mut ctx4).unwrap(),
            DfdlValue::String(alloc::string::String::from("hello world"))
        );

        // contains, starts-with, ends-with, upper-case, lower-case, matches
        let ast5 = parse_expr("{ fn:contains('hello world', 'world') }").unwrap();
        assert_eq!(
            eval_expr(&ast5, &mut ExprContext::new(None, &path, &[])).unwrap(),
            DfdlValue::Boolean(true)
        );

        let ast6 = parse_expr("{ fn:starts-with('hello world', 'hello') }").unwrap();
        assert_eq!(
            eval_expr(&ast6, &mut ExprContext::new(None, &path, &[])).unwrap(),
            DfdlValue::Boolean(true)
        );

        let ast7 = parse_expr("{ fn:ends-with('hello world', 'world') }").unwrap();
        assert_eq!(
            eval_expr(&ast7, &mut ExprContext::new(None, &path, &[])).unwrap(),
            DfdlValue::Boolean(true)
        );

        let ast8 = parse_expr("{ fn:upper-case('hello') }").unwrap();
        assert_eq!(
            eval_expr(&ast8, &mut ExprContext::new(None, &path, &[])).unwrap(),
            DfdlValue::String(alloc::string::String::from("HELLO"))
        );

        let ast9 = parse_expr("{ fn:lower-case('WORLD') }").unwrap();
        assert_eq!(
            eval_expr(&ast9, &mut ExprContext::new(None, &path, &[])).unwrap(),
            DfdlValue::String(alloc::string::String::from("world"))
        );

        let ast10 = parse_expr("{ fn:matches('foo123bar', '123') }").unwrap();
        assert_eq!(
            eval_expr(&ast10, &mut ExprContext::new(None, &path, &[]))
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
    }

    #[test]
    fn test_xpath_numeric_functions_and_edge_cases() {
        let path = InfosetPath::root();

        // fn:abs
        let ast_abs = parse_expr("{ fn:abs(-42) }").unwrap();
        assert_eq!(
            eval_expr(
                &ast_abs,
                &mut ExprContext::new(None, &path, &[])
            )
            .unwrap(),
            DfdlValue::Long(42)
        );

        // fn:ceiling (decimal literals return Decimal per XPath 2.0)
        let ast_ceil = parse_expr("{ fn:ceiling(12.34) }").unwrap();
        assert_eq!(
            eval_expr(
                &ast_ceil,
                &mut ExprContext::new(None, &path, &[])
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("13"))
        );

        // fn:floor
        let ast_floor = parse_expr("{ fn:floor(12.78) }").unwrap();
        assert_eq!(
            eval_expr(
                &ast_floor,
                &mut ExprContext::new(None, &path, &[])
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("12"))
        );

        // fn:round
        let ast_round = parse_expr("{ fn:round(12.6) }").unwrap();
        assert_eq!(
            eval_expr(
                &ast_round,
                &mut ExprContext::new(None, &path, &[])
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("13"))
        );
    }

    #[test]
    fn test_dfdl_variables_and_expression_evaluation() {
        let path = InfosetPath::root();

        let mut vmap = VariableMap::new();
        vmap.define_variable(
            QName::local("intVar"),
            crate::infoset::value::DfdlSimpleType::Int,
            Some(DfdlValue::Int(10)),
        );

        let ast = parse_expr("{ $intVar + 5 }").unwrap();

        // 1. Evaluate with default value (10 + 5 = 15)
        let mut ctx1 = ExprContext::with_variable_map(None, &path, &[], Some(&vmap));
        assert_eq!(eval_expr(&ast, &mut ctx1).unwrap(), DfdlValue::Long(15));

        // 2. Push a new variable instance with value 100 via newVariableInstance (§7.7) and re-evaluate (100 + 5 = 105)
        vmap.new_variable_instance(&QName::local("intVar"), Some(DfdlValue::Int(100)))
            .unwrap();
        let mut ctx2 = ExprContext::with_variable_map(None, &path, &[], Some(&vmap));
        assert_eq!(eval_expr(&ast, &mut ctx2).unwrap(), DfdlValue::Long(105));
    }

    #[test]
    fn test_layer_variable_uninitialized_defaults() {
        let mut vmap = VariableMap::new();
        vmap.define_variable(
            QName::local("uninitByte"),
            crate::infoset::value::DfdlSimpleType::Byte,
            None,
        );
        vmap.define_variable(
            QName::local("uninitBool"),
            crate::infoset::value::DfdlSimpleType::Boolean,
            None,
        );
        vmap.define_variable(
            QName::local("uninitString"),
            crate::infoset::value::DfdlSimpleType::String,
            None,
        );

        assert_eq!(vmap.get_variable("$uninitByte"), Some(&DfdlValue::Byte(0)));
        assert_eq!(
            vmap.get_variable("$uninitBool"),
            Some(&DfdlValue::Boolean(false))
        );
        assert_eq!(
            vmap.get_variable("$uninitString"),
            Some(&DfdlValue::String(alloc::string::String::new()))
        );
    }

    #[test]
    fn test_in_progress_infoset_active_doc() {
        use crate::infoset::{InfosetBuilder, InfosetEvent};
        let mut builder = InfosetBuilder::new();
        builder
            .push_event_with_hidden(
                InfosetEvent::StartElement {
                    name: QName::local("root"),
                    is_nil: false,
                },
                false,
            )
            .unwrap();
        builder
            .push_event_with_hidden(
                InfosetEvent::SimpleValue {
                    name: QName::local("count"),
                    value: DfdlValue::Int(42),
                },
                false,
            )
            .unwrap();

        let active_doc = builder.try_active_doc().unwrap();
        let path = InfosetPath::parse("/root/count");
        let elem = active_doc.find_element(&path);
        assert!(elem.is_some());
        if let Some(e) = elem {
            assert_eq!(
                e.state,
                crate::infoset::ElementState::Value(DfdlValue::Int(42))
            );
        }
    }

    #[test]
    fn test_dfdl_functions_and_constructors() {
        let path = InfosetPath::root();

        // checkConstraints
        let ast1 = parse_expr("{ dfdl:checkConstraints(.) }").unwrap();
        assert_eq!(
            eval_expr(&ast1, &mut ExprContext::new(None, &path, &[])).unwrap(),
            DfdlValue::Boolean(true)
        );

        // type constructors: double, int, float, string
        let ast_dbl = parse_expr("{ xs:double('123.456') }").unwrap();
        assert_eq!(
            eval_expr(
                &ast_dbl,
                &mut ExprContext::new(None, &path, &[])
            )
            .unwrap(),
            DfdlValue::Double(123.456)
        );

        let ast_int = parse_expr("{ xs:int('123') }").unwrap();
        assert_eq!(
            eval_expr(
                &ast_int,
                &mut ExprContext::new(None, &path, &[])
            )
            .unwrap(),
            DfdlValue::Int(123)
        );

        let ast_flt = parse_expr("{ xs:float('2.5') }").unwrap();
        assert_eq!(
            eval_expr(
                &ast_flt,
                &mut ExprContext::new(None, &path, &[])
            )
            .unwrap(),
            DfdlValue::Float(2.5)
        );

        let ast_str = parse_expr("{ xs:string(999) }").unwrap();
        assert_eq!(
            eval_expr(
                &ast_str,
                &mut ExprContext::new(None, &path, &[])
            )
            .unwrap(),
            DfdlValue::String(alloc::string::String::from("999"))
        );

        // fn:compare
        let ast_cmp1 = parse_expr("{ fn:compare('abc', 'def') }").unwrap();
        assert_eq!(
            eval_expr(
                &ast_cmp1,
                &mut ExprContext::new(None, &path, &[])
            )
            .unwrap(),
            DfdlValue::Int(-1)
        );

        let ast_cmp2 = parse_expr("{ fn:compare('xyz', 'xyz') }").unwrap();
        assert_eq!(
            eval_expr(
                &ast_cmp2,
                &mut ExprContext::new(None, &path, &[])
            )
            .unwrap(),
            DfdlValue::Int(0)
        );

        // fn:true / fn:false
        let ast_t = parse_expr("{ fn:true() }").unwrap();
        assert_eq!(
            eval_expr(&ast_t, &mut ExprContext::new(None, &path, &[])).unwrap(),
            DfdlValue::Boolean(true)
        );

        // dfdlx:lookAhead / dfdlx:currentPosition
        let ast_la = parse_expr("{ dfdlx:lookAhead(0, 8) }").unwrap();
        assert_eq!(
            eval_expr(
                &ast_la,
                &mut ExprContext::new(None, &path, &[])
            )
            .unwrap(),
            DfdlValue::Long(0)
        );

        // $dfdl:encoding standard variable
        let ast_enc = parse_expr("{ $dfdl:encoding }").unwrap();
        assert_eq!(
            eval_expr(
                &ast_enc,
                &mut ExprContext::new(None, &path, &[])
            )
            .unwrap(),
            DfdlValue::String(alloc::string::String::from("UTF-8"))
        );

        // dfdl:occursIndex with dynamic occurs_index context
        let ast_occ = parse_expr("{ dfdl:occursIndex() }").unwrap();
        assert_eq!(
            eval_expr(
                &ast_occ,
                &mut ExprContext::new(None, &path, &[]).with_occurs_index(3)
            )
            .unwrap(),
            DfdlValue::Long(3)
        );

        // Wildcard step parsing (* step) must be rejected per DFDL §23
        let res_wild = parse_expr("{ /ex:e1/ex:nest/* }");
        assert!(res_wild.is_err());
        assert_eq!(res_wild.unwrap_err().kind, DFDLErrorKind::SchemaDefinition);

        // Predicate path parsing (password[1])
        let ast_pred = parse_expr("{ /e2/password[1] }").unwrap();
        assert!(matches!(ast_pred, ExprAst::Path(_)));
    }

    #[test]
    fn test_general_comparison_operators_rejected() {
        let general_ops = ["=", "!=", "<", "<=", ">", ">="];
        for op in general_ops {
            let expr_str = alloc::format!("{{ $x {} $y }}", op);
            let res = parse_expr(&expr_str);
            assert!(res.is_err(), "Expected error for general operator {}", op);
            let err = res.unwrap_err();
            assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
            let err_msg = err.to_string();
            assert!(
                err_msg.contains("Schema Definition Error"),
                "Message must state Schema Definition Error: {}",
                err_msg
            );
            assert!(
                err_msg.contains("Unsupported operation"),
                "Message must mention Unsupported operation: {}",
                err_msg
            );
        }
    }

    #[test]
    fn test_validate_expression_namespaces() {
        let namespaces = alloc::vec![
            (alloc::string::String::from("ex"), alloc::string::String::from("http://example.com")),
            (alloc::string::String::from("dfdl"), alloc::string::String::from("http://www.ogf.org/dfdl/dfdl-1.0/")),
        ];

        // Valid expressions using declared prefixes
        assert!(validate_expression_namespaces("{ /ex:root/ex:child }", &namespaces).is_ok());
        assert!(validate_expression_namespaces("{ dfdl:occursIndex() }", &namespaces).is_ok());
        assert!(validate_expression_namespaces("{ 1 + 2 }", &namespaces).is_ok());

        // Undeclared prefix in path step
        let err_path = validate_expression_namespaces("{ parent::ez:ivc_09/ex:num1 }", &namespaces).unwrap_err();
        assert_eq!(err_path.kind, DFDLErrorKind::SchemaDefinition);
        let msg_path = err_path.to_string();
        assert!(msg_path.contains("ez"));
        assert!(msg_path.contains("prefix"));
        assert!(msg_path.contains("no corresponding namespace"));

        // Undeclared prefix in function call
        let err_fn = validate_expression_namespaces("{ fn:abs(-9) }", &namespaces).unwrap_err();
        assert_eq!(err_fn.kind, DFDLErrorKind::SchemaDefinition);
        let msg_fn = err_fn.to_string();
        assert!(msg_fn.contains("fn"));
        assert!(msg_fn.contains("fn:abs"));

        // Undeclared prefix in variable
        let err_var = validate_expression_namespaces("{ $undeclared:myVar }", &namespaces).unwrap_err();
        assert_eq!(err_var.kind, DFDLErrorKind::SchemaDefinition);
        assert!(err_var.to_string().contains("undeclared"));
    }

    #[test]
    fn test_parse_discriminator_chained_and_ast() {
        let expr = "{ ms:WordFormat_1550-001 eq 0 and ms:LabelJSeries_270-004 eq 12 and ms:SublabelJSeries_271-005 eq 7 }";
        let res = parse_expr(expr);
        assert!(res.is_ok(), "failed to parse discriminator: {:?}", res);
        // Verify AST structure is:
        // Binary { op: And, left: Binary { op: And, left: Eq, right: Eq }, right: Eq }
        if let Ok(ast) = res {
            assert!(
                matches!(
                    ast,
                    ExprAst::Binary {
                        op: BinaryOp::And,
                        ..
                    }
                ),
                "Expected outer And, got {:?}",
                ast
            );
            if let ExprAst::Binary { op: BinaryOp::And, left, right } = ast {
                assert!(matches!(*right, ExprAst::Binary { op: BinaryOp::Eq, .. }), "Expected right to be Eq, got {:?}", right);
                assert!(
                    matches!(
                        *left,
                        ExprAst::Binary {
                            op: BinaryOp::And,
                            ..
                        }
                    ),
                    "Expected left to be And, got {:?}",
                    left
                );
                if let ExprAst::Binary { op: BinaryOp::And, left: ll, right: lr } = *left {
                    assert!(matches!(*ll, ExprAst::Binary { op: BinaryOp::Eq, .. }));
                    assert!(matches!(*lr, ExprAst::Binary { op: BinaryOp::Eq, .. }));
                }
            }
        }
    }

    #[test]
    fn test_is_expression_and_eval_property_or_literal() {
        assert!(is_expression("{ 1 + 2 }"));
        assert!(is_expression("{'hello'}"));
        assert!(!is_expression("hello"));
        assert!(!is_expression("{{escaped}}"));
        assert!(!is_expression("{ unclosed"));
        assert!(!is_expression("unopened }"));

        let path = crate::types::InfosetPath::root();
        let mut ctx = ExprContext::new(None, &path, &[]);

        // Literal string
        assert_eq!(eval_property_or_literal("Literal message", &mut ctx), "Literal message");
        // Escaped brace
        assert_eq!(eval_property_or_literal("{{escaped}}", &mut ctx), "{escaped}}");
        // Evaluated expression
        assert_eq!(eval_property_or_literal("{ 10 + 20 }", &mut ctx), "30");
        // Expression evaluation error fallback
        assert_eq!(eval_property_or_literal("{ 1 div 0 }", &mut ctx), "{ 1 div 0 }");
        // Expression syntax error fallback
        assert_eq!(eval_property_or_literal("{ invalid +++ syntax }", &mut ctx), "{ invalid +++ syntax }");
    }

    #[test]
    fn test_p2_strict_property_resolution_and_alignment_implicit() {
        // Default documentFinalTerminatorCanBeMissing is false per DFDL §12.2.
        let default_props = PropertyStore::new().to_resolved_properties(None);
        assert!(default_props.is_ok());
        if let Ok(p) = default_props {
            assert!(!p.document_final_terminator_can_be_missing);
        }

        // Reject invalid property values (no silent fallbacks).
        let invalid_cases: &[(&str, &str)] = &[
            ("lengthKind", "expression"),
            ("lengthUnits", "nibbles"),
            ("choiceLengthKind", "fixed"),
            ("choiceLength", "abc"),
            ("encodingErrorPolicy", "ignore"),
            ("ignoreCase", "maybe"),
            ("alignment", "0"),
            ("alignment", "bogus"),
            ("documentFinalTerminatorCanBeMissing", "always"),
            ("truncateSpecifiedLengthString", "maybe"),
            ("textBidi", "rtl"),
            ("textBidi", "yes"),
            ("floating", "yes"),
            ("floating", "maybe"),
            ("decimalSigned", "maybe"),
        ];
        for &(k, v) in invalid_cases {
            let mut ps = PropertyStore::new();
            let _ = ps.set_property(k, v);
            let res = ps.to_resolved_properties(None);
            assert!(
                matches!(res, Err(ref e) if e.kind == crate::error::DFDLErrorKind::SchemaDefinition),
                "expected SDE for {}={}",
                k,
                v
            );
        }

        // Escape scheme validation: invalid escapeKind / generateEscapeBlock and missing delimiters.
        for &(ek, extra_k, extra_v) in &[
            ("unknown", "", ""),
            ("escapeCharacter", "", ""),
            ("escapeBlock", "escapeBlockStart", "["),
        ] {
            let mut ps = PropertyStore::new();
            let _ = ps.set_property("escapeKind", ek);
            if !extra_k.is_empty() {
                let _ = ps.set_property(extra_k, extra_v);
            }
            assert!(
                ps.to_resolved_properties(None).is_err(),
                "expected SDE for escapeKind={}",
                ek
            );
        }
        let mut bad_gen = PropertyStore::new();
        let _ = bad_gen.set_property("escapeKind", "escapeBlock");
        let _ = bad_gen.set_property("escapeBlockStart", "(");
        let _ = bad_gen.set_property("escapeBlockEnd", ")");
        let _ = bad_gen.set_property("generateEscapeBlock", "never");
        assert!(bad_gen.to_resolved_properties(None).is_err());

        // Encoding-aware alignment="implicit" in bits (7-bit packed -> 1 bit, UTF-16 -> 8 bits per Table 14).
        let mut packed7 = PropertyStore::new();
        let _ = packed7.set_property("representation", "text");
        let _ = packed7.set_property("encoding", "X-DFDL-US-ASCII-7-BIT-PACKED");
        let _ = packed7.set_property("alignmentUnits", "bits");
        let _ = packed7.set_property("alignment", "implicit");
        if let Ok(r) = packed7.to_resolved_properties(None) {
            assert_eq!(r.alignment, 1);
        } else {
            panic!("expected 7-bit packed alignment='implicit' to resolve");
        }

        let mut utf16 = PropertyStore::new();
        let _ = utf16.set_property("representation", "text");
        let _ = utf16.set_property("encoding", "UTF-16BE");
        let _ = utf16.set_property("alignmentUnits", "bits");
        let _ = utf16.set_property("alignment", "implicit");
        if let Ok(r) = utf16.to_resolved_properties(None) {
            assert_eq!(r.alignment, 8);
        } else {
            panic!("expected UTF-16 alignment='implicit' to resolve");
        }
    }

    #[test]
    fn test_p2_variable_name_direction_and_value_length_utf16_fixed() {
        use crate::expr::variables::{VariableDirection, VariableMap};

        // Variables with parseOnly/unparseOnly substrings follow declared direction, not name substrings.
        let mut vm = VariableMap::new();
        let qn = crate::types::QName::local("myParseOnlyHelper");
        vm.define_variable_with_direction(
            qn.clone(),
            crate::infoset::value::DfdlSimpleType::String,
            Some(DfdlValue::String(alloc::string::String::from("ok"))),
            VariableDirection::Both,
        );
        assert_eq!(
            vm.get_variable_validated_qname(&qn, true).ok(),
            Some(DfdlValue::String(alloc::string::String::from("ok")))
        );
        assert_eq!(
            vm.get_variable_validated_qname(&qn, false).ok(),
            Some(DfdlValue::String(alloc::string::String::from("ok")))
        );

        // dfdl:valueLength(..., 'characters') on UTF-16 fixed counts UTF-16 code units (surrogate pair = 2).
        let mut props = crate::schema::ir::ResolvedProperties {
            encoding: crate::encoding::EncodingKind::Utf16Be,
            encoding_unit_bits: 16,
            ..Default::default()
        };
        props.ext_mut().utf16_width = crate::schema::ir::Utf16Width::Fixed;
        let mut sb = crate::schema::builder::SchemaBuilder::new();
        let txt_id = sb
            .add_term_with_props(
                crate::types::QName::local("txt"),
                crate::schema::ir::TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("txt"),
                    type_ir: crate::schema::ir::CompiledType::Simple(
                        crate::infoset::value::DfdlSimpleType::String,
                    ),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .ok();
        let Some(txt_id) = txt_id else {
            panic!("failed to add txt term");
        };
        let Ok(seq_id) = sb.add_term(
            crate::types::QName::local("seq"),
            crate::schema::ir::TermKind::Sequence(crate::schema::ir::CompiledSequence {
                members: alloc::vec![txt_id],
            }),
        ) else {
            panic!("failed to add seq");
        };
        let Ok(root_id) = sb.add_term(
            crate::types::QName::local("root"),
            crate::schema::ir::TermKind::Element(crate::schema::ir::CompiledElement {
                name: crate::types::QName::local("root"),
                type_ir: crate::schema::ir::CompiledType::Complex(seq_id),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        ) else {
            panic!("failed to add root");
        };
        sb.set_root(root_id);
        let Ok(schema) = sb.build_semantic() else {
            panic!("failed to build schema");
        };

        let mut root_el = crate::infoset::tree::InfosetElement::complex(crate::types::QName::local("root"));
        let _ = root_el.try_add_child(crate::infoset::tree::InfosetNode::Element(
            crate::infoset::tree::InfosetElement::simple(
                crate::types::QName::local("txt"),
                crate::infoset::state::ElementState::Value(DfdlValue::String(
                    alloc::string::String::from("😀"),
                )),
            ),
        ));
        let doc = crate::infoset::InfosetDocument::with_root(root_el);
        let path = crate::types::InfosetPath::root();
        let mut ctx = ExprContext::new(Some(&doc), &path, &[]).with_schema(&schema);
        let Ok(ast) = parse_expr("{ dfdl:valueLength(/root/txt, 'characters') }") else {
            panic!("parse_expr failed");
        };
        assert_eq!(eval_expr(&ast, &mut ctx).ok(), Some(DfdlValue::Long(2)));
    }

    #[test]
    fn test_property_syntax_parse_all_variants() {
        // Plain literals
        assert_eq!(PropertySyntax::parse(""), PropertySyntax::Literal(""));
        assert_eq!(PropertySyntax::parse("foo"), PropertySyntax::Literal("foo"));
        assert_eq!(
            PropertySyntax::parse("  spaced  "),
            PropertySyntax::Literal("  spaced  ")
        );
        assert_eq!(
            PropertySyntax::parse("a{{b"),
            PropertySyntax::Literal("a{{b")
        );
        assert_eq!(
            PropertySyntax::parse("foo}"),
            PropertySyntax::Literal("foo}")
        );

        // Leading `{{` escapes (zero-copy)
        assert_eq!(PropertySyntax::parse("{{"), PropertySyntax::Literal("{"));
        assert_eq!(PropertySyntax::parse("{{}"), PropertySyntax::Literal("{}"));
        assert_eq!(
            PropertySyntax::parse("{{escaped}}"),
            PropertySyntax::Literal("{escaped}}")
        );
        assert_eq!(
            PropertySyntax::parse("{{ {{ ["),
            PropertySyntax::Literal("{ {{ [")
        );
        assert_eq!(PropertySyntax::parse("{{ "), PropertySyntax::Literal("{ "));
        assert_eq!(
            PropertySyntax::parse("  {{abc"),
            PropertySyntax::Literal("{abc")
        );
        assert!(PropertySyntax::parse("{{abc").is_literal());
        assert_eq!(PropertySyntax::parse("{{abc").as_literal(), Some("{abc"));
        assert_eq!(PropertySyntax::parse("{{abc").as_expression(), None);

        // Well-formed expressions
        assert_eq!(
            PropertySyntax::parse("{ $x + 1 }"),
            PropertySyntax::Expression("$x + 1")
        );
        assert_eq!(
            PropertySyntax::parse("  { 42 }  "),
            PropertySyntax::Expression("42")
        );
        assert_eq!(PropertySyntax::parse("{}"), PropertySyntax::Expression(""));
        assert!(PropertySyntax::parse("{ 42 }").is_expression());
        assert_eq!(PropertySyntax::parse("{ 42 }").as_expression(), Some("42"));
        assert_eq!(PropertySyntax::parse("{ 42 }").as_literal(), None);

        // Unterminated expressions
        assert_eq!(
            PropertySyntax::parse("{"),
            PropertySyntax::UnterminatedExpression("{")
        );
        assert_eq!(
            PropertySyntax::parse("{ $x + 1"),
            PropertySyntax::UnterminatedExpression("{ $x + 1")
        );
        assert_eq!(
            PropertySyntax::parse("  { $x } extra  "),
            PropertySyntax::UnterminatedExpression("{ $x } extra")
        );
        assert!(!PropertySyntax::parse("{").is_literal());
        assert!(!PropertySyntax::parse("{").is_expression());
        let err = PropertySyntax::unterminated_error("{ $x");
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    }

    #[test]
    fn test_wave_pu29_predicate_namespace_validation() {
        let ns = alloc::vec![(String::from("ex"), String::from("http://example.com"))];
        let err = validate_expression_namespaces(
            "{ /ex:root/ex:arr[$undeclared:idx] }",
            &ns,
        )
        .unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);

        let ns_both = alloc::vec![
            (String::from("ex"), String::from("http://example.com")),
            (String::from("p"), String::from("http://p.example.com")),
        ];
        assert!(validate_expression_namespaces("{ /ex:root/ex:arr[$p:idx] }", &ns_both).is_ok());
    }

    #[test]
    fn test_unicode_xml_ncname_in_expressions() {
        // Valid Unicode XML 1.0 NCNames in paths, variables, and function arguments
        for valid_expr in [
            "{ ../température }",
            "{ ../量 }",
            "{ $préfixe:élément }",
            "{ fn:string-length(../donnée) }",
            // Keyword-prefixed Unicode identifiers must parse as paths, not keywords/operators
            "{ ../ifé }",
            "{ ../or量 }",
            "{ ../divé }",
            "{ ../then_α }",
            "{ ../eq·1 }",
        ] {
            let parsed = parse_expr(valid_expr);
            assert!(
                parsed.is_ok(),
                "expected valid Unicode XML QName expression to parse: {valid_expr}, got {:?}",
                parsed.err()
            );
        }

        // Verify keyword-prefixed Unicode identifiers actually produce Path ASTs
        assert!(matches!(parse_expr("../ifé"), Ok(ExprAst::Path(_))));
        assert!(matches!(parse_expr("../or量"), Ok(ExprAst::Path(_))));
        assert!(matches!(parse_expr("../divé"), Ok(ExprAst::Path(_))));

        // Invalid XML NameStartChar characters must still be rejected
        for invalid_expr in [
            "{ ../0foo }",
            "{ ../-foo }",
            "{ ../×bar }", // U+00D7 multiplication sign (excluded in XML NameStartChar)
            "{ ../÷bar }", // U+00F7 division sign (excluded in XML NameStartChar)
            "{ ../·bar }", // U+00B7 middle dot (valid NameChar, invalid NameStartChar)
        ] {
            assert!(
                parse_expr(invalid_expr).is_err(),
                "expected invalid XML NCName expression to fail: {invalid_expr}"
            );
        }
    }
