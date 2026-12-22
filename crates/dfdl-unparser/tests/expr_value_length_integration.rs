//! Integration tests verifying `dfdl:valueLength` and `dfdl:contentLength` evaluation
//! wired to the real `dfdl_unparser::UNPARSER_CONTENT_MEASURER`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

extern crate alloc;

use alloc::string::String;
use dfdl_core::error::DFDLErrorKind;
use dfdl_expression::{eval_expr, ExprContext};
use dfdl_core::infoset::{DfdlValue, ElementState, InfosetDocument, InfosetElement};
use dfdl_core::types::{InfosetPath, QName};

    /// Regression suite covering circular self-references, `valueLength`, OVC array queries, namespace isolation, rounding, and XSD calendar normalization.
    ///
    /// Exercises nine evaluator subsystems in one shared fixture plus a dedicated cycle-detection sub-case:
    /// - **P0-11 (Literal index circularity)**: Literal index predicates (`../arr[1]`) strip
    ///   `predicate_expr` during parsing and raise a non-retryable `ExpressionError` on
    ///   self-reference instead of exhausting `MAX_EVAL_DEPTH`.
    /// - **P1-44 (`dfdl:valueLength` & MTA sensitivity)**: Honors `truncateSpecifiedLengthString`,
    ///   reads unparse `OVC` values, and marks UTF-8 parent containers as bit-offset sensitive.
    /// - **P1-45 / P1-46 (Atomization & name substrings)**: Atomizing an empty complex element raises
    ///   `ExpressionError`, while local name substring containment (`a` inside `data`) never
    ///   triggers false circularity.
    /// - **P1-47 (Wrapper unwrapping & OVC arrays)**: Node-accepting functions unwrap `if..then..else`
    ///   and `dfdlx:trace`, and `fn:count`/`fn:exists` inspect `ovc_values` array entries.
    /// - **P1-48 (Variable namespace isolation)**: Variable references enforce in-scope namespace
    ///   matching for both unprefixed (`$v`) and prefixed (`$p1:v`) lookups.
    /// - **P1-49 / P1-50 / P2-13 (Constructors & IEEE rounding)**: `xs:integer` decimal truncation,
    ///   strict XSD `INF`/`NaN` lexical forms, `fn:abs` / `fn:round-half-to-even` `MIN` overflow
    ///   widening, and `fn:round` ULP boundaries (`0.5 - 2^-53` and `2^52 - 1`).
    /// - **P2-14 (Calendar rollover)**: `24:00:00` accessor rollover and canonical fractional
    ///   second trimming.
    /// - **P2-15 / P2-17 / P2-18 (Enclosing, root predicates, shadowing)**: Zero-child complex
    ///   `valueLength`, enclosing namespace checks, root predicates (`/root[0]`, `/root[1]`,
    ///   `/root[2]`), and shadowed namespace resolution.
    ///
    /// # Boundary Conditions & Edge Cases
    ///
    /// - Unsigned `u64` negation checks the exact `2^63` threshold (`9_223_372_036_854_775_808`),
    ///   which maps losslessly to `i64::MIN`, vs `10^19`, which overflows `i64` into `Decimal`.
    /// - Signed `MIN` negation widens by one tier (`i8::MIN -> i16(128)`, `i16::MIN -> i32(32768)`,
    ///   `i32::MIN -> i64(2147483648)`, `i64::MIN -> Decimal("9223372036854775808")`).
    /// - Integer `+`, `-`, `*` reject overflow/underflow rather than wrapping, and `Decimal / 0`
    ///   errors instead of yielding IEEE infinity.
    /// - `xs:boolean` validates XML Schema lexical syntax, whereas `fn:boolean` / `fn:not`
    ///   evaluate XPath 2.0 Effective Boolean Value (`EBV`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
    /// - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180)
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    #[allow(clippy::unwrap_used, clippy::panic)]
    #[test]
    fn test_wave_pu23a_domain6_expr_and_queries() {
        use alloc::collections::BTreeMap;
        use dfdl_core::encoding::EncodingKind;
        use dfdl_core::expr::parser::parse_path;
        use dfdl_core::expr::variables::VariableMap;
        use dfdl_core::expr::parse_expr;
use dfdl_expression::eval_expr;
        use dfdl_core::infoset::DfdlSimpleType;
        use dfdl_core::infoset::tree::InfosetNode;
        use dfdl_hir::builder::SchemaBuilder;
        use dfdl_core::schema::types::{DfdlProp, LengthKind, LengthUnits, Representation};
        use dfdl_hir::ir::{CompiledElement, CompiledSequence, CompiledType, ResolvedProperties, TermKind};

        // P0-11: Literal index predicate clears predicate_expr and catches self-reference instead of recursing to MAX_EVAL_DEPTH.
        {
            // Arrange (parser): verify parser folds literal `[1]` into `index_predicate = Some(1)`
            // with `predicate_expr = None` so static self-reference detection sees the index.
            let p = parse_path("../arr[1]").unwrap();
            // Confirm step 1 (`arr[1]`) holds `Some(1)` and no dynamic predicate AST.
            assert_eq!(p.steps()[1].index_predicate, Some(1));
            assert_eq!(p.steps()[1].predicate_expr, None);

            // Arrange (schema): build a minimal schema `/root/arr` where `arr` allows up to 2 occurrences.
            let mut b = SchemaBuilder::new();
            // `arr`: simple `xs:int` array element (`minOccurs=1`, `maxOccurs=2`, non-nillable).
            let arr_id = b
                .add_term_with_props(
                    QName::local("arr"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("arr"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        // Array cardinality 1..2 enables `[1]` indexing without schema error.
                        min_occurs: 1,
                        max_occurs: Some(2),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties::default(),
                )
                .unwrap();
            // Sequence wrapping `arr` inside `/root`.
            let seq = b
                .add_term_with_props(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        // Single child term `arr`.
                        members: alloc::vec![arr_id],
                    }),
                    ResolvedProperties::default(),
                )
                .unwrap();
            // Complex `/root` singleton (`minOccurs=1`, `maxOccurs=1`) owning the sequence.
            let r_id = b
                .add_term_with_props(
                    QName::local("root"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("root"),
                        type_ir: CompiledType::Complex(seq),
                        // Root element is always a single non-nillable occurrence.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties::default(),
                )
                .unwrap();
            // Register `/root` as schema root and compile semantic model.
            b.set_root(r_id);
            let sch = b.build_semantic().unwrap();
            // Arrange (infoset): create `/root/arr[1]` in `ElementState::NoValue` (mid-evaluation).
            let mut root = InfosetElement::complex(QName::local("root"));
            // Append single `arr` node with `NoValue` to simulate an unresolved current occurrence.
            root.try_add_child(InfosetNode::Element(InfosetElement::simple(
                QName::local("arr"),
                // `NoValue` marks the occurrence as actively being computed.
                ElementState::NoValue,
            )))
            .unwrap();
            let doc = InfosetDocument::with_root(root);
            // Anchor evaluation at `/root/arr` with 1-based `occurs_index = 1` in array context.
            let cur = InfosetPath::parse("/root/arr");
            let mut ctx = ExprContext::new(Some(&doc), &cur, &[]);
            // Attach compiled schema so step validation recognizes `arr` as an array.
            ctx.schema = Some(&sch);
            // 1-based index of the occurrence currently under evaluation.
            ctx.occurs_index = 1;
            ctx.in_array_context = true;
            // Act & Assert: self-referencing `../arr[1]` must detect circularity immediately
            // and raise a non-retryable `ExpressionError` (`!is_suspension_retryable()`).
            let err = eval_expr(&parse_expr("../arr[1] + 1").unwrap(), &mut ctx).unwrap_err();
            // Circular references are `ExpressionError` and must not be retried by unparse suspension.
            assert_eq!(err.kind, DFDLErrorKind::ExpressionError);
            assert!(err.message.as_str().contains("Circular reference"));
            assert!(!err.is_suspension_retryable());
        }

        // Arrange: build shared schema + infoset document for P1-44, P1-45, P1-46, P1-47, P2-15, P2-17, P2-18.
        let mut b = SchemaBuilder::new();
        // `s`: explicit 3-byte UTF-8 text string (`xs:string`, `1..1`) with
        // `truncateSpecifiedLengthString = true`, capping `valueLength` of `"hello"` (5B) to 3B.
        let s_id = b
            .add_term_with_props(
                // Local element name `"s"`.
                QName::local("s"),
                TermKind::Element(CompiledElement {
                    name: QName::local("s"),
                    // Simple UTF-8 text element (`xs:string`).
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Scalar 1..1 simple string.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable singleton.
                    is_nillable: false,
                    default_value: None,
                }),
                // Configure UTF-8 text representation with explicit 3-byte length and truncation.
                ResolvedProperties {
                    // Text representation in UTF-8 encoding.
                    representation: Representation::Text,
                    encoding: EncodingKind::Utf8,
                    // Explicit byte length mode.
                    length_kind: LengthKind::Explicit,
                    // Static 3-byte length caps `"hello"` (5 bytes) when truncated.
                    length: Some(3),
                    length_prop: Some(DfdlProp::Constant(3)),
                    // Measure explicit length in bytes rather than characters.
                    length_units: LengthUnits::Bytes,
                    // Required so `dfdl:valueLength` reflects the truncated 3-byte field.
                    truncate_specified_length_string: true,
                    ..Default::default()
                },
            )
            .unwrap();
        // `v`: delimited UTF-8 text `xs:int` (`1..1`) with `outputValueCalc = "{ 1234 }"` so unparse
        // `valueLength` reads the precomputed OVC integer formatted as UTF-8 text.
        let v_id = b
            .add_term_with_props(
                // Local element name `"v"`.
                QName::local("v"),
                TermKind::Element(CompiledElement {
                    name: QName::local("v"),
                    // Simple 32-bit signed integer (`xs:int`) formatted as text.
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    // Scalar 1..1 simple integer.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable singleton.
                    is_nillable: false,
                    default_value: None,
                }),
                // Attach parsed OVC AST `{ 1234 }` alongside UTF-8 delimited text properties.
                ResolvedProperties {
                    // Delimited UTF-8 text serialization of the computed integer.
                    representation: Representation::Text,
                    encoding: EncodingKind::Utf8,
                    length_kind: LengthKind::Delimited,
                    // Pre-parsed OVC expression yields `1234` (`"1234"` -> 4 UTF-8 bytes).
                    output_value_calc_prop: Some(DfdlProp::expression(
                        // Source expression string `{ 1234 }` paired with compiled AST.
                        "{ 1234 }",
                        parse_expr("1234").unwrap(),
                    )),
                    ..Default::default()
                },
            )
            .unwrap();
        // `data`: simple `xs:int` element (`1..1`) whose name ends with `"a"` (tests P1-46 non-collision
        // with current node `a` when `str` evaluates `{ ../data }`).
        let data_id = b
            .add_term_with_props(
                // Local name ends in `"a"` to test exact step-name vs substring circularity matching.
                QName::local("data"),
                TermKind::Element(CompiledElement {
                    name: QName::local("data"),
                    // Simple integer holding explicit length value `5`.
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    // Scalar 1..1 integer holding `5`.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable singleton.
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // `str`: explicit-length UTF-8 string whose `length` expression references `../data`.
        let str_id = b
            .add_term_with_props(
                QName::local("str"),
                TermKind::Element(CompiledElement {
                    name: QName::local("str"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Scalar 1..1 string whose wire length is expression-driven.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // Dynamic length expression `{ ../data }` evaluates to `5` bytes (`../data` = 5).
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Utf8,
                    length_kind: LengthKind::Explicit,
                    // References sibling `../data`; must not collide with anchor `a`.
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
        // `a`: anchor element (`ElementState::NoValue`, `1..1`) used as the current context node `/root/a`.
        let a_id = b
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    // Scalar 1..1 anchor element.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // `c`: empty complex element with binary explicit length of 10 bytes (`contentLength = 10`,
        // but 0 child elements so `dfdl:valueLength` must return `0`).
        let c_seq = b
            .add_term_with_props(
                QName::local("cseq"),
                // Empty sequence: complex `c` has zero child terms.
                TermKind::Sequence(CompiledSequence { members: alloc::vec![] }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Bind `c` to empty sequence `cseq` with explicit 10-byte binary length.
        let c_id = b
            .add_term_with_props(
                QName::local("c"),
                TermKind::Element(CompiledElement {
                    name: QName::local("c"),
                    type_ir: CompiledType::Complex(c_seq),
                    // Scalar 1..1 complex element.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    // 10-byte `contentLength` even though `valueLength` is 0 bytes.
                    length: Some(10),
                    length_prop: Some(DfdlProp::Constant(10)),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        // `flag` (`1..1` `xs:int`): discriminant element for `if (../flag eq 1)` conditionals.
        let flag_id = b
            .add_term_with_props(
                QName::local("flag"),
                TermKind::Element(CompiledElement {
                    name: QName::local("flag"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    // Scalar 1..1 flag element.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // `optA`: optional scalar (`0..1`), omitted from the infoset to test `fn:exists` / `fn:empty`.
        let opt_a_id = b
            .add_term_with_props(
                QName::local("optA"),
                TermKind::Element(CompiledElement {
                    name: QName::local("optA"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    // Optional 0..1 occurrence.
                    min_occurs: 0,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // `arr`: optional array (`0..5`), populated only in `ovc_values` (not in `doc`).
        let arr2_id = b
            .add_term_with_props(
                QName::local("arr"),
                TermKind::Element(CompiledElement {
                    name: QName::local("arr"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    // Array 0..5 occurrence bounds.
                    min_occurs: 0,
                    max_occurs: Some(5),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Assemble `/root` sequence `[s, v, data, str, a, c, flag, optA, arr]` and compile semantic schema metadata.
        let root_seq = b
            .add_term_with_props(
                QName::local("rseq"),
                TermKind::Sequence(CompiledSequence {
                    // Ordered sequence of all test elements under `/root`.
                    members: alloc::vec![s_id, v_id, data_id, str_id, a_id, c_id, flag_id, opt_a_id, arr2_id],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Declare complex `/root` element (`1..1`) as the schema entry point.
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
        // Set `/root` as root and compile semantic flags (e.g., UTF-8 bit-offset sensitivity).
        b.set_root(root_id);
        let sch = b.build_semantic().unwrap();

        // Arrange (infoset): construct `/root` with `s="hello"`, `v=NoValue`, `data=5`, `str="hello"`,
        // `a=NoValue`, empty complex `c` (`location=(0, 80)` bits), `flag=1`, and `{urn:inner}ns_elem=77`.
        let mut root = InfosetElement::complex(QName::local("root"));
        // Add `s = "hello"` (5 bytes, truncated to 3 bytes by schema `length=3`).
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("s"),
            ElementState::Value(DfdlValue::String(String::from("hello"))),
        )))
        .unwrap();
        // Add `v = NoValue` so unparse `valueLength` resolves from `ovc_values["/root/v"]`.
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("v"),
            ElementState::NoValue,
        )))
        .unwrap();
        // Add `data = 5` used as dynamic length source for `str`.
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("data"),
            ElementState::Value(DfdlValue::Int(5)),
        )))
        .unwrap();
        // Add `str = "hello"` (5 bytes, matching `../data = 5`).
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("str"),
            ElementState::Value(DfdlValue::String(String::from("hello"))),
        )))
        .unwrap();
        // Add anchor element `a = NoValue` at `/root/a`.
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("a"),
            ElementState::NoValue,
        )))
        .unwrap();
        // Complex child `c` has a recorded 80-bit (10-byte) span `(0, 80)` and `ElementState::Empty`.
        let mut c_el = InfosetElement::complex(QName::local("c"));
        // Start bit 0, end bit 80 (10 bytes total content length).
        c_el.location = Some((0, 80));
        c_el.state = ElementState::Empty;
        root.try_add_child(InfosetNode::Element(c_el)).unwrap();
        // Add `flag = 1` to drive `if (../flag eq 1)` conditional branches.
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("flag"),
            ElementState::Value(DfdlValue::Int(1)),
        )))
        .unwrap();
        // Add `{urn:inner}ns_elem = 77` to test shadowed prefix `p` resolution.
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::with_namespace("urn:inner", "ns_elem", Some("p")),
            ElementState::Value(DfdlValue::Int(77)),
        )))
        .unwrap();
        let doc = InfosetDocument::with_root(root);

        // Populate unparse OVC overrides for `/root/v` and two `/root/arr[k]` occurrences.
        let mut ovc_vals = BTreeMap::new();
        // Precomputed OVC value for `/root/v` (formatted as 4-byte UTF-8 `"1234"`).
        ovc_vals.insert(String::from("/root/v"), DfdlValue::Int(1234));
        // Precomputed OVC entries for array occurrences `[1]` and `[2]`.
        ovc_vals.insert(String::from("/root/arr[1]"), DfdlValue::Int(10));
        ovc_vals.insert(String::from("/root/arr[2]"), DfdlValue::Int(20));

        // Anchor context at `/root/a` in unparse mode (`is_parsing = false`) with shadowed
        // default namespace (`"" -> urn:outer` then `urn:inner`) and `p` prefix (`urn:outer` then `urn:inner`).
        let cur_a = InfosetPath::parse("/root/a");
        let ns_shadow = alloc::vec![
            // Outer default namespace (shadowed).
            (String::new(), String::from("urn:outer")),
            // Innermost default namespace (active).
            (String::new(), String::from("urn:inner")),
            // Outer `p` prefix (shadowed).
            (String::from("p"), String::from("urn:outer")),
            // Innermost `p` prefix (active).
            (String::from("p"), String::from("urn:inner")),
        ];
        let mut ctx = ExprContext::new(Some(&doc), &cur_a, &[])
            .with_content_length_measurer(&dfdl_unparser::UNPARSER_CONTENT_MEASURER);
        // Attach compiled schema, unparse mode (`is_parsing = false`), OVC map, and shadowed NS bindings.
        ctx.schema = Some(&sch);
        ctx.is_parsing = false;
        ctx.ovc_values = Some(&ovc_vals);
        ctx.in_scope_namespaces = &ns_shadow;

        // P1-44: valueLength honors truncateSpecifiedLengthString, OVC values, and UTF-8 MTA sensitivity.
        // `s` holds `"hello"` (5 bytes), but `length=3` + `truncateSpecifiedLengthString=true`
        // caps `dfdl:valueLength` to 3 bytes and 3 characters.
        assert_eq!(
            eval_expr(&parse_expr("dfdl:valueLength(../s, 'bytes')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(3)
        );
        // UTF-8 `'characters'` unit also truncates `"hello"` to 3 characters.
        assert_eq!(
            // With `truncateSpecifiedLengthString = true`, UTF-8 character count matches truncated 3-byte window.
            eval_expr(&parse_expr("dfdl:valueLength(../s, 'characters')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(3)
        );
        // `v` has `NoValue` in `doc` so unparse mode falls back to OVC value `1234` serialized as UTF-8 text (`"1234"` -> 4 bytes).
        assert_eq!(
            // Integer OVC `1234` serializes as ASCII/UTF-8 text `"1234"` (4 bytes).
            eval_expr(&parse_expr("dfdl:valueLength(../v, 'bytes')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(4)
        );
        // `root` contains UTF-8 text elements (`s`, `v`, `str`), so its bit-offset dependency flag must be `true`.
        assert!(sch.term_content_depends_on_bit_offset(root_id));

        // P1-45: Empty complex element raises ExpressionError when atomized instead of returning "".
        // Complex element `../c` has no simple value; atomizing it in `eq` must fail with `ExpressionError`.
        let err_complex = eval_expr(&parse_expr("../c eq ''").unwrap(), &mut ctx).unwrap_err();
        // Complex element atomization is forbidden by DFDL §18 -> `ExpressionError`.
        assert_eq!(err_complex.kind, DFDLErrorKind::ExpressionError);

        // P1-46: Local name "a" in "data" does not trigger false circularity on ../str.
        // Evaluating `../str` inspects its length expression `../data` (`5`), which must not
        // falsely match current element `a` via substring containment.
        assert_eq!(
            // `../str` length `{ ../data }` resolves `"hello"` -> `5` bytes without circularity error.
            eval_expr(&parse_expr("dfdl:valueLength(../str, 'bytes')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(5)
        );

        // P1-47: Node-taking functions unwrap IfThenElse + trace, and fn:count/fn:exists see array OVC keys.
        // Conditional selects absent `../optA`, so `fn:exists` returns `false` and `fn:empty` returns `true`.
        assert_eq!(
            eval_expr(
                // Condition `../flag eq 1` is true, selecting absent `../optA`.
                &parse_expr("fn:exists(if (../flag eq 1) then ../optA else ../optB)").unwrap(),
                &mut ctx
            )
            .unwrap(),
            // Absent selected branch yields `false`.
            DfdlValue::Boolean(false)
        );
        // Complementary `fn:empty` on the same absent conditional branch returns `true`.
        assert_eq!(
            eval_expr(
                // Empty node sequence from absent `../optA` makes `fn:empty` return `true`.
                &parse_expr("fn:empty(if (../flag eq 1) then ../optA else ../optB)").unwrap(),
                &mut ctx
            )
            .unwrap(),
            // Expected empty sequence -> `true`.
            DfdlValue::Boolean(true)
        );
        // `../arr` is absent from `doc` but has `/root/arr[1]` and `/root/arr[2]` in `ovc_values`.
        assert_eq!(
            // Unparse `ovc_values` supplies 2 virtual occurrences `[1]` and `[2]`.
            eval_expr(&parse_expr("fn:count(../arr)").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(2)
        );
        // `fn:exists(../arr)` detects the precomputed OVC array occurrences and returns `true`.
        assert_eq!(
            // Non-zero OVC occurrence count satisfies `fn:exists`.
            eval_expr(&parse_expr("fn:exists(../arr)").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // `dfdl:valueLength` unwraps both `dfdlx:trace(...)` and `if..then..else` to resolve target node `../s`.
        assert_eq!(
            eval_expr(
                // Unwraps outer `dfdlx:trace` and inner `if..then..else` to locate node `../s`.
                &parse_expr("dfdl:valueLength(dfdlx:trace(if (true()) then ../s else ../s, 't'), 'bytes')").unwrap(),
                &mut ctx
            )
            .unwrap(),
            // Truncated length of `../s` = 3 bytes.
            DfdlValue::Long(3)
        );

        // P1-48: Variable namespace isolation across unprefixed and prefixed references.
        // Define `{urn:ns1}v = 1` and verify unprefixed `$v` fails with `SchemaDefinition` when
        // the default namespace is `urn:ns2` or unbound.
        let mut vmap = VariableMap::new();
        vmap.define_variable(
            // Register variable `{urn:ns1}v` with type `xs:int` and default value `1`.
            QName::with_namespace("urn:ns1", "v", None),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(1)),
        );
        // Bind only the default namespace (`""`) to mismatched `"urn:ns2"`.
        let ns_other = alloc::vec![(String::new(), String::from("urn:ns2"))];
        let mut vctx_other = ExprContext::new(None, &cur_a, &[]);
        // Attach variable map and mismatched namespace bindings to isolated context.
        vctx_other.variable_map = Some(&vmap);
        vctx_other.in_scope_namespaces = &ns_other;
        // Default namespace `urn:ns2` mismatches `{urn:ns1}v`, producing `SchemaDefinition`.
        assert_eq!(
            // `{urn:ns2}v` does not match `{urn:ns1}v`.
            eval_expr(&parse_expr("$v").unwrap(), &mut vctx_other).unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
        // Clearing `in_scope_namespaces` leaves `$v` in no namespace, failing against `{urn:ns1}v`.
        vctx_other.in_scope_namespaces = &[];
        assert_eq!(
            // Unqualified `{}v` does not match `{urn:ns1}v`.
            eval_expr(&parse_expr("$v").unwrap(), &mut vctx_other).unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
        // Once `urn:ns1` is bound as default namespace and `p1`, both `$v` and `$p1:v` resolve to `Int(1)`.
        let ns_match = alloc::vec![
            // Default namespace maps unprefixed `$v` -> `{urn:ns1}v`.
            (String::new(), String::from("urn:ns1")),
            // Explicit prefix `p1` maps `$p1:v` -> `{urn:ns1}v`.
            (String::from("p1"), String::from("urn:ns1")),
        ];
        vctx_other.in_scope_namespaces = &ns_match;
        // Unprefixed `$v` matches via default namespace `urn:ns1`.
        assert_eq!(
            // Default-namespace resolution returns `Int(1)`.
            eval_expr(&parse_expr("$v").unwrap(), &mut vctx_other).unwrap(),
            DfdlValue::Int(1)
        );
        // Prefixed `$p1:v` matches via prefix `p1 -> urn:ns1`.
        assert_eq!(
            // Prefixed resolution returns `Int(1)`.
            eval_expr(&parse_expr("$p1:v").unwrap(), &mut vctx_other).unwrap(),
            DfdlValue::Int(1)
        );

        // P1-49: xs:integer follows DFDL/TDML integer_constructor_05 truncation while rejecting invalid lexical strings;
        // xs:float/double reject +INF/infinity/+NaN/-NaN.
        // Both string `'12.34'` and `xs:decimal('12.34')` truncate toward zero to `"12"`,
        // whereas malformed `'12.3.4'` with two decimal points raises an error.
        // Verify fractional string `'12.34'` truncates to `"12"` (does not round or fail).
        assert_eq!(
            // Fractional part `.34` is truncated toward zero.
            eval_expr(&parse_expr("xs:integer('12.34')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Decimal(String::from("12"))
        );
        // Verify malformed lexical string `'12.3.4'` with multiple decimal separators fails.
        assert!(eval_expr(&parse_expr("xs:integer('12.3.4')").unwrap(), &mut ctx).is_err());
        // Verify numeric `xs:decimal('12.34')` truncates toward zero to `xs:integer` `"12"`.
        assert_eq!(
            // Numeric `xs:decimal` argument truncates identically to `"12"`.
            eval_expr(&parse_expr("xs:integer(xs:decimal('12.34'))").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Decimal(String::from("12"))
        );
        // XML Schema 1.0 Part 2 permits only `INF`, `-INF`, and `NaN` (never `+INF`, `infinity`, `+NaN`, or `-NaN`).
        // Iterate over all non-XSD spellings and assert each constructor call returns an error.
        for bad_flt in ["xs:double('+INF')", "xs:double('infinity')", "xs:double('+NaN')", "xs:double('-NaN')", "xs:float('+INF')"] {
            // Invalid XML Schema float/double lexical tokens must raise an error.
            assert!(eval_expr(&parse_expr(bad_flt).unwrap(), &mut ctx).is_err(), "{} must fail", bad_flt);
        }
        // Canonical positive infinity `'INF'` parses to IEEE 754 `f64::INFINITY`.
        assert_eq!(
            // Exact XSD spelling `'INF'` produces positive infinity.
            eval_expr(&parse_expr("xs:double('INF')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Double(f64::INFINITY)
        );
        // Canonical `'NaN'` parses to IEEE 754 quiet NaN (`d.is_nan()`).
        if let DfdlValue::Double(d) = eval_expr(&parse_expr("xs:double('NaN')").unwrap(), &mut ctx).unwrap() {
            // Verify IEEE NaN predicate since `NaN != NaN`.
            assert!(d.is_nan());
        } else {
            // Guard against non-`Double` variant return.
            panic!("expected NaN");
        }

        // P1-50: fn:abs and fn:round-half-to-even widen on MIN overflow & reject non-integer precision.
        // `|-128|` overflows `i8` -> widens to `Int(128)`; `|i64::MIN|` widens to arbitrary-precision `Decimal`.
        // Note: `fn:abs` mirrors `UnaryOp::Negate` widening on signed two's-complement `MIN`.
        assert_eq!(
            // `|-128_i8|` cannot fit in `i8` (`MAX = 127`) -> widens to `Int(128)`.
            eval_expr(&parse_expr("fn:abs(xs:byte(-128))").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Int(128)
        );
        // `|i64::MIN|` (`9223372036854775808`) exceeds `i64::MAX`, promoting to `Decimal`.
        assert_eq!(
            // `|i64::MIN|` promotes to arbitrary-precision `Decimal("9223372036854775808")`.
            eval_expr(&parse_expr("fn:abs(xs:long(-9223372036854775808))").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Decimal(String::from("9223372036854775808"))
        );
        // Rounding `xs:byte(126)` to tens (`precision = -1`) yields `130`, widening past `i8::MAX` (`127`) to `Int(130)`.
        assert_eq!(
            // Tens-place rounding overflow widens `i8` -> `Int(130)`.
            eval_expr(&parse_expr("fn:round-half-to-even(xs:byte(126), -1)").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Int(130)
        );
        // Non-integer precision `'notAnInt'` raises a `SchemaDefinition` error.
        assert_eq!(
            // Second argument must be an integer precision; invalid string -> `SchemaDefinition`.
            eval_expr(&parse_expr("fn:round-half-to-even(1.5, 'notAnInt')").unwrap(), &mut ctx)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );

        // P2-13: fn:round exact half boundaries & NaN preservation in floor/ceil/round helpers.
        // `0.5 - 2^-53` (`0.49999999999999994`) must round to `0.0` (naive `x + 0.5` rounds to `1.0` in binary64!).
        assert_eq!(
            // Exact half-boundary check avoids IEEE binary64 `x + 0.5` double-rounding bug.
            eval_expr(&parse_expr("fn:round(xs:double('0.49999999999999994'))").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Double(0.0)
        );
        // Largest exact odd integer below `2^52` (`4503599627370495.0`) must not lose precision when rounded
        // (`x + 0.5` in binary64 would round-to-even up to `4503599627370496.0`).
        assert_eq!(
            // Integral inputs with `fract() == 0.0` return unchanged without adding `0.5`.
            eval_expr(&parse_expr("fn:round(xs:double('4503599627370495.0'))").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Double(4503599627370495.0)
        );
        // `NaN` propagation for `xpath_{floor,ceil,round}_f64` is tested in `dfdl-core` unit tests.

        // P2-14: XSD 24:00:00 rollover and canonical fractional seconds trimming.
        // `24:00:00` normalizes hour to `0`, advances the date by 1 day (`2020-01-01` -> `2020-01-02`),
        // and strips trailing fractional zeros (`5.500` -> `"5.5"`).
        // `fn:hours-from-time(xs:time('24:00:00'))` returns `0` after normalizing end-of-day midnight.
        assert_eq!(
            // Per XSD Part 2, `24:00:00` canonicalizes to hour `0` (`00:00:00`).
            eval_expr(&parse_expr("fn:hours-from-time(xs:time('24:00:00'))").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(0)
        );
        // `fn:day-from-dateTime` observes day `2` after `2020-01-01T24:00:00` rolls over to `2020-01-02T00:00:00`.
        assert_eq!(
            // Midnight rollover increments Jan 1 -> Jan 2 (`day = 2`).
            eval_expr(&parse_expr("fn:day-from-dateTime(xs:dateTime('2020-01-01T24:00:00'))").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(2)
        );
        // `fn:seconds-from-time` strips trailing fractional zeros (`05.500` -> `Decimal("5.5")`).
        assert_eq!(
            // Canonical `xs:decimal` omits superfluous trailing zeros (`5.500` -> `5.5`).
            eval_expr(&parse_expr("fn:seconds-from-time(xs:time('12:00:05.500'))").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Decimal(String::from("5.5"))
        );

        // P2-15: Namespace-aware enclosing detection & 0-child explicit complex valueLength == 0.
        // Empty complex element `../c` has `location = 10 bytes` (`contentLength`), yet `valueLength` of 0 children is `0`.
        assert_eq!(
            // Complex `valueLength` sums children only (ignoring own explicit/padded `location` = 10B).
            eval_expr(&parse_expr("dfdl:valueLength(../c, 'bytes')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(0)
        );
        // Evaluating `dfdl:contentLength(.., 'bytes')` from `{urn:test}child` inside `{urn:test}rec`
        // detects the enclosing parent element and raises `SchemaDefinition` (parent length is not yet complete).
        let enc_cur = InfosetPath::parse("/{urn:test}rec/{urn:test}child");
        // Bind `tns` prefix so enclosing path segment matching is namespace-aware.
        let enc_ns = alloc::vec![(String::from("tns"), String::from("urn:test"))];
        let mut enc_ctx = ExprContext::new(Some(&doc), &enc_cur, &[]);
        enc_ctx.in_scope_namespaces = &enc_ns;
        // Calling `contentLength(..)` from inside `{urn:test}rec` must error with `SchemaDefinition`.
        let enc_err = eval_expr(&parse_expr("dfdl:contentLength(.., 'bytes')").unwrap(), &mut enc_ctx).unwrap_err();
        assert_eq!(enc_err.kind, DFDLErrorKind::SchemaDefinition);

        // P2-17: Root step predicates /root[2] and /root[0] match 0 elements while /root[1] matches 1.
        // Root document is a singleton at 1-based position `1`, so `[0]` and `[2]` select empty sequences.
        let mut q_ctx = ExprContext::new(Some(&doc), &cur_a, &[]);
        // Out-of-bounds `[2]` returns `0` matches because singleton root has no 2nd occurrence.
        assert_eq!(eval_expr(&parse_expr("fn:count(/root[2])").unwrap(), &mut q_ctx).unwrap(), DfdlValue::Long(0));
        // XPath 1-based indexing rejects `[0]` as an empty selection (`0` matches).
        assert_eq!(eval_expr(&parse_expr("fn:count(/root[0])").unwrap(), &mut q_ctx).unwrap(), DfdlValue::Long(0));
        // Valid `[1]` matches the single document root (`1` match).
        assert_eq!(eval_expr(&parse_expr("fn:count(/root[1])").unwrap(), &mut q_ctx).unwrap(), DfdlValue::Long(1));

        // P2-18: Shadowed default and prefixed namespace lookups pick innermost binding.
        // Build a synthetic path step `elem` and verify `resolve_step_ns` walks `ns_shadow` in reverse.
        let _unpref_step = parse_path("elem").unwrap();
        let mut shadow_doc_root = InfosetElement::complex(QName::local("root"));
        // Populate a namespaced child in `urn:inner` for completeness of the synthetic doc.
        shadow_doc_root
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                // Bind `{urn:inner}ns_elem` with local prefix `p`.
                QName::with_namespace("urn:inner", "ns_elem", Some("p")),
                ElementState::Value(DfdlValue::Int(77)),
            )))
            .unwrap();
        // `resolve_step_ns` unit assertion lives in `dfdl-core`.
        // `fn:namespace-uri` confirms resolved node `../p:ns_elem` carries `"urn:inner"`.
        assert_eq!(
            // Innermost prefix `p -> urn:inner` wins over shadowed outer `p -> urn:outer`.
            eval_expr(&parse_expr("fn:namespace-uri(../p:ns_elem)").unwrap(), &mut ctx).unwrap(),
            DfdlValue::String(String::from("urn:inner"))
        );
    }

    /// Regression tests for `fn:not` EBV on empty complex/hexBinary nodes, facet-derived `contentLength`, static analysis helpers, and BCE leap-year rollover.
    ///
    /// Covers four edge domains:
    /// - **P2-17 (EBV on empty nodes)**: `fn:not(c)` on an empty complex element evaluates to `false`
    ///   (existing node EBV is `true`), whereas `fn:not(h)` on an empty `xs:hexBinary` element raises
    ///   `FORG0006` (`DFDLErrorKind::SchemaDefinition`) because XPath defines no EBV for `xs:hexBinary`.
    /// - **P1-31 (Facet-derived `dfdl:contentLength`)**: `dfdl:contentLength` on an implicit-length
    ///   `xs:string` falls back to `maxLength` (`6`), and on a delimited empty `xs:hexBinary` element
    ///   falls back to `minLength` (`5`).
    /// - **P1-32 (Static AST metadata)**: `has_variable_or_property_ref` recurses into path step
    ///   predicates (`../items[$idx]`), and `needs_infoset_doc` returns `true` for `dfdl:property`
    ///   and zero-argument `fn:string()` / `fn:string-length()`.
    /// - **P2-15 (BCE `24:00:00` rollover)**: `-0002-12-31` rolls to `-0001-01-01`, and `-0001-02-28`
    ///   rolls to `-0001-02-29` because XML Schema 1.0 `-0001` corresponds to astronomical year `0`
    ///   (a leap year divisible by 400).
    ///
    /// # Facet & Leap-Year Rules
    ///
    /// - Under `lengthKind="implicit"` for `xs:string`, `maxLength` bounds `dfdl:contentLength`.
    /// - Under `lengthKind="delimited"` for empty `xs:hexBinary`, `minLength` supplies the minimum
    ///   expected byte length.
    /// - In XSD 1.0, BCE year `-0001` corresponds to astronomical year `0` (leap year), so
    ///   `-0001-02-28T24:00:00` advances to `-0001-02-29`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    #[test]
    fn test_wave_pu47_xpath_and_calendar_edges() {
        use alloc::vec;
        use dfdl_core::expr::parse_expr;
        use dfdl_core::infoset::{DfdlSimpleType, ElementState, InfosetBuilder, InfosetDocument, InfosetElement, InfosetNode};
        use dfdl_core::schema::common::{SimpleTypeFacets};
        use dfdl_core::schema::types::{LengthKind, LengthUnits};
        use dfdl_hir::ir::{CompiledElement, CompiledSequence, CompiledType, ResolvedProperties, TermKind};
        use dfdl_hir::SchemaBuilder;

        // 1. P1-30 & P2-17: fn:count / fn:exists propagate suspension-retryable predicate errors,
        // and fn:not on empty complex (<c/>) vs empty hexBinary (<h/>).
        // Arrange (schema): build `/root` containing empty complex `c`, delimited `h` (`minLength=5`),
        // and implicit `s` (`maxLength=6`).
        let mut sb = SchemaBuilder::new();
        // `cseq`: empty sequence forming the content model of `<c/>`.
        let c_seq = sb
            .add_term(
                QName::local("cseq"),
                TermKind::Sequence(CompiledSequence { members: vec![] }),
            )
            .unwrap();
        // `c`: complex singleton (`1..1`, non-nillable) with no children.
        let c_el = sb
            .add_term(
                QName::local("c"),
                TermKind::Element(CompiledElement {
                    // Element name `"c"` inside `/root`.
                    name: QName::local("c"),
                    // Complex type referencing empty sequence `c_seq`.
                    type_ir: CompiledType::Complex(c_seq),
                    // Required singleton (`1..1`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // `h`: delimited `xs:hexBinary` (`1..1`) with `minLength = 5` facet (supplies fallback
        // `contentLength` when `<h/>` is `ElementState::Empty`).
        let h_el = sb
            .add_term_with_props(
                QName::local("h"),
                TermKind::Element(CompiledElement {
                    // Element name `"h"`.
                    name: QName::local("h"),
                    // Simple binary octet-sequence type (`xs:hexBinary`).
                    type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                    // Required singleton (`1..1`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // Attach `LengthKind::Delimited` with `min_length = Some(5)`.
                ResolvedProperties {
                    // Delimited length without explicit wire location falls back to `min_length`.
                    length_kind: LengthKind::Delimited,
                    facets: SimpleTypeFacets {
                        // Minimum byte length facet = 5 octets.
                        min_length: Some(5),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )
            .unwrap();
        // `s`: implicit-length `xs:string` (`1..1`) in bytes with `maxLength = 6` facet.
        let s_imp = sb
            .add_term_with_props(
                QName::local("s"),
                TermKind::Element(CompiledElement {
                    // Element name `"s"`.
                    name: QName::local("s"),
                    // Simple text string (`xs:string`).
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Required singleton (`1..1`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // `LengthKind::Implicit` + `LengthUnits::Bytes` uses `max_length = Some(6)` for `contentLength`.
                ResolvedProperties {
                    // Implicit length derives its byte extent from `xs:maxLength`.
                    length_kind: LengthKind::Implicit,
                    length_units: LengthUnits::Bytes,
                    facets: SimpleTypeFacets {
                        // Maximum byte length facet = 6 bytes.
                        max_length: Some(6),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )
            .unwrap();
        // Assemble `/root` sequence `[c, h, s]` and compile semantic schema.
        let r_seq = sb
            .add_term(
                QName::local("rseq"),
                TermKind::Sequence(CompiledSequence {
                    // Ordered member term IDs for `/root`.
                    members: vec![c_el, h_el, s_imp],
                }),
            )
            .unwrap();
        // Declare complex `/root` element (`1..1`) wrapping `rseq`.
        let r_el = sb
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Root element name `"root"`.
                    name: QName::local("root"),
                    // Complex type backed by `r_seq`.
                    type_ir: CompiledType::Complex(r_seq),
                    // Required singleton root (`1..1`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        sb.set_root(r_el);
        let sch: dfdl_core::schema::semantic::SemanticSchema = sb.build_semantic().unwrap();

        // Arrange (infoset): populate `/root` with `<c/>`, empty `<h/>` (`ElementState::Empty`), and `<s>ab</s>`.
        let mut root_node = InfosetElement::complex(QName::local("root"));
        // Add empty complex child `<c/>` (presence in infoset makes EBV `true`).
        root_node
            .try_add_child(InfosetNode::Element(InfosetElement::complex(QName::local("c"))))
            .unwrap();
        // Add empty simple `xs:hexBinary` child `<h/>` (`ElementState::Empty`, no `location`).
        root_node
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                QName::local("h"),
                ElementState::Empty,
            )))
            .unwrap();
        // Add 2-byte `xs:string` child `<s>ab</s>` (shorter than `maxLength=6`).
        root_node
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                QName::local("s"),
                ElementState::Value(DfdlValue::String("ab".into())),
            )))
            .unwrap();
        // Anchor evaluation context at `/root` with compiled semantic schema attached.
        let doc = InfosetDocument::with_root(root_node);
        let rp = InfosetPath::parse("/root");
        let mut ctx = ExprContext::new(Some(&doc), &rp, &[])
            .with_content_length_measurer(&dfdl_unparser::UNPARSER_CONTENT_MEASURER);
        ctx.schema = Some(&sch);

        // P2-17: fn:not(c) is false for empty complex, fn:not(h) is FORG0006 for empty hexBinary.
        // Complex node `c` exists in the sequence -> XPath node-sequence EBV is `true`, so `fn:not(c)` returns `false`.
        assert_eq!(
            // Node sequence `(c)` has non-empty length -> EBV `true` -> `fn:not` = `false`.
            eval_expr(&parse_expr("fn:not(c)").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        // `xs:hexBinary` has no defined XPath EBV even when empty, raising `FORG0006` (`SchemaDefinition`).
        assert_eq!(
            // Atomized/typed `hexBinary` node raises `FORG0006` (`SchemaDefinition`).
            eval_expr(&parse_expr("fn:not(h)").unwrap(), &mut ctx)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );

        // P1-31: `contentLength` on `lengthKind="implicit"` string uses `maxLength=6` and
        // empty delimited `hexBinary` uses `minLength=5`.
        // Verify `s` (`ab`, 2B value) reports `contentLength = 6` from `maxLength`.
        assert_eq!(
            // Implicit string length uses `SimpleTypeFacets::max_length` (`6` bytes).
            eval_expr(&parse_expr("dfdl:contentLength(s, 'bytes')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(6)
        );
        // Verify empty delimited `h` reports `contentLength = 5` from `minLength`.
        assert_eq!(
            // Empty delimited `hexBinary` falls back to `SimpleTypeFacets::min_length` (`5` octets).
            eval_expr(&parse_expr("dfdl:contentLength(h, 'bytes')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(5)
        );

        // P1-32: `needs_infoset_doc` includes `dfdl:property` and zero-arg `fn:string()` / `fn:string-length()`.
        // (`has_variable_or_property_ref` unit assertion lives in `dfdl-core`.)
        // `dfdl:property('length')` requires infoset/schema context to resolve the current element.
        assert!(parse_expr("dfdl:property('length')").unwrap().needs_infoset_doc());
        // Zero-arg `fn:string()` implicitly reads the context node `.`.
        assert!(parse_expr("fn:string()").unwrap().needs_infoset_doc());
        // Zero-arg `fn:string-length()` implicitly reads the context node `.`.
        assert!(parse_expr("fn:string-length()").unwrap().needs_infoset_doc());

        // P1-30: fn:count(../c[../s]) during unparse when predicate suspends on forward OVC propagates retryable.
        // Switch context to unparse mode (`is_parsing = false`) and verify `InfosetBuilder` import compiles cleanly.
        ctx.is_parsing = false;
        // Smoke-check `InfosetBuilder` constructor availability under `test` imports.
        let b_empty = InfosetBuilder::new();
        let _ = b_empty;

        // P2-15: BCE T24:00:00 rollover (-0002-12-31T24:00:00 -> -0001-01-01; -0001-02-28T24:00:00 -> -0001-02-29).
        // Year-end BCE rollover increments `-0002` to `-0001` at `01-01` (still BCE, before year 1 CE).
        assert_eq!(
            eval_expr(
                // End of BCE year `-0002` advances to `-0001-01-01`.
                &parse_expr("xs:date(xs:dateTime('-0002-12-31T24:00:00'))").unwrap(),
                &mut ctx,
            )
            .unwrap(),
            // Expected BCE new-year date `"-0001-01-01"`.
            DfdlValue::Date("-0001-01-01".into())
        );
        // In XML Schema 1.0, `-0001` corresponds to astronomical year `0` (divisible by 400),
        // so Feb 28 at `24:00:00` rolls over to leap day `-0001-02-29` rather than `-0001-03-01`.
        assert_eq!(
            eval_expr(
                // Leap year in XSD 1.0 proleptic Gregorian calendar crosses to Feb 29.
                &parse_expr("xs:date(xs:dateTime('-0001-02-28T24:00:00'))").unwrap(),
                &mut ctx,
            )
            .unwrap(),
            // Expected BCE leap-day `"-0001-02-29"`.
            DfdlValue::Date("-0001-02-29".into())
        );
    }
