//! Unit tests for the DFDL 1.0 expression parser, evaluator, property store, and namespace checker.
//!
//! Covers end-to-end parsing via `parse_expr`, AST node construction (`ExprAst`, `BinaryOp`),
//! expression evaluation via `eval_expr`, `PropertySyntax` zero-copy classification,
//! `PropertyStore` inheritance and strict property validation, `VariableMap` scoping and
//! directional access rules, `validate_expression_namespaces` prefix binding checks, and
//! XML 1.0 `NCName` / `QName` rules in path and variable expressions.
//!
//! # Architecture Role
//!
//! Exercises the public surface of `dfdl_core::expr` against realistic `InfosetBuilder`,
//! `InfosetDocument`, `ExprContext`, and `SchemaBuilder` fixtures without touching I/O
//! streams directly (using lookahead callbacks where bit-level inspection is tested).
//!
//! # Key Invariants Tested
//!
//! - `{ expr }` delimiters versus `{{` escaped literal braces (`PropertySyntax`, `is_expression`).
//! - Strict XPath 2.0 / DFDL typing: arithmetic rejects string operands, general comparisons
//!   (`=`, `!=`, `<`, `<=`, `>`, `>=`) raise Schema Definition Errors, and excluded functions
//!   such as `fn:matches` are rejected.
//! - Relative and predicate path navigation (`..`, `[1]`, dots in XML `NCName`s, Unicode `NCName`s)
//!   against both finalized `InfosetDocument`s and in-progress `InfosetBuilder::try_active_doc`.
//! - Encoding-aware `alignment="implicit"` resolution and UTF-16 `dfdl:valueLength` counting.
//!
//! # Test Coverage Matrix
//!
//! - **Pest Grammar & AST**: literals/escaping, relational/logical precedence, function calls,
//!   chained `and` discriminators, dotted/hyphenated `NCName`s, Unicode `NCName`s, and wildcard
//!   or general-comparison rejection.
//! - **Path & Infoset Evaluation**: absolute paths (`/root/len`), relative sibling walks
//!   (`../header/message_size`), 1-based predicates (`E1Word[1]`), and active-doc queries
//!   before `EndDocument`.
//! - **Functions & UDFs**: XPath string/numeric functions, XSD type constructors, DFDL
//!   `valueLength`/`contentLength`/`checkConstraints`/`occursIndex`, `dfdlx:` bitwise and
//!   `lookAhead` extensions, and Java/Scala test UDFs.
//! - **Variables & Properties**: `VariableMap` default/instance scoping, `VariableDirection`,
//!   `PropertyStore` inheritance, strict enum/boolean/escape-scheme checks, `PropertySyntax`,
//!   and `validate_expression_namespaces`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (Namespaces)
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (String literals and `{{` escaping)
//! - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (DFDL expressions delimited by `{ ... }`)
//! - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (Variables and `newVariableInstance`)
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (`documentFinalTerminatorCanBeMissing` and alignment)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (Expression Language)
//! - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Path expressions and variables)
//! - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (Standard DFDL functions)
//! - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (Expression language grammar and XPath 2.0 subset)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/)
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)

#![allow(clippy::unwrap_used, clippy::panic)]
extern crate alloc;
use dfdl_hir::properties::PropertyStore;
    use dfdl_core::expr::*;
use dfdl_expression::*;
    use alloc::string::{String, ToString};
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_core::infoset::events::{InfosetEvent, InfosetEventSink};
    use dfdl_core::infoset::tree::InfosetBuilder;
    use dfdl_core::infoset::value::DfdlValue;
    use dfdl_core::types::{InfosetPath, QName};

    /// Verifies Pest parsing of integer arithmetic and XPath/DFDL string literal escaping.
    ///
    /// Checks that integer literals parse as `DfdlValue::Long`, doubled single/double quotes
    /// (`''` and `""`) unescape to single quotes/double quotes per XPath 2.0 string rules,
    /// and backslashes inside string literals are preserved verbatim (not C-style escapes).
    ///
    /// # Assertions
    ///
    /// - `{ 123 + 456 }` -> `ExprAst::Binary { op: BinaryOp::Add, left: Long(123), right: Long(456) }`
    /// - `{ 'don''t' }` -> `DfdlValue::String("don't")`
    /// - `{ "a""b" }` -> `DfdlValue::String("a\"b")`
    /// - `{ 'C:\path\' }` -> `DfdlValue::String("C:\\path\\")`
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_pest_expression_parsing_literals() {
        // Act & Assert: binary integer addition produces Long literal AST leaves.
        let ast = parse_expr("{ 123 + 456 }").unwrap();
        assert_eq!(
            ast,
            ExprAst::Binary {
                op: BinaryOp::Add,
                left: alloc::boxed::Box::new(ExprAst::Literal(DfdlValue::Long(123))),
                right: alloc::boxed::Box::new(ExprAst::Literal(DfdlValue::Long(456))),
            }
        );
        // Assert: doubled single-quote escapes inside `'...'` produce a literal `'`.
        assert_eq!(
            parse_expr("{ 'don''t' }").unwrap(),
            ExprAst::Literal(DfdlValue::String("don't".into()))
        );
        // Assert: doubled double-quote escapes inside `"..."` produce a literal `"`.
        assert_eq!(
            parse_expr(r#"{ "a""b" }"#).unwrap(),
            ExprAst::Literal(DfdlValue::String("a\"b".into()))
        );
        // Assert: backslashes are literal characters in XPath 2.0 / DFDL string literals.
        assert_eq!(
            parse_expr(r"{ 'C:\path\' }").unwrap(),
            ExprAst::Literal(DfdlValue::String(r"C:\path\".into()))
        );
    }

    /// Verifies Pest parsing of parenthesized XPath value comparisons combined with `and`.
    ///
    /// Confirms that `ge` (`BinaryOp::Ge`) and `lt` (`BinaryOp::Lt`) subexpressions bind
    /// properly under a top-level `BinaryOp::And` AST node.
    ///
    /// # Assertions
    ///
    /// - Outer AST node is `ExprAst::Binary { op: BinaryOp::And, .. }`.
    /// - Left child is `BinaryOp::Ge` and right child is `BinaryOp::Lt`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_pest_expression_parsing_relational_and_logic() {
        // Act: parse parenthesized relational comparisons joined by `and`.
        let ast = parse_expr("{ ($x ge 10) and ($y lt 20) }").unwrap();
        // Assert: top-level operator is `And` with `Ge` on left and `Lt` on right.
        match ast {
            ExprAst::Binary {
                op: BinaryOp::And,
                left,
                right,
            } => {
                // Left operand must be `$x ge 10`.
                assert!(matches!(
                    *left,
                    ExprAst::Binary {
                        op: BinaryOp::Ge,
                        ..
                    }
                ));
                // Right operand must be `$y lt 20`.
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

    /// Verifies Pest parsing of a namespaced function call (`fn:concat`) with mixed arguments.
    ///
    /// Ensures the resulting `ExprAst::FnCall` captures the `QName` local name (`"concat"`)
    /// and preserves the exact argument count (string literal plus variable reference).
    ///
    /// # Assertions
    ///
    /// - `name.local_name == "concat"`
    /// - `args.len() == 2`
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_pest_expression_parsing_function_calls() {
        // Act: parse a prefixed XPath function call with a literal and a variable argument.
        let ast = parse_expr("{ fn:concat('hello ', $name) }").unwrap();
        // Assert: AST is `FnCall` with local name `"concat"` and 2 argument expressions.
        match ast {
            ExprAst::FnCall { name, args } => {
                // Local name strips the `fn:` namespace prefix.
                assert_eq!(name.local_name, "concat");
                // Arguments are `'hello '` and `$name`.
                assert_eq!(args.len(), 2);
            }
            _ => panic!("Expected FnCall AST node"),
        }
    }

    /// Verifies parsing and live evaluation of relative paths with 1-based array predicates.
    ///
    /// Parses `../../E1Word[1]/contents eq "a"`, checks the parsed `InfosetPath` segment list,
    /// constructs an in-progress infoset via `InfosetBuilder` containing two `E1Word` siblings
    /// (`"a"` and `"b"`) and a nested `C3Word/A` cursor position, and verifies that evaluating
    /// against `try_active_doc` selects the first `E1Word` (`[1]`) rather than the second.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
    #[test]
    fn test_pest_path_with_predicate() {
        // Act: parse relative path with parent steps (`..`) and 1-based predicate (`E1Word[1]`).
        let ast = parse_expr(r#"{ ../../E1Word[1]/contents eq "a" }"#).unwrap();
        // Assert: left operand preserves the four path segments in order.
        match ast {
            ExprAst::Binary { ref left, .. } => {
                if let ExprAst::Path(ref p) = **left {
                    // Predicate `[1]` stays attached to its step segment `"E1Word[1]"`.
                    assert_eq!(&p.segments()[..], &["..", "..", "E1Word[1]", "contents"]);
                } else {
                    panic!("Expected Path, got {:?}", left);
                }
            }
            _ => panic!("Expected Binary AST node"),
        }

        // Arrange: build an open infoset tree `/msgA/{E1Word("a"), E1Word("b"), C3Word/A}`.
        let mut builder = InfosetBuilder::new();
        // Open root container `msgA` (non-hidden layer).
        builder
            .push_event_with_hidden(
                InfosetEvent::StartElement {
                    name: QName::local("msgA"),
                    is_nil: false,
                },
                false,
            )
            .unwrap();

        // First `E1Word` occurrence (1-based index 1) with `contents = "a"`.
        builder
            .push_event_with_hidden(
                InfosetEvent::StartElement {
                    name: QName::local("E1Word"),
                    is_nil: false,
                },
                false,
            )
            .unwrap();
        // Push leaf `contents` value `"a"` under `E1Word[1]`.
        builder
            .push_event_with_hidden(
                InfosetEvent::SimpleValue {
                    name: QName::local("contents"),
                    value: DfdlValue::String(alloc::string::String::from("a")),
                },
                false,
            )
            .unwrap();
        // Close first `E1Word`.
        builder
            .push_event_with_hidden(
                InfosetEvent::EndElement {
                    name: QName::local("E1Word"),
                },
                false,
            )
            .unwrap();

        // Second `E1Word` occurrence (1-based index 2) with `contents = "b"`.
        builder
            .push_event_with_hidden(
                InfosetEvent::StartElement {
                    name: QName::local("E1Word"),
                    is_nil: false,
                },
                false,
            )
            .unwrap();
        // Push leaf `contents` value `"b"` under `E1Word[2]`; predicate `[1]` must ignore this.
        builder
            .push_event_with_hidden(
                InfosetEvent::SimpleValue {
                    name: QName::local("contents"),
                    value: DfdlValue::String(alloc::string::String::from("b")),
                },
                false,
            )
            .unwrap();
        // Close second `E1Word`.
        builder
            .push_event_with_hidden(
                InfosetEvent::EndElement {
                    name: QName::local("E1Word"),
                },
                false,
            )
            .unwrap();

        // Leave `C3Word/A` open so `try_current_path()` is `/msgA/C3Word/A` (two levels below `msgA`).
        builder
            .push_event_with_hidden(
                InfosetEvent::StartElement {
                    name: QName::local("C3Word"),
                    is_nil: false,
                },
                false,
            )
            .unwrap();
        // Open child `A` so `..` x2 lands back at `/msgA`.
        builder
            .push_event_with_hidden(
                InfosetEvent::StartElement {
                    name: QName::local("A"),
                    is_nil: false,
                },
                false,
            )
            .unwrap();

        // Act: evaluate the expression against the active in-progress document and current path.
        let doc = builder.try_active_doc().unwrap();
        let curr_path = builder.try_current_path().unwrap();
        let mut ctx = ExprContext::new(Some(&doc), &curr_path, &[]);

        // Assert: `../../E1Word[1]/contents` resolves to `"a"`, making the equality `true`.
        let res = eval_expr(&ast, &mut ctx);
        assert_eq!(res.unwrap(), DfdlValue::Boolean(true));
    }

    /// Verifies that XML `NCName` local names containing `.` and `-` parse inside prefixed paths.
    ///
    /// Military/tactical DFDL schemas (e.g., STANAG 5516 / Link 16) commonly embed dots and
    /// hyphens inside element names such as `ms:Word_J2.0I` and `ms:OriginatorEnvironment_275-001`.
    /// Confirms the dot is retained within the single path segment rather than misparsed as a
    /// context-item `.` step.
    ///
    /// # Normative References
    ///
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (`NameChar` includes `.` and `-`)
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
    #[test]
    fn test_pest_path_with_dots_in_qname() {
        // Valid XML NCNames can contain dots, e.g. STANAG 5516 / Link 16 Word_J2.0I.
        let expr_str = "{ ../ms:Word_J2.0I/ms:OriginatorEnvironment_275-001 eq 0 }";
        // Act: parse the comparison expression containing dotted and hyphenated QNames.
        let res = parse_expr(expr_str);
        // Assert: parsing succeeds and preserves exact prefixed segment boundaries.
        assert!(res.is_ok(), "parse expression with dot in QName local name: {:?}", res);
        if let Ok(ast) = res {
            match ast {
                ExprAst::Binary { op, ref left, ref right } => {
                    // Operator must be XPath value equality `eq`.
                    assert_eq!(op, BinaryOp::Eq);
                    assert!(matches!(&**left, ExprAst::Path(_)), "Expected Path on left side of comparison, got {:?}", left);
                    if let ExprAst::Path(ref p) = **left {
                        // Dot in `Word_J2.0I` and hyphen in `275-001` remain part of each segment.
                        assert_eq!(
                            &p.segments()[..],
                            &["..", "ms:Word_J2.0I", "ms:OriginatorEnvironment_275-001"]
                        );
                    }
                    // Right operand parses as integer literal `0` (`DfdlValue::Long`).
                    assert_eq!(**right, ExprAst::Literal(DfdlValue::Long(0)));
                }
                other => assert!(matches!(other, ExprAst::Binary { .. }), "Expected Binary AST node, got {:?}", other),
            }
        }
    }

    /// Verifies arithmetic evaluation with bound slice variables and operator precedence.
    ///
    /// Evaluates `{ $a + ($b * 2) }` with `$a = 10` and `$b = 5` passed via the slice-backed
    /// variable bindings of `ExprContext::new`, expecting `DfdlValue::Long(20)`.
    ///
    /// # Preconditions
    ///
    /// - No `InfosetDocument` is attached (`None`); all values resolve from `&vars`.
    /// - Operator `*` binds tighter than `+` per XPath 2.0 precedence.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    #[test]
    fn test_expression_evaluation() {
        // Arrange: parse arithmetic expression and bind `a` and `b` in context.
        let ast = parse_expr("{ $a + ($b * 2) }").unwrap();
        let path = InfosetPath::root();
        let vars = [("a", DfdlValue::Long(10)), ("b", DfdlValue::Long(5))];

        // Act: evaluate against root path without an infoset document.
        let mut ctx = ExprContext::new(None, &path, &vars);
        let res = eval_expr(&ast, &mut ctx).unwrap();
        // Assert: `10 + (5 * 2)` evaluates to `Long(20)`.
        assert_eq!(res, DfdlValue::Long(20));
    }

    /// Verifies XPath boolean negation (`fn:not`) over boolean literals and comparisons.
    ///
    /// Checks both `fn:not(fn:true())` (yielding `false`) and `fn:not(1 eq 2)` (yielding `true`).
    ///
    /// # Assertions
    ///
    /// - `fn:not(fn:true())` -> `DfdlValue::Boolean(false)`
    /// - `fn:not(1 eq 2)` -> `DfdlValue::Boolean(true)`
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_expression_fn_not() {
        // Arrange: parse direct boolean negation and negated equality expression.
        let ast1 = parse_expr("{ fn:not(fn:true()) }").unwrap();
        let ast2 = parse_expr("{ fn:not(1 eq 2) }").unwrap();
        let path = InfosetPath::root();

        // Act & Assert: `not(true)` -> `false`.
        let mut ctx1 = ExprContext::new(None, &path, &[]);
        assert_eq!(
            eval_expr(&ast1, &mut ctx1).unwrap(),
            DfdlValue::Boolean(false)
        );

        // Act & Assert: `not(1 eq 2)` -> `true`.
        let mut ctx2 = ExprContext::new(None, &path, &[]);
        assert_eq!(
            eval_expr(&ast2, &mut ctx2).unwrap(),
            DfdlValue::Boolean(true)
        );
    }

    /// Verifies Daffodil `dfdlx:` bitwise extension functions and registered test UDFs.
    ///
    /// Tests `dfdlx:bitAnd`, `dfdlx:bitOr`, and `dfdlx:bitXor` on integer operands `(12, 10)`
    /// alongside namespace-resolved Java/Scala test UDFs (`str:replace` under
    /// `urn:example:com:javaudfs:stringfunctions` and `sgiu:addBoxed` under
    /// `http://example.com/scala/iudfs`).
    ///
    /// # Preconditions
    ///
    /// - Prefix mappings `sgiu` and `str` are supplied to `ExprContext::with_namespaces`.
    /// - Default global function registry exposes the built-in test UDF providers.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
    #[test]
    fn test_expression_udfs_and_bitwise_functions() {
        // Arrange: parse UDF and `dfdlx:` bitwise expressions.
        let ast_replace = parse_expr("{ str:replace('Hello World', 'World', 'DFDL') }").unwrap();
        let ast_bitand = parse_expr("{ dfdlx:bitAnd(12, 10) }").unwrap();
        let ast_bitor = parse_expr("{ dfdlx:bitOr(12, 10) }").unwrap();
        let ast_bitxor = parse_expr("{ dfdlx:bitXor(12, 10) }").unwrap();
        let ast_add = parse_expr("{ sgiu:addBoxed(31, 11) }").unwrap();

        // Bind custom UDF prefixes in `ExprContext::with_namespaces`.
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
        let mut reg = FunctionRegistry::new();
        struct StrReplace;
        #[allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]
        impl UserDefinedFunction for StrReplace {
            fn namespace(&self) -> &str { "urn:example:com:javaudfs:stringfunctions" }
            fn name(&self) -> &str { "replace" }
            fn arity(&self) -> Option<(usize, usize)> { Some((3, 3)) }
            fn call(&self, args: &[DfdlValue], _ctx: &ExprContext<'_>) -> dfdl_types::error::DFDLResult<DfdlValue> {
                let s = args[0].to_string();
                let from = args[1].to_string();
                let to = args[2].to_string();
                Ok(DfdlValue::String(s.replace(&from, &to)))
            }
        }
        struct AddBoxed;
        #[allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]
        impl UserDefinedFunction for AddBoxed {
            fn namespace(&self) -> &str { "http://example.com/scala/iudfs" }
            fn name(&self) -> &str { "addBoxed" }
            fn arity(&self) -> Option<(usize, usize)> { Some((2, 2)) }
            fn call(&self, args: &[DfdlValue], _ctx: &ExprContext<'_>) -> dfdl_types::error::DFDLResult<DfdlValue> {
                match (&args[0], &args[1]) {
                    (DfdlValue::Int(a), DfdlValue::Int(b)) => Ok(DfdlValue::Int(a + b)),
                    (DfdlValue::Long(a), DfdlValue::Long(b)) => Ok(DfdlValue::Int((*a + *b) as i32)),
                    _ => Err(dfdl_types::error::DFDLError::new_static(dfdl_types::error::DFDLErrorKind::SchemaDefinition, "bad args")),
                }
            }
        }
        reg.register_function(alloc::sync::Arc::new(StrReplace));
        reg.register_function(alloc::sync::Arc::new(AddBoxed));
        let mut ctx = ExprContext::new(None, &path, &[])
            .with_namespaces(&udf_ns)
            .with_function_registry(&reg);

        // Act & Assert: verify UDF outputs and bitwise results (`12 & 10 = 8`, `12 | 10 = 14`, `12 ^ 10 = 6`).
        // Java-style string UDF substitutes `"World"` with `"DFDL"`.
        assert_eq!(
            eval_expr(&ast_replace, &mut ctx).unwrap(),
            DfdlValue::String(alloc::string::String::from("Hello DFDL"))
        );
        // `12 (0b1100) & 10 (0b1010) = 8 (0b1000)`.
        assert_eq!(
            eval_expr(&ast_bitand, &mut ctx).unwrap(),
            DfdlValue::Long(8)
        );
        // `12 (0b1100) | 10 (0b1010) = 14 (0b1110)`.
        assert_eq!(
            eval_expr(&ast_bitor, &mut ctx).unwrap(),
            DfdlValue::Long(14)
        );
        // `12 (0b1100) ^ 10 (0b1010) = 6 (0b0110)`.
        assert_eq!(
            eval_expr(&ast_bitxor, &mut ctx).unwrap(),
            DfdlValue::Long(6)
        );
        // Scala boxed-integer UDF sums `31 + 11` and returns `DfdlValue::Int(42)`.
        assert_eq!(eval_expr(&ast_add, &mut ctx).unwrap(), DfdlValue::Int(42));
    }

    /// Verifies absolute path resolution (`/root/len`) against a finalized `InfosetDocument`.
    ///
    /// Builds a complete document with `InfosetBuilder::with_limits`, parses `{ /root/len * 2 }`,
    /// and confirms the resolved element value `Long(42)` is multiplied to `Long(84)`.
    ///
    /// # Setup
    ///
    /// - Uses `ResourceLimits::default()` to enforce standard infoset node/depth bounds.
    /// - Evaluates from `InfosetPath::root()` with no variable bindings.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    #[test]
    fn test_expression_evaluation_with_infoset_doc() {
        use dfdl_core::limits::ResourceLimits;
        // Arrange: construct a finalized infoset document `/root/len = 42`.
        let mut builder = InfosetBuilder::with_limits(ResourceLimits::default());
        // Begin infoset document stream.
        builder.push_event(InfosetEvent::StartDocument).unwrap();
        // Open root complex element `root`.
        builder
            .push_event(InfosetEvent::StartElement {
                name: QName::local("root"),
                is_nil: false,
            })
            .unwrap();
        // Push simple child `len` with `Long(42)`.
        builder
            .push_event(InfosetEvent::SimpleValue {
                name: QName::local("len"),
                value: DfdlValue::Long(42),
            })
            .unwrap();
        // Close `root` and finalize the document tree.
        builder
            .push_event(InfosetEvent::EndElement {
                name: QName::local("root"),
            })
            .unwrap();
        builder.push_event(InfosetEvent::EndDocument).unwrap();
        let doc = builder.build().unwrap();

        // Act: evaluate `{ /root/len * 2 }` against the built document.
        let ast = parse_expr("{ /root/len * 2 }").unwrap();
        let path = InfosetPath::root();
        let vars = [];

        let mut ctx = ExprContext::new(Some(&doc), &path, &vars);
        let res = eval_expr(&ast, &mut ctx).unwrap();
        // Assert: `42 * 2 = 84`.
        assert_eq!(res, DfdlValue::Long(84));
    }

    /// Verifies `PropertyStore` lexical/default-format inheritance and local property override.
    ///
    /// Confirms that a child `PropertyStore` inherits `byteOrder` (`"bigEndian"`) from its
    /// parent when unset locally, overrides `alignment` (`"8"` over `"4"`), and materializes
    /// those into `ResolvedProperties`.
    ///
    /// # Assertions
    ///
    /// - `child.resolve_property(Some(&parent), "byteOrder", "littleEndian") == "bigEndian"`
    /// - `child.resolve_property(Some(&parent), "alignment", "1") == "8"`
    /// - `ResolvedProperties`: `alignment == 8`, `byte_order == ByteOrder::BigEndian`
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
    /// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100)
    #[test]
    fn test_property_store_inheritance() {
        // Arrange: create a parent store and a child store overriding `alignment`.
        let mut parent = PropertyStore::new();
        // Parent establishes text representation, big-endian byte order, and 4-byte alignment.
        parent.set_property("representation", "text").unwrap();
        parent.set_property("byteOrder", "bigEndian").unwrap();
        parent.set_property("alignment", "4").unwrap();

        // Child overrides only `alignment` to `8`, leaving `byteOrder` to inherit.
        let mut child = PropertyStore::new();
        child.set_property("alignment", "8").unwrap();

        // Act & Assert: `byteOrder` falls back to parent; `alignment` resolves to child's `"8"`.
        assert_eq!(
            child.resolve_property(Some(&parent), "byteOrder", "littleEndian"),
            "bigEndian"
        );
        // Local property on `child` shadows `parent`'s `"4"` and default `"1"`.
        assert_eq!(child.resolve_property(Some(&parent), "alignment", "1"), "8");

        // Assert: compiled `ResolvedProperties` reflects both inherited and overridden values.
        let resolved = child.to_resolved_properties(Some(&parent)).unwrap();
        assert_eq!(resolved.alignment, 8);
        assert_eq!(resolved.byte_order, dfdl_core::io::traits::ByteOrder::BigEndian);
    }

    /// Verifies `if (...) then (...) else (...)` conditional branching and integer division (`idiv`).
    ///
    /// Evaluates `{ if ($x gt 10) then ($x idiv 2) else ($x + 1) }` for both a true branch
    /// (`$x = 25` yielding truncating integer quotient `12`) and a false branch (`$x = 4`
    /// yielding `5`).
    ///
    /// # Assertions
    ///
    /// - `$x = 25`: `25 gt 10` is `true`, so `25 idiv 2` truncates toward zero to `Long(12)`.
    /// - `$x = 4`: `4 gt 10` is `false`, so `4 + 1` evaluates to `Long(5)`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_expression_if_then_else_and_idiv() {
        // Arrange: parse conditional expression with `idiv` and `+` branches.
        let ast = parse_expr("{ if ($x gt 10) then ($x idiv 2) else ($x + 1) }").unwrap();
        let path = InfosetPath::root();

        // Act & Assert (`$x = 25` > 10): takes `then` branch (`25 idiv 2 = 12`).
        let vars_high = [("x", DfdlValue::Long(25))];
        let mut ctx_high = ExprContext::new(None, &path, &vars_high);
        assert_eq!(eval_expr(&ast, &mut ctx_high).unwrap(), DfdlValue::Long(12));

        // Act & Assert (`$x = 4` <= 10): takes `else` branch (`4 + 1 = 5`).
        let vars_low = [("x", DfdlValue::Long(4))];
        let mut ctx_low = ExprContext::new(None, &path, &vars_low);
        assert_eq!(eval_expr(&ast, &mut ctx_low).unwrap(), DfdlValue::Long(5));
    }

    /// Verifies that DFDL arithmetic operators reject string operands without implicit coercion.
    ///
    /// Confirms both string-by-string multiplication (`$a * $b`) and mixed string-plus-integer
    /// addition (`$x + 5`) fail evaluation with an error stating `"requires numeric operands"`.
    ///
    /// # Edge Cases
    ///
    /// - Numeric-looking strings (`"7"`, `"10"`) are never auto-parsed into integers by `*` or `+`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_xpath_numeric_coercion_and_string_operands() {
        let path = InfosetPath::root();

        // DFDL §23 / XPath 2.0: arithmetic operators require numeric operands; strings are not implicitly coerced.
        let ast1 = parse_expr("{ $a * $b }").unwrap();
        // Bind both operands as `DfdlValue::String("7")` rather than numeric values.
        let vars1 = [
            ("a", DfdlValue::String(alloc::string::String::from("7"))),
            ("b", DfdlValue::String(alloc::string::String::from("7"))),
        ];
        // Evaluate and verify numeric-operand error message is emitted.
        let mut ctx1 = ExprContext::new(None, &path, &vars1);
        let err1 = eval_expr(&ast1, &mut ctx1).unwrap_err();
        assert!(err1.message.to_string().contains("requires numeric operands"));

        // Mixed Int and String addition must also be rejected
        let ast2 = parse_expr("{ $x + 5 }").unwrap();
        // Left operand is string `"10"`, right operand is literal integer `5`.
        let vars2 = [("x", DfdlValue::String(alloc::string::String::from("10")))];
        // Evaluate and confirm `+` rejects mixed string/integer operands.
        let mut ctx2 = ExprContext::new(None, &path, &vars2);
        let err2 = eval_expr(&ast2, &mut ctx2).unwrap_err();
        assert!(err2.message.to_string().contains("requires numeric operands"));
    }

    /// Verifies `dfdl:valueLength` and `dfdl:contentLength` unit handling and arity checks.
    ///
    /// Tests byte (`'bytes'`) and bit (`'bits'`) length calculation on string literals via
    /// `dfdl:valueLength` and `dfdl:contentLength`, and verifies that omitting the mandatory
    /// second `lengthUnits` argument to `dfdl:contentLength` raises `DFDLErrorKind::SchemaDefinition`.
    ///
    /// # Assertions
    ///
    /// - `dfdl:valueLength('hello', 'bytes')` -> `Long(5)`
    /// - `dfdl:valueLength('hello', 'bits')` -> `Long(40)` (5 bytes * 8 bits)
    /// - `dfdl:contentLength('abc', 'bytes')` -> `Long(3)`
    /// - `dfdl:contentLength('abc')` -> `Err(DFDLErrorKind::SchemaDefinition)`
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226)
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
        // Under DFDL §18.5.4, `dfdl:contentLength` requires two arguments `(node, lengthUnits)`.
        let ast_missing_units = parse_expr("{ dfdl:contentLength('abc') }").unwrap();
        let mut ctx4 = ExprContext::new(None, &path, &[]);
        assert_eq!(
            eval_expr(&ast_missing_units, &mut ctx4).unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
    }

    /// Verifies relative `..` path navigation across sibling subtrees in an `InfosetDocument`.
    ///
    /// Constructs a tree `/e2/header/message_size = 7u` while setting the evaluation context's
    /// `current_path` to `/e2/message` (a sibling not yet materialized in the document), then
    /// evaluates `{ ../header/message_size - 4 }` to confirm parent-axis resolution reaches `7 - 4 = 3`.
    ///
    /// # Edge Cases
    ///
    /// - `current_path` (`/e2/message`) does not need to exist in `doc` yet for `..` to ascend
    ///   to `/e2` and descend into `/e2/header/message_size`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    #[test]
    fn test_relative_path_navigation_nested() {
        use dfdl_core::infoset::state::ElementState;
        use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
        // Arrange: assemble `/e2/header/message_size = UnsignedInt(7)`.
        let mut root = InfosetElement::complex(QName::local("e2"));
        let mut header = InfosetElement::complex(QName::local("header"));
        // Construct simple leaf element `message_size` with unsigned 32-bit value `7`.
        let msg_size = InfosetElement::simple(
            QName::local("message_size"),
            ElementState::Value(DfdlValue::UnsignedInt(7)),
        );
        // Attach `message_size` under `header`, then attach `header` under `e2`.
        let _ = header.children.try_reserve(1);
        header.children.push(InfosetNode::Element(msg_size));
        let _ = root.children.try_reserve(1);
        root.children.push(InfosetNode::Element(header));

        // Wrap tree in an `InfosetDocument` with exact node count (`e2`, `header`, `message_size`).
        let doc = InfosetDocument {
            root: Some(root),
            total_nodes: 3,
        };

        // Set current cursor path to sibling `/e2/message` so `..` steps back to `/e2`.
        let mut current_path = InfosetPath::root();
        let _ = current_path.try_push("e2");
        let _ = current_path.try_push("message");

        // Act & Assert: `../header/message_size - 4` resolves `7 - 4 = Long(3)`.
        let ast = parse_expr("{ ../header/message_size - 4 }").unwrap();
        let mut ctx = ExprContext::new(Some(&doc), &current_path, &[]);

        assert_eq!(eval_expr(&ast, &mut ctx).unwrap(), DfdlValue::Long(3));
    }

    /// Verifies XPath 2.0 string functions (`substring`, predicates, case folding) and `fn:matches` exclusion.
    ///
    /// Checks 1-based indexing in `fn:substring` (2-arg and 3-arg forms, out-of-bounds start,
    /// and clamped length), `fn:contains`, `fn:starts-with`, `fn:ends-with`, `fn:upper-case`,
    /// `fn:lower-case`, and confirms that `fn:matches` (excluded in DFDL 1.0 §23 / §18.5)
    /// returns `DFDLErrorKind::SchemaDefinition`.
    ///
    /// # Edge Cases
    ///
    /// - Start position `50` beyond string length returns `""` without error.
    /// - Requested length `100` clamps cleanly to the end of `'hello world'`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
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
        // `fn:contains`: substring match anywhere in haystack.
        let ast5 = parse_expr("{ fn:contains('hello world', 'world') }").unwrap();
        assert_eq!(
            eval_expr(&ast5, &mut ExprContext::new(None, &path, &[])).unwrap(),
            DfdlValue::Boolean(true)
        );

        // `fn:starts-with`: prefix check at index 0.
        let ast6 = parse_expr("{ fn:starts-with('hello world', 'hello') }").unwrap();
        assert_eq!(
            eval_expr(&ast6, &mut ExprContext::new(None, &path, &[])).unwrap(),
            DfdlValue::Boolean(true)
        );

        // `fn:ends-with`: suffix check at end of string.
        let ast7 = parse_expr("{ fn:ends-with('hello world', 'world') }").unwrap();
        assert_eq!(
            eval_expr(&ast7, &mut ExprContext::new(None, &path, &[])).unwrap(),
            DfdlValue::Boolean(true)
        );

        // `fn:upper-case`: ASCII/Unicode uppercase folding.
        let ast8 = parse_expr("{ fn:upper-case('hello') }").unwrap();
        assert_eq!(
            eval_expr(&ast8, &mut ExprContext::new(None, &path, &[])).unwrap(),
            DfdlValue::String(alloc::string::String::from("HELLO"))
        );

        // `fn:lower-case`: ASCII/Unicode lowercase folding.
        let ast9 = parse_expr("{ fn:lower-case('WORLD') }").unwrap();
        assert_eq!(
            eval_expr(&ast9, &mut ExprContext::new(None, &path, &[])).unwrap(),
            DfdlValue::String(alloc::string::String::from("world"))
        );

        // Regex matching (`fn:matches`) is excluded from DFDL 1.0 and must raise SDE.
        let ast10 = parse_expr("{ fn:matches('foo123bar', '123') }").unwrap();
        assert_eq!(
            eval_expr(&ast10, &mut ExprContext::new(None, &path, &[]))
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
    }

    /// Verifies XPath 2.0 numeric functions (`abs`, `ceiling`, `floor`, `round`) and return types.
    ///
    /// Confirms that `fn:abs(-42)` returns `DfdlValue::Long(42)` while decimal literals passed
    /// to `fn:ceiling`, `fn:floor`, and `fn:round` preserve `DfdlValue::Decimal` type per XPath 2.0.
    ///
    /// # Assertions
    ///
    /// - `fn:abs(-42)` -> `Long(42)`
    /// - `fn:ceiling(12.34)` -> `Decimal("13")`
    /// - `fn:floor(12.78)` -> `Decimal("12")`
    /// - `fn:round(12.6)` -> `Decimal("13")`
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_xpath_numeric_functions_and_edge_cases() {
        let path = InfosetPath::root();

        // fn:abs: negative integer returns positive `Long(42)`.
        let ast_abs = parse_expr("{ fn:abs(-42) }").unwrap();
        assert_eq!(
            eval_expr(
                &ast_abs,
                &mut ExprContext::new(None, &path, &[])
            )
            .unwrap(),
            DfdlValue::Long(42)
        );

        // fn:ceiling (decimal literals return Decimal per XPath 2.0): `12.34` -> `"13"`.
        let ast_ceil = parse_expr("{ fn:ceiling(12.34) }").unwrap();
        assert_eq!(
            eval_expr(
                &ast_ceil,
                &mut ExprContext::new(None, &path, &[])
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("13"))
        );

        // fn:floor: `12.78` rounds toward negative infinity -> `"12"`.
        let ast_floor = parse_expr("{ fn:floor(12.78) }").unwrap();
        assert_eq!(
            eval_expr(
                &ast_floor,
                &mut ExprContext::new(None, &path, &[])
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("12"))
        );

        // fn:round: `12.6` rounds to nearest integer `"13"`.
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

    /// Verifies `VariableMap` default binding and `newVariableInstance` instance shadowing.
    ///
    /// Defines `$intVar` with default `Int(10)`, evaluates `{ $intVar + 5 }` via
    /// `ExprContext::with_variable_map`, pushes a new variable instance (`Int(100)`) via
    /// `VariableMap::new_variable_instance`, and verifies the expression now reads `100`.
    ///
    /// # Assertions
    ///
    /// - Initial evaluation with default binding: `10 + 5 == 15`.
    /// - Evaluation after `new_variable_instance`: `100 + 5 == 105`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
    /// - [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092)
    #[test]
    fn test_dfdl_variables_and_expression_evaluation() {
        let path = InfosetPath::root();

        // Arrange: define `$intVar` with default `10` and parse `{ $intVar + 5 }`.
        let mut vmap = VariableMap::new();
        vmap.define_variable(
            QName::local("intVar"),
            dfdl_core::infoset::value::DfdlSimpleType::Int,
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

    /// Verifies type-appropriate fallback defaults returned by `VariableMap::get_variable` when uninitialized.
    ///
    /// Defines `Byte`, `Boolean`, and `String` variables with `None` default values (as used for
    /// layer-bound or deferred variables) and checks `get_variable` returns `Byte(0)`,
    /// `Boolean(false)`, and `String("")` respectively.
    ///
    /// # Assertions
    ///
    /// - `$uninitByte` -> `Some(DfdlValue::Byte(0))`
    /// - `$uninitBool` -> `Some(DfdlValue::Boolean(false))`
    /// - `$uninitString` -> `Some(DfdlValue::String(""))`
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
    #[test]
    fn test_layer_variable_uninitialized_defaults() {
        // Arrange: register three variables without explicit default values.
        let mut vmap = VariableMap::new();
        // `Byte` variable defaults to `0` when no default expression/value is provided.
        vmap.define_variable(
            QName::local("uninitByte"),
            dfdl_core::infoset::value::DfdlSimpleType::Byte,
            None,
        );
        // `Boolean` variable defaults to `false`.
        vmap.define_variable(
            QName::local("uninitBool"),
            dfdl_core::infoset::value::DfdlSimpleType::Boolean,
            None,
        );
        // `String` variable defaults to `""`.
        vmap.define_variable(
            QName::local("uninitString"),
            dfdl_core::infoset::value::DfdlSimpleType::String,
            None,
        );

        // Act & Assert: `get_variable` yields zero/false/empty defaults matching each XSD type.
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

    /// Verifies `InfosetBuilder::try_active_doc` exposes nodes pushed before `EndDocument`.
    ///
    /// Pushes `StartElement("root")` and `SimpleValue("count", Int(42))` without closing the
    /// root element, then confirms `active_doc.find_element` locates `/root/count` with
    /// `ElementState::Value(DfdlValue::Int(42))`.
    ///
    /// # Preconditions
    ///
    /// - `root` remains open on the builder stack (mid-parse snapshot semantics).
    /// - Both events are marked non-hidden (`false`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049)
    #[test]
    fn test_in_progress_infoset_active_doc() {
        use dfdl_core::infoset::{InfosetBuilder, InfosetEvent};
        // Arrange: start `root` and push child `count = 42` without ending `root`.
        let mut builder = InfosetBuilder::new();
        // Open `root` element while keeping the builder stack open (no `EndElement`).
        builder
            .push_event_with_hidden(
                InfosetEvent::StartElement {
                    name: QName::local("root"),
                    is_nil: false,
                },
                false,
            )
            .unwrap();
        // Push simple child `count = Int(42)` onto the open `root` frame.
        builder
            .push_event_with_hidden(
                InfosetEvent::SimpleValue {
                    name: QName::local("count"),
                    value: DfdlValue::Int(42),
                },
                false,
            )
            .unwrap();

        // Act: snapshot active in-progress infoset and resolve `/root/count`.
        let active_doc = builder.try_active_doc().unwrap();
        let path = InfosetPath::parse("/root/count");
        use dfdl_core::infoset::InfosetDocumentQueryExt;
        let elem = active_doc.find_element(&path);
        // Assert: element is visible with `ElementState::Value(Int(42))`.
        assert!(elem.is_some());
        if let Some(e) = elem {
            assert_eq!(
                e.state,
                dfdl_core::infoset::ElementState::Value(DfdlValue::Int(42))
            );
        }
    }

    /// Verifies DFDL functions, XSD type constructors, `dfdlx:lookAhead`, `$dfdl:encoding`, and path guards.
    ///
    /// Exercises:
    /// - `dfdl:checkConstraints(.)` on a context node.
    /// - `xs:double`, `xs:int`, `xs:float`, and `xs:string` constructor functions.
    /// - `fn:compare` (returning `-1` and `0`) and `fn:true()`.
    /// - `dfdlx:lookAhead(0, 8)` failing with `SchemaDefinition` when no callback is attached,
    ///   and returning `UnsignedLong(0x54)` when a lookahead closure is installed via `with_lookahead`.
    /// - Built-in `$dfdl:encoding` variable defaulting to `"UTF-8"`.
    /// - `dfdl:occursIndex()` reflecting `ExprContext::with_occurs_index(3)` (1-based).
    /// - Rejection of wildcard step `*` (`SchemaDefinition`) and parsing of positional predicate `[1]`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`checkConstraints`)
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
    #[test]
    fn test_dfdl_functions_and_constructors() {
        let path = InfosetPath::root();

        // checkConstraints: evaluates facets on context node `.` (vacuously `true` with no doc/facets).
        let ast1 = parse_expr("{ dfdl:checkConstraints(.) }").unwrap();
        assert_eq!(
            eval_expr(&ast1, &mut ExprContext::new(None, &path, &[])).unwrap(),
            DfdlValue::Boolean(true)
        );

        // type constructors: double, int, float, string
        // `xs:double('123.456')` parses string to IEEE-754 `f64` (`DfdlValue::Double`).
        let ast_dbl = parse_expr("{ xs:double('123.456') }").unwrap();
        assert_eq!(
            eval_expr(
                &ast_dbl,
                &mut ExprContext::new(None, &path, &[])
            )
            .unwrap(),
            DfdlValue::Double(123.456)
        );

        // `xs:int('123')` parses lexical integer string into 32-bit `DfdlValue::Int`.
        let ast_int = parse_expr("{ xs:int('123') }").unwrap();
        assert_eq!(
            eval_expr(
                &ast_int,
                &mut ExprContext::new(None, &path, &[])
            )
            .unwrap(),
            DfdlValue::Int(123)
        );

        // `xs:float('2.5')` parses lexical float string into 32-bit `DfdlValue::Float`.
        let ast_flt = parse_expr("{ xs:float('2.5') }").unwrap();
        assert_eq!(
            eval_expr(
                &ast_flt,
                &mut ExprContext::new(None, &path, &[])
            )
            .unwrap(),
            DfdlValue::Float(2.5)
        );

        // `xs:string(999)` formats integer literal into lexical decimal `DfdlValue::String`.
        let ast_str = parse_expr("{ xs:string(999) }").unwrap();
        assert_eq!(
            eval_expr(
                &ast_str,
                &mut ExprContext::new(None, &path, &[])
            )
            .unwrap(),
            DfdlValue::String(alloc::string::String::from("999"))
        );

        // fn:compare: returns `-1` when first string sorts lexicographically before second.
        let ast_cmp1 = parse_expr("{ fn:compare('abc', 'def') }").unwrap();
        assert_eq!(
            eval_expr(
                &ast_cmp1,
                &mut ExprContext::new(None, &path, &[])
            )
            .unwrap(),
            DfdlValue::Int(-1)
        );

        // fn:compare: returns `0` for codepoint-identical strings.
        let ast_cmp2 = parse_expr("{ fn:compare('xyz', 'xyz') }").unwrap();
        assert_eq!(
            eval_expr(
                &ast_cmp2,
                &mut ExprContext::new(None, &path, &[])
            )
            .unwrap(),
            DfdlValue::Int(0)
        );

        // fn:true / fn:false: evaluates XPath zero-arg boolean literal function `fn:true()`.
        let ast_t = parse_expr("{ fn:true() }").unwrap();
        assert_eq!(
            eval_expr(&ast_t, &mut ExprContext::new(None, &path, &[])).unwrap(),
            DfdlValue::Boolean(true)
        );

        // dfdlx:lookAhead / dfdlx:currentPosition
        let ast_la = parse_expr("{ dfdlx:lookAhead(0, 8) }").unwrap();
        // Without a lookahead callback registered, `dfdlx:lookAhead` must fail with SDE.
        let err_la = eval_expr(&ast_la, &mut ExprContext::new(None, &path, &[])).unwrap_err();
        assert_eq!(err_la.kind, dfdl_core::error::DFDLErrorKind::SchemaDefinition);
        // Attach a mock lookahead reader verifying bit offset 0 and bit count 8.
        let la_cb = |off: usize, bits: usize| -> dfdl_core::error::DFDLResult<u128> {
            // Confirm `eval_expr` forwards `(bitOffset, bitLength)` verbatim as `(0, 8)`.
            assert_eq!((off, bits), (0, 8));
            Ok(0x54)
        };
        // With the lookahead callback attached, `dfdlx:lookAhead` yields `UnsignedLong(0x54)`.
        assert_eq!(
            eval_expr(
                &ast_la,
                &mut ExprContext::new(None, &path, &[]).with_lookahead(Some(&la_cb))
            )
            .unwrap(),
            DfdlValue::UnsignedLong(0x54)
        );

        // $dfdl:encoding standard variable: defaults to `"UTF-8"` when not overridden.
        let ast_enc = parse_expr("{ $dfdl:encoding }").unwrap();
        assert_eq!(
            eval_expr(
                &ast_enc,
                &mut ExprContext::new(None, &path, &[])
            )
            .unwrap(),
            DfdlValue::String(alloc::string::String::from("UTF-8"))
        );

        // dfdl:occursIndex with dynamic occurs_index context (1-based array occurrence index).
        let ast_occ = parse_expr("{ dfdl:occursIndex() }").unwrap();
        assert_eq!(
            eval_expr(
                &ast_occ,
                &mut ExprContext::new(None, &path, &[]).with_occurs_index(3)
            )
            .unwrap(),
            DfdlValue::Long(3)
        );

        // Wildcard step parsing (* step) must be rejected per DFDL §23 (no node-test wildcards).
        let res_wild = parse_expr("{ /ex:e1/ex:nest/* }");
        assert!(res_wild.is_err());
        assert_eq!(res_wild.unwrap_err().kind, DFDLErrorKind::SchemaDefinition);

        // Predicate path parsing (password[1]) produces an `ExprAst::Path` node.
        let ast_pred = parse_expr("{ /e2/password[1] }").unwrap();
        assert!(matches!(ast_pred, ExprAst::Path(_)));
    }

    /// Verifies that XPath general comparison operators (`=`, `!=`, `<`, `<=`, `>`, `>=`) are rejected.
    ///
    /// DFDL 1.0 §23 excludes general sequence-comparison operators in favor of value
    /// comparisons (`eq`, `ne`, `lt`, `le`, `gt`, `ge`). Confirms each disallowed operator
    /// raises `DFDLErrorKind::SchemaDefinition` naming `"Unsupported operation"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_general_comparison_operators_rejected() {
        // Arrange: enumerate all six XPath 2.0 general comparison operators.
        let general_ops = ["=", "!=", "<", "<=", ">", ">="];
        for op in general_ops {
            // Format `{ $x <op> $y }` using the general comparison operator under test.
            let expr_str = alloc::format!("{{ $x {} $y }}", op);
            // Act: attempt to parse `$x <op> $y`.
            let res = parse_expr(&expr_str);
            // Assert: parser returns `SchemaDefinition` with explicit unsupported-op message.
            assert!(res.is_err(), "Expected error for general operator {}", op);
            let err = res.unwrap_err();
            // Error kind must be `SchemaDefinition` (static grammar rejection, not runtime fault).
            assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
            let err_msg = err.to_string();
            // Verify user-facing diagnostics explicitly report both SDE and unsupported operation.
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

    /// Verifies `validate_expression_namespaces` across path steps, function calls, and variables.
    ///
    /// Confirms expressions using only bound prefixes (`ex`, `dfdl`) or unprefixed literals pass,
    /// while undeclared prefixes in an axis-qualified path step (`parent::ez:ivc_09`), a function
    /// call (`fn:abs`), or a variable reference (`$undeclared:myVar`) fail with
    /// `DFDLErrorKind::SchemaDefinition`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    #[test]
    fn test_validate_expression_namespaces() {
        // Arrange: declare only `ex` and `dfdl` prefixes in scope.
        let namespaces = alloc::vec![
            (alloc::string::String::from("ex"), alloc::string::String::from("http://example.com")),
            (alloc::string::String::from("dfdl"), alloc::string::String::from("http://www.ogf.org/dfdl/dfdl-1.0/")),
        ];

        // Valid expressions using declared prefixes
        // Path prefixes `ex` is bound in `namespaces`.
        assert!(validate_expression_namespaces("{ /ex:root/ex:child }", &namespaces).is_ok());
        // Function prefix `dfdl` is bound in `namespaces`.
        assert!(validate_expression_namespaces("{ dfdl:occursIndex() }", &namespaces).is_ok());
        // Unprefixed arithmetic requires no namespace bindings.
        assert!(validate_expression_namespaces("{ 1 + 2 }", &namespaces).is_ok());

        // Undeclared prefix in path step (`ez` in `parent::ez:ivc_09`) must fail with SDE.
        let err_path = validate_expression_namespaces("{ parent::ez:ivc_09/ex:num1 }", &namespaces).unwrap_err();
        assert_eq!(err_path.kind, DFDLErrorKind::SchemaDefinition);
        // Error diagnostics must name the offending prefix `ez` and explain the missing binding.
        let msg_path = err_path.to_string();
        assert!(msg_path.contains("ez"));
        assert!(msg_path.contains("prefix"));
        assert!(msg_path.contains("no corresponding namespace"));

        // Undeclared prefix in function call (`fn` is omitted from `namespaces` here).
        let err_fn = validate_expression_namespaces("{ fn:abs(-9) }", &namespaces).unwrap_err();
        assert_eq!(err_fn.kind, DFDLErrorKind::SchemaDefinition);
        // Diagnostics must identify both prefix `fn` and QName `fn:abs`.
        let msg_fn = err_fn.to_string();
        assert!(msg_fn.contains("fn"));
        assert!(msg_fn.contains("fn:abs"));

        // Undeclared prefix in variable (`$undeclared:myVar`).
        let err_var = validate_expression_namespaces("{ $undeclared:myVar }", &namespaces).unwrap_err();
        assert_eq!(err_var.kind, DFDLErrorKind::SchemaDefinition);
        assert!(err_var.to_string().contains("undeclared"));
    }

    /// Verifies left-associative AST construction for chained `and` discriminator predicates.
    ///
    /// Parses a three-clause Link 16 style discriminator (`a eq 0 and b eq 12 and c eq 7`)
    /// and asserts that `BinaryOp::And` folds left-to-right:
    /// `And(And(Eq, Eq), Eq)`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (Discriminators)
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
    #[test]
    fn test_parse_discriminator_chained_and_ast() {
        // Arrange & Act: parse three chained `eq` comparisons connected by `and`.
        let expr = "{ ms:WordFormat_1550-001 eq 0 and ms:LabelJSeries_270-004 eq 12 and ms:SublabelJSeries_271-005 eq 7 }";
        let res = parse_expr(expr);
        assert!(res.is_ok(), "failed to parse discriminator: {:?}", res);
        // Verify AST structure is:
        // Binary { op: And, left: Binary { op: And, left: Eq, right: Eq }, right: Eq }
        if let Ok(ast) = res {
            // Outer root node must be `And`.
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
                // Rightmost leaf is the third comparison (`SublabelJSeries_271-005 eq 7`).
                assert!(matches!(*right, ExprAst::Binary { op: BinaryOp::Eq, .. }), "Expected right to be Eq, got {:?}", right);
                // Left subtree is itself a nested `And` node (left-associative).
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
                // Inner `And` combines the first two `Eq` comparisons.
                if let ExprAst::Binary { op: BinaryOp::And, left: ll, right: lr } = *left {
                    assert!(matches!(*ll, ExprAst::Binary { op: BinaryOp::Eq, .. }));
                    assert!(matches!(*lr, ExprAst::Binary { op: BinaryOp::Eq, .. }));
                }
            }
        }
    }

    /// Verifies `is_expression` detection and `eval_property_or_literal` fallback semantics.
    ///
    /// Checks that `{ ... }` classifies as an expression while plain literals, `{{escaped}}`,
    /// unclosed `{`, and stray `}` return `false`, and that `eval_property_or_literal` collapses
    /// leading `{{`, evaluates valid `{ 10 + 20 }`, and returns the raw input unchanged when
    /// parsing or evaluation fails (e.g., division by zero or syntax error).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
    /// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073)
    #[test]
    fn test_is_expression_and_eval_property_or_literal() {
        // Assert: `is_expression` accepts well-formed `{ ... }` only.
        // Expression with arithmetic body and whitespace padding.
        assert!(is_expression("{ 1 + 2 }"));
        // Expression with string literal body and no inner spaces.
        assert!(is_expression("{'hello'}"));
        // Plain literal without braces.
        assert!(!is_expression("hello"));
        // Escaped `{{...}}` is a literal starting with `{`, not an expression.
        assert!(!is_expression("{{escaped}}"));
        // Missing closing `}` or missing opening `{` are not expressions.
        assert!(!is_expression("{ unclosed"));
        assert!(!is_expression("unopened }"));

        // Evaluate property strings against an empty root `ExprContext`.
        let path = dfdl_core::types::InfosetPath::root();
        let mut ctx = ExprContext::new(None, &path, &[]);

        // Literal string: returned unchanged.
        assert_eq!(eval_property_or_literal("Literal message", &mut ctx), "Literal message");
        // Escaped brace: leading `{{` unescapes to `{`.
        assert_eq!(eval_property_or_literal("{{escaped}}", &mut ctx), "{escaped}}");
        // Evaluated expression: `10 + 20` formats as `"30"`.
        assert_eq!(eval_property_or_literal("{ 10 + 20 }", &mut ctx), "30");
        // Expression evaluation error fallback: division by zero falls back to raw text.
        assert_eq!(eval_property_or_literal("{ 1 div 0 }", &mut ctx), "{ 1 div 0 }");
        // Expression syntax error fallback: unparseable body falls back to raw text.
        assert_eq!(eval_property_or_literal("{ invalid +++ syntax }", &mut ctx), "{ invalid +++ syntax }");
    }

    /// Verifies strict `PropertyStore::to_resolved_properties` validation and encoding-aware implicit alignment.
    ///
    /// Covers four property-resolution invariants:
    /// 1. Default `documentFinalTerminatorCanBeMissing` is `false` per DFDL 1.0 §12.2.
    /// 2. Invalid enumerations/integers (`lengthKind="expression"`, `lengthUnits="nibbles"`,
    ///    `alignment="0"`, invalid booleans like `"yes"`/`"maybe"`) raise `SchemaDefinition`
    ///    with no silent fallback.
    /// 3. Escape scheme invariants (`escapeKind`, missing `escapeBlockEnd`, `generateEscapeBlock="never"`
    ///    with `escapeBlock`) fail with `SchemaDefinition`.
    /// 4. `alignment="implicit"` with `alignmentUnits="bits"` resolves to `1` bit for
    ///    `X-DFDL-US-ASCII-7-BIT-PACKED` and `8` bits for `UTF-16BE` per DFDL 1.0 Table 14.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) (Alignment)
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Escape schemes)
    #[test]
    fn test_p2_strict_property_resolution_and_alignment_implicit() {
        // Default documentFinalTerminatorCanBeMissing is false per DFDL §12.2.
        let default_props = PropertyStore::new().to_resolved_properties(None);
        assert!(default_props.is_ok());
        // Verify default resolved struct disables missing final document terminators.
        if let Ok(p) = default_props {
            assert!(!p.document_final_terminator_can_be_missing);
        }

        // Reject invalid property values (no silent fallbacks).
        let invalid_cases: &[(&str, &str)] = &[
            // `lengthKind="expression"` is not a valid DFDL enum (expressions go in `dfdl:length`).
            ("lengthKind", "expression"),
            // `lengthUnits` only permits `"bits"`, `"bytes"`, or `"characters"`.
            ("lengthUnits", "nibbles"),
            // `choiceLengthKind` only permits `"implicit"` or `"explicit"`.
            ("choiceLengthKind", "fixed"),
            // `choiceLength` requires a non-negative integer.
            ("choiceLength", "abc"),
            // `encodingErrorPolicy` only permits `"error"` or `"replace"`.
            ("encodingErrorPolicy", "ignore"),
            // `ignoreCase` requires `"yes"` or `"no"`.
            ("ignoreCase", "maybe"),
            // `alignment` must be `"implicit"` or a positive power-of-two integer (>= 1).
            ("alignment", "0"),
            ("alignment", "bogus"),
            // `documentFinalTerminatorCanBeMissing` requires `"yes"` or `"no"`.
            ("documentFinalTerminatorCanBeMissing", "always"),
            // `truncateSpecifiedLengthString` requires `"yes"` or `"no"`.
            ("truncateSpecifiedLengthString", "maybe"),
            // `textBidi` requires `"yes"` or `"no"` (not `"rtl"`), and `"maybe"` is invalid on booleans.
            ("textBidi", "rtl"),
            ("textBidi", "yes"),
            ("floating", "yes"),
            ("floating", "maybe"),
            ("decimalSigned", "maybe"),
        ];
        for &(k, v) in invalid_cases {
            // Populate a fresh store with one invalid `(key, value)` pair and resolve it.
            let mut ps = PropertyStore::new();
            let _ = ps.set_property(k, v);
            let res = ps.to_resolved_properties(None);
            // Assert: strict resolution returns `SchemaDefinition` rather than silently defaulting.
            assert!(
                matches!(res, Err(ref e) if e.kind == dfdl_core::error::DFDLErrorKind::SchemaDefinition),
                "expected SDE for {}={}",
                k,
                v
            );
        }

        // Escape scheme validation: invalid escapeKind / generateEscapeBlock and missing delimiters.
        for &(ek, extra_k, extra_v) in &[
            // Unrecognized `escapeKind` enumeration value.
            ("unknown", "", ""),
            // `escapeKind="escapeCharacter"` without required `escapeCharacter`.
            ("escapeCharacter", "", ""),
            // `escapeKind="escapeBlock"` with `escapeBlockStart` but missing `escapeBlockEnd`.
            ("escapeBlock", "escapeBlockStart", "["),
        ] {
            let mut ps = PropertyStore::new();
            let _ = ps.set_property("escapeKind", ek);
            if !extra_k.is_empty() {
                let _ = ps.set_property(extra_k, extra_v);
            }
            // Must reject incomplete or unknown escape scheme definitions.
            assert!(
                ps.to_resolved_properties(None).is_err(),
                "expected SDE for escapeKind={}",
                ek
            );
        }
        // `escapeKind="escapeBlock"` requires `generateEscapeBlock="whenNeeded"` or `"always"`, not `"never"`.
        let mut bad_gen = PropertyStore::new();
        // Configure valid start/end block delimiters first so the error isolates `generateEscapeBlock`.
        let _ = bad_gen.set_property("escapeKind", "escapeBlock");
        let _ = bad_gen.set_property("escapeBlockStart", "(");
        let _ = bad_gen.set_property("escapeBlockEnd", ")");
        let _ = bad_gen.set_property("generateEscapeBlock", "never");
        assert!(bad_gen.to_resolved_properties(None).is_err());

        // Encoding-aware alignment="implicit" in bits (7-bit packed -> 1 bit, UTF-16 -> 8 bits per Table 14).
        let mut packed7 = PropertyStore::new();
        // Set `representation="text"` and 7-bit packed ASCII encoding with bit alignment units.
        let _ = packed7.set_property("representation", "text");
        let _ = packed7.set_property("encoding", "X-DFDL-US-ASCII-7-BIT-PACKED");
        let _ = packed7.set_property("alignmentUnits", "bits");
        let _ = packed7.set_property("alignment", "implicit");
        // 7-bit packed ASCII characters are not byte-aligned; implicit bit alignment is 1 bit.
        if let Ok(r) = packed7.to_resolved_properties(None) {
            assert_eq!(r.alignment, 1);
        } else {
            panic!("expected 7-bit packed alignment='implicit' to resolve");
        }

        // UTF-16BE implicit alignment in bits is 8 bits (byte boundary, not 16 bits).
        let mut utf16 = PropertyStore::new();
        // Set `representation="text"` and `UTF-16BE` encoding with bit alignment units.
        let _ = utf16.set_property("representation", "text");
        let _ = utf16.set_property("encoding", "UTF-16BE");
        let _ = utf16.set_property("alignmentUnits", "bits");
        let _ = utf16.set_property("alignment", "implicit");
        // Per DFDL 1.0 Table 14, UTF-16 text aligns implicitly on an 8-bit (1-byte) boundary.
        if let Ok(r) = utf16.to_resolved_properties(None) {
            assert_eq!(r.alignment, 8);
        } else {
            panic!("expected UTF-16 alignment='implicit' to resolve");
        }
    }

    /// Verifies declared `VariableDirection` precedence and UTF-16 fixed-width `dfdl:valueLength`.
    ///
    /// Tests two distinct invariants:
    /// 1. `VariableMap::get_variable_validated_qname` checks the variable's declared
    ///    `VariableDirection` (`Both`), not substrings inside its name (`"myParseOnlyHelper"`),
    ///    so both parse (`true`) and unparse (`false`) reads succeed.
    /// 2. `dfdl:valueLength(/root/txt, 'characters')` on an element configured with `Utf16Be`
    ///    and `Utf16Width::Fixed` containing `"😀"` (`U+1F600`, a surrogate pair) returns `2`
    ///    UTF-16 code units rather than `1` Unicode scalar value.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (`utf16Width`)
    /// - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226)
    #[test]
    fn test_p2_variable_name_direction_and_value_length_utf16_fixed() {
        use dfdl_core::expr::variables::{VariableDirection, VariableMap};

        // Variables with parseOnly/unparseOnly substrings follow declared direction, not name substrings.
        let mut vm = VariableMap::new();
        // Name intentionally embeds `"ParseOnly"` while `VariableDirection::Both` permits all reads.
        let qn = dfdl_core::types::QName::local("myParseOnlyHelper");
        vm.define_variable_with_direction(
            qn.clone(),
            dfdl_core::infoset::value::DfdlSimpleType::String,
            Some(DfdlValue::String(alloc::string::String::from("ok"))),
            VariableDirection::Both,
        );
        // Both parse-mode (`true`) and unparse-mode (`false`) reads must succeed for `VariableDirection::Both`.
        assert_eq!(
            vm.get_variable_validated_qname(&qn, true).ok(),
            Some(DfdlValue::String(alloc::string::String::from("ok")))
        );
        assert_eq!(
            vm.get_variable_validated_qname(&qn, false).ok(),
            Some(DfdlValue::String(alloc::string::String::from("ok")))
        );

        // dfdl:valueLength(..., 'characters') on UTF-16 fixed counts UTF-16 code units (surrogate pair = 2).
        // Build `ResolvedProperties` with big-endian UTF-16 (16-bit code units) and `Utf16Width::Fixed`.
        let mut props = dfdl_hir::ir::ResolvedProperties {
            encoding: dfdl_core::encoding::EncodingKind::Utf16Be,
            encoding_unit_bits: 16,
            ..Default::default()
        };
        props.ext_mut().utf16_width = dfdl_hir::ir::Utf16Width::Fixed;
        // Arrange: build schema `/root/txt` with UTF-16BE fixed-width properties attached to `txt`.
        let mut sb = dfdl_hir::builder::SchemaBuilder::new();
        // Register simple `xs:string` element `txt` with `Utf16Be` + `Utf16Width::Fixed`.
        let txt_id = sb
            .add_term_with_props(
                dfdl_core::types::QName::local("txt"),
                dfdl_hir::ir::TermKind::Element(dfdl_hir::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("txt"),
                    type_ir: dfdl_hir::ir::CompiledType::Simple(
                        dfdl_core::infoset::value::DfdlSimpleType::String,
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
        // Wrap `txt` in an enclosing `CompiledSequence`.
        let Ok(seq_id) = sb.add_term(
            dfdl_core::types::QName::local("seq"),
            dfdl_hir::ir::TermKind::Sequence(dfdl_hir::ir::CompiledSequence {
                members: alloc::vec![txt_id],
            }),
        ) else {
            panic!("failed to add seq");
        };
        // Define complex element `root` backed by `seq`, set as schema root, and compile semantic IR.
        let Ok(root_id) = sb.add_term(
            dfdl_core::types::QName::local("root"),
            dfdl_hir::ir::TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: dfdl_core::types::QName::local("root"),
                type_ir: dfdl_hir::ir::CompiledType::Complex(seq_id),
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

        // Populate infoset `/root/txt = "😀"` (4 UTF-8 bytes, 1 Unicode scalar, 2 UTF-16 code units).
        let mut root_el = dfdl_core::infoset::tree::InfosetElement::complex(dfdl_core::types::QName::local("root"));
        let _ = root_el.try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
            dfdl_core::infoset::tree::InfosetElement::simple(
                dfdl_core::types::QName::local("txt"),
                dfdl_core::infoset::state::ElementState::Value(DfdlValue::String(
                    alloc::string::String::from("😀"),
                )),
            ),
        ));
        let doc = dfdl_core::infoset::InfosetDocument::with_root(root_el);
        let path = dfdl_core::types::InfosetPath::root();
        let mut ctx = ExprContext::new(Some(&doc), &path, &[]).with_schema(&schema);
        // Act & Assert: `dfdl:valueLength(/root/txt, 'characters')` returns `2`.
        let Ok(ast) = parse_expr("{ dfdl:valueLength(/root/txt, 'characters') }") else {
            panic!("parse_expr failed");
        };
        assert_eq!(eval_expr(&ast, &mut ctx).ok(), Some(DfdlValue::Long(2)));
    }

    /// Verifies zero-copy `PropertySyntax::parse` classification across all three variants.
    ///
    /// Tests:
    /// - `PropertySyntax::Literal` for plain strings, whitespace-padded literals, internal `{{`,
    ///   and trailing `}`.
    /// - Zero-copy collapse of leading `{{` (after optional leading whitespace) to `{` while
    ///   preserving trailing spaces (e.g., `"{{ "` yields `Literal("{ ")`).
    /// - `PropertySyntax::Expression` with inner and outer whitespace trimming (`"{ $x + 1 }"`
    ///   and `"{}"`).
    /// - `PropertySyntax::UnterminatedExpression` for unclosed `{` or trailing tokens after `}`,
    ///   plus `PropertySyntax::unterminated_error` producing `DFDLErrorKind::SchemaDefinition`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
    /// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073)
    #[test]
    fn test_property_syntax_parse_all_variants() {
        // Plain literals
        // Empty string and plain tokens remain unmodified literals.
        assert_eq!(PropertySyntax::parse(""), PropertySyntax::Literal(""));
        assert_eq!(PropertySyntax::parse("foo"), PropertySyntax::Literal("foo"));
        // Leading/trailing whitespace is preserved verbatim on plain literals.
        assert_eq!(
            PropertySyntax::parse("  spaced  "),
            PropertySyntax::Literal("  spaced  ")
        );
        // Non-leading `{{` and stray `}` do not trigger escape collapse or expression mode.
        assert_eq!(
            PropertySyntax::parse("a{{b"),
            PropertySyntax::Literal("a{{b")
        );
        assert_eq!(
            PropertySyntax::parse("foo}"),
            PropertySyntax::Literal("foo}")
        );

        // Leading `{{` escapes (zero-copy)
        // `{{` collapses to single `{`; `"{{}"` collapses to `"{}"` (literal, not empty expr).
        assert_eq!(PropertySyntax::parse("{{"), PropertySyntax::Literal("{"));
        assert_eq!(PropertySyntax::parse("{{}"), PropertySyntax::Literal("{}"));
        assert_eq!(
            PropertySyntax::parse("{{escaped}}"),
            PropertySyntax::Literal("{escaped}}")
        );
        // Only the leading `{{` pair collapses; subsequent `{{` sequences stay literal.
        assert_eq!(
            PropertySyntax::parse("{{ {{ ["),
            PropertySyntax::Literal("{ {{ [")
        );
        // Trailing space after `{{` is preserved.
        assert_eq!(PropertySyntax::parse("{{ "), PropertySyntax::Literal("{ "));
        // Leading whitespace before `{{` is stripped when collapsing the escape.
        assert_eq!(
            PropertySyntax::parse("  {{abc"),
            PropertySyntax::Literal("{abc")
        );
        // Helper predicates and accessors on escaped literals.
        assert!(PropertySyntax::parse("{{abc").is_literal());
        assert_eq!(PropertySyntax::parse("{{abc").as_literal(), Some("{abc"));
        assert_eq!(PropertySyntax::parse("{{abc").as_expression(), None);

        // Well-formed expressions
        // Outer `{` / `}` delimiters and surrounding whitespace are stripped from the inner body.
        assert_eq!(
            PropertySyntax::parse("{ $x + 1 }"),
            PropertySyntax::Expression("$x + 1")
        );
        assert_eq!(
            PropertySyntax::parse("  { 42 }  "),
            PropertySyntax::Expression("42")
        );
        // Empty `{}` yields an empty expression body `""`.
        assert_eq!(PropertySyntax::parse("{}"), PropertySyntax::Expression(""));
        // Helper predicates and accessors on valid expressions.
        assert!(PropertySyntax::parse("{ 42 }").is_expression());
        assert_eq!(PropertySyntax::parse("{ 42 }").as_expression(), Some("42"));
        assert_eq!(PropertySyntax::parse("{ 42 }").as_literal(), None);

        // Unterminated expressions
        // Unclosed `{` or trailing non-whitespace tokens after `}` classify as `UnterminatedExpression`.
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
        // Verify helper constructor emits `SchemaDefinition` for unterminated expressions.
        let err = PropertySyntax::unterminated_error("{ $x");
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    }

    /// Verifies namespace prefix validation inside array predicate subexpressions (`arr[$p:idx]`).
    ///
    /// Ensures `validate_expression_namespaces` recurses into predicate brackets `[...]` so
    /// an undeclared variable prefix `$undeclared:idx` triggers `SchemaDefinition`, while binding
    /// `"p"` in scope allows `/ex:root/ex:arr[$p:idx]` to pass.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    #[test]
    fn test_wave_pu29_predicate_namespace_validation() {
        // Arrange & Act: `$undeclared:idx` inside predicate must fail when only `ex` is declared.
        let ns = alloc::vec![(String::from("ex"), String::from("http://example.com"))];
        let err = validate_expression_namespaces(
            "{ /ex:root/ex:arr[$undeclared:idx] }",
            &ns,
        )
        .unwrap_err();
        // Assert: undeclared prefix in predicate triggers `SchemaDefinition`.
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);

        // Arrange & Act: bind `p` alongside `ex` and re-validate.
        let ns_both = alloc::vec![
            (String::from("ex"), String::from("http://example.com")),
            (String::from("p"), String::from("http://p.example.com")),
        ];
        // Assert: validation succeeds once both `ex` and `p` prefixes are bound.
        assert!(validate_expression_namespaces("{ /ex:root/ex:arr[$p:idx] }", &ns_both).is_ok());
    }

    /// Verifies XML 1.0 (Fifth Edition) Unicode `NCName` character classes in DFDL expressions.
    ///
    /// Checks three boundary rules:
    /// 1. Non-ASCII `NameStartChar` / `NameChar` characters (`température`, `量`, `$préfixe:élément`,
    ///    `donnée`) parse in paths, variables, and function arguments.
    /// 2. Identifiers starting with ASCII keywords followed by Unicode `NameChar`s (`ifé`, `or量`,
    ///    `divé`, `then_α`, `eq·1`) are parsed as `ExprAst::Path` rather than split into keywords
    ///    or infix operators.
    /// 3. Invalid `NameStartChar` characters (`0`, `-`, `U+00D7` `×`, `U+00F7` `÷`, and
    ///    `U+00B7` `·`) are rejected at segment start.
    ///
    /// # Normative References
    ///
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (`NameStartChar`, `NameChar`)
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
    #[test]
    fn test_unicode_xml_ncname_in_expressions() {
        // Valid Unicode XML 1.0 NCNames in paths, variables, and function arguments
        for valid_expr in [
            // Latin accented `NameChar` (`é`).
            "{ ../température }",
            // CJK ideograph (`NameStartChar` U+4E00..U+9FFF).
            "{ ../量 }",
            // Prefixed variable using Unicode in both prefix and local name.
            "{ $préfixe:élément }",
            // Unicode path segment passed as argument to `fn:string-length`.
            "{ fn:string-length(../donnée) }",
            // Keyword-prefixed Unicode identifiers must parse as paths, not keywords/operators
            // `if` + `é` must not tokenize as conditional `if`.
            "{ ../ifé }",
            // `or` + `量` must not tokenize as logical `or`.
            "{ ../or量 }",
            // `div` + `é` must not tokenize as arithmetic `div`.
            "{ ../divé }",
            // `then` + `_α` must not tokenize as conditional `then`.
            "{ ../then_α }",
            // `eq` + `·1` (`U+00B7` middle dot is a valid XML `NameChar`).
            "{ ../eq·1 }",
        ] {
            // Act: parse braced expression and assert success.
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
            // ASCII digit `0` is `NameChar` only, invalid at start.
            "{ ../0foo }",
            // ASCII hyphen `-` is `NameChar` only, invalid at start.
            "{ ../-foo }",
            "{ ../×bar }", // U+00D7 multiplication sign (excluded in XML NameStartChar)
            "{ ../÷bar }", // U+00F7 division sign (excluded in XML NameStartChar)
            "{ ../·bar }", // U+00B7 middle dot (valid NameChar, invalid NameStartChar)
        ] {
            // Assert: parser rejects invalid leading `NCName` characters.
            assert!(
                parse_expr(invalid_expr).is_err(),
                "expected invalid XML NCName expression to fail: {invalid_expr}"
            );
        }
    }
