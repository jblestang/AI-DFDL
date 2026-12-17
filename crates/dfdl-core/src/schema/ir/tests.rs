//! Unit tests for CompiledSchema IR, escape schemes, facets, and path validation.

use alloc::{string::ToString, sync::Arc, vec::Vec};
use super::*;
use crate::infoset::value::{DfdlSimpleType, DfdlValue};
use crate::io::traits::ByteOrder;
use crate::types::QName;

    #[test]
    fn test_compiled_schema_term_lookup() {
        let qn = QName::local("root");
        let elem = CompiledElement {
            name: qn.clone(),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };

        let term = CompiledTerm {
            id: NodeId(0),
            name: qn,
            kind: TermKind::Element(elem),
            properties: Arc::new(ResolvedProperties::default()),
        };

        let schema = CompiledSchema::new_for_test(
            NodeId(0),
            Vec::from([term]),
            Default::default(),
        );

        let root = schema.root_term().unwrap();
        assert_eq!(root.id, NodeId(0));
        assert_eq!(root.name.local_name, "root");
        assert_eq!(schema.find_term_by_name("root"), Some(NodeId(0)));
        let sem = crate::schema::semantic::SemanticLowerer::lower_for_test(&schema);
        assert!(sem.term_analysis(NodeId(0)).is_some_and(|a| a.has_representation));

        let path = crate::types::InfosetPath::parse("/root");
        assert_eq!(schema.find_term_by_path(&path).map(|t| t.id), Some(NodeId(0)));
    }

    /// Verifies escape scheme unparsing for both character and block escape schemes.
    #[test]
    fn test_escape_scheme_unparsing_details() {
        let char_scheme = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character: Some("/".into()),
            escape_escape_character: Some("\\".into()),
            escape_block_start: None,
            escape_block_end: None,
            extra_escaped_characters: alloc::vec![',', ';'],
            generate_escape_block: GenerateEscapeBlock::WhenNeeded,
            ..Default::default()
        };

        // Escapes extra chars and escape character itself
        let unp = char_scheme.escape_text("a,b/c", None, None, None, None, &[(",", false)]).unwrap();
        assert_eq!(unp, "a/,b\\/c");

        // Block escape scheme with Always
        let block_scheme = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeBlock,
            escape_character: None,
            escape_escape_character: Some("\"".into()),
            escape_block_start: Some("[".into()),
            escape_block_end: Some("]".into()),
            extra_escaped_characters: alloc::vec![],
            generate_escape_block: GenerateEscapeBlock::Always,
            ..Default::default()
        };
        let unp_block = block_scheme.escape_text("data]end", None, None, None, None, &[(",", false)]).unwrap();
        assert_eq!(unp_block, "[data\"]end]");
    }

    /// Verifies numeric and hexBinary facet validations across types.
    #[test]
    fn test_facet_validations_across_types() {
        let facets = SimpleTypeFacets {
            min_inclusive: Some("10".into()),
            max_inclusive: Some("100".into()),
            min_exclusive: Some("5".into()),
            max_exclusive: Some("150".into()),
            ..Default::default()
        };
        assert!(facets.has_facets());

        // Validate Byte, Long, UnsignedLong, UnsignedShort, UnsignedByte
        assert!(facets.validate_value(&DfdlValue::Byte(20)));
        assert!(!facets.validate_value(&DfdlValue::Byte(5)));
        assert!(facets.validate_value_detailed(&DfdlValue::Long(50)).is_ok());
        assert!(facets.validate_value_detailed(&DfdlValue::UnsignedLong(50)).is_ok());
        assert!(facets.validate_value_detailed(&DfdlValue::UnsignedShort(50)).is_ok());
        assert!(facets.validate_value_detailed(&DfdlValue::UnsignedByte(50)).is_ok());

        // String patterns: valid match, mismatch, and invalid regex pattern syntax
        let pat_facets = SimpleTypeFacets {
            pattern: Some("[a-z]+".into()),
            ..Default::default()
        };
        assert!(pat_facets.validate_value_detailed(&DfdlValue::String("abc".into())).is_ok());
        assert!(pat_facets.validate_value_detailed(&DfdlValue::String("123".into())).is_err());

        let bad_pat = SimpleTypeFacets {
            pattern: Some("[(".into()),
            ..Default::default()
        };
        assert!(bad_pat.validate_value_detailed(&DfdlValue::String("abc".into())).is_err());

        // Enumerations: match and mismatch
        let enum_facets = SimpleTypeFacets {
            enumeration: alloc::vec!["RED".into(), "GREEN".into()],
            ..Default::default()
        };
        assert!(enum_facets.validate_value_detailed(&DfdlValue::String("RED".into())).is_ok());
        assert!(enum_facets.validate_value_detailed(&DfdlValue::String("BLUE".into())).is_err());

        // String length, minLength, maxLength
        let len_facets = SimpleTypeFacets {
            min_length: Some(2),
            max_length: Some(4),
            ..Default::default()
        };
        assert!(len_facets.validate_value_detailed(&DfdlValue::String("a".into())).is_err());
        assert!(len_facets.validate_value_detailed(&DfdlValue::String("abc".into())).is_ok());
        assert!(len_facets.validate_value_detailed(&DfdlValue::String("abcde".into())).is_err());

        // totalDigits and fractionDigits
        let digit_facets = SimpleTypeFacets {
            total_digits: Some(4),
            fraction_digits: Some(2),
            ..Default::default()
        };
        assert!(digit_facets.validate_value_detailed(&DfdlValue::String("12.34".into())).is_ok());
        assert!(digit_facets.validate_value_detailed(&DfdlValue::String("123.45".into())).is_err());
        assert!(digit_facets.validate_value_detailed(&DfdlValue::String("1.234".into())).is_err());
        assert!(digit_facets.validate_value_detailed(&DfdlValue::Int(12345)).is_err());

        // HexBinary length facet validation
        let hex_facets = SimpleTypeFacets {
            length: Some(2),
            ..Default::default()
        };
        let hex_ok = DfdlValue::HexBinary(alloc::vec![0xAA, 0xBB]);
        let hex_bad = DfdlValue::HexBinary(alloc::vec![0xAA]);
        assert!(hex_facets.validate_value_detailed(&hex_ok).is_ok());
        assert!(hex_facets.validate_value_detailed(&hex_bad).is_err());

        // Escape scheme edge cases: empty characters and escape_escape in blocks
        let empty_scheme = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character: None,
            escape_escape_character: None,
            escape_block_start: None,
            escape_block_end: None,
            extra_escaped_characters: alloc::vec![],
            generate_escape_block: GenerateEscapeBlock::WhenNeeded,
            ..Default::default()
        };
        assert_eq!(empty_scheme.escape_text("raw", None, None, None, None, &[]).unwrap(), "raw");

        let empty_block = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeBlock,
            escape_character: None,
            escape_escape_character: None,
            escape_block_start: None,
            escape_block_end: None,
            extra_escaped_characters: alloc::vec![],
            generate_escape_block: GenerateEscapeBlock::WhenNeeded,
            ..Default::default()
        };
        assert_eq!(empty_block.escape_text("raw", None, None, None, None, &[]).unwrap(), "raw");

        let block_esc_esc = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeBlock,
            escape_character: None,
            escape_escape_character: Some("#".into()),
            escape_block_start: Some("[".into()),
            escape_block_end: Some("]".into()),
            extra_escaped_characters: alloc::vec![],
            generate_escape_block: GenerateEscapeBlock::Always,
            ..Default::default()
        };
        // Standalone escapeEscapeCharacter must not self-double unless escaping escapeBlockEnd.
        assert_eq!(block_esc_esc.escape_text("a#b]c", None, None, None, None, &[]).unwrap(), "[a#b#]c]");
        assert_eq!(block_esc_esc.escape_text("a#]b", None, None, None, None, &[]).unwrap(), "[a###]b]");
        assert_eq!(block_esc_esc.escape_text("a#],b", None, None, None, None, &[(",", false)]).unwrap(), "[a###],b]");
        assert_eq!(block_esc_esc.escape_text("a##", None, None, None, None, &[]).unwrap(), "[a####]");

        let char_esc_esc = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character: Some("/".into()),
            escape_escape_character: Some("$".into()),
            escape_block_start: None,
            escape_block_end: None,
            extra_escaped_characters: alloc::vec![],
            generate_escape_block: GenerateEscapeBlock::WhenNeeded,
            ..Default::default()
        };
        assert_eq!(char_esc_esc.escape_text("foo$$$/a", None, None, None, None, &[(";", false)]).unwrap(), "foo$$$$/a");

        // Justification for boolean and other types
        let props = ResolvedProperties::default();
        assert_eq!(props.text_justification_for_value(&DfdlValue::Boolean(true)), TextJustification::Left);
        assert_eq!(props.text_justification_for_value(&DfdlValue::Long(42)), TextJustification::Right);
    }

    /// Verifies CompiledSchema nested path lookups, relative steps, and query-style path validation.
    #[test]
    fn test_compiled_schema_paths_and_validation() {
        use crate::types::InfosetPath;

        let root_qn = QName::local("root");
        let child_qn = QName::local("child");
        let grand_qn = QName::local("grand");

        let grand_elem = CompiledElement {
            name: grand_qn.clone(),
            type_ir: CompiledType::Simple(DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let grand_term = CompiledTerm {
            id: NodeId(3),
            name: grand_qn,
            kind: TermKind::Element(grand_elem),
            properties: Arc::new(ResolvedProperties::default()),
        };

        let seq_child = CompiledSequence {
            members: alloc::vec![NodeId(3)],
        };
        let seq_child_term = CompiledTerm {
            id: NodeId(2),
            name: QName::local("seqChild"),
            kind: TermKind::Sequence(seq_child),
            properties: Arc::new(ResolvedProperties::default()),
        };

        let child_elem = CompiledElement {
            name: child_qn.clone(),
            type_ir: CompiledType::Complex(NodeId(2)),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let child_term = CompiledTerm {
            id: NodeId(1),
            name: child_qn,
            kind: TermKind::Element(child_elem),
            properties: Arc::new(ResolvedProperties::default()),
        };

        let root_seq = CompiledSequence {
            members: alloc::vec![NodeId(1)],
        };
        let root_seq_term = CompiledTerm {
            id: NodeId(10),
            name: QName::local("rootSeq"),
            kind: TermKind::Sequence(root_seq),
            properties: Arc::new(ResolvedProperties::default()),
        };

        let mut root_props = ResolvedProperties::default();
        root_props.in_scope_namespaces.push(("ex".into(), "http://example.com".into()));
        root_props.in_scope_namespaces.push(("xs".into(), "http://www.w3.org/2001/XMLSchema".into()));
        root_props.in_scope_namespaces.push(("fn".into(), "http://www.w3.org/2005/xpath-functions".into()));
        root_props.input_value_calc_prop = Some(DfdlProp::constant("{ xs:string(42) }".into()));
        root_props.output_value_calc_prop = Some(DfdlProp::constant("{ xs:string(42) }".into()));
        root_props.length_prop = Some(DfdlProp::parse_with("{ 10 }", |s| s.parse().map_err(|_| crate::error::DFDLError::new_static(crate::error::DFDLErrorKind::SchemaDefinition, ""))).unwrap());
        root_props.occurs_count_prop = Some(DfdlProp::parse_with("{ 1 }", |s| s.parse().map_err(|_| crate::error::DFDLError::new_static(crate::error::DFDLErrorKind::SchemaDefinition, ""))).unwrap());
        root_props.discriminator = Some("{ fn:true() }".into());
        root_props.byte_order_prop = DfdlProp::parse_with("{ 'bigEndian' }", |_| Ok(ByteOrder::BigEndian)).unwrap();
        root_props.choice_dispatch_key = Some("{ 'key1' }".into());
        root_props.asserts.push(CompiledAssert {
            test_kind: TestKind::Expression,
            test_expr: "{ fn:true() }".into(),
            test_ast: None,
            compiled_regex: None,
            message: None,
            failure_type: FailureType::ProcessingError,
        });

        let root_elem = CompiledElement {
            name: root_qn.clone(),
            type_ir: CompiledType::Complex(NodeId(10)),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_term = CompiledTerm {
            id: NodeId(0),
            name: root_qn,
            kind: TermKind::Element(root_elem),
            properties: Arc::new(root_props),
        };

        // GroupRef and Choice traversal
        let branch_elem = CompiledElement {
            name: QName::local("branchElem"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let branch_term = CompiledTerm {
            id: NodeId(6),
            name: QName::local("branchElem"),
            kind: TermKind::Element(branch_elem),
            properties: Arc::new(ResolvedProperties::default()),
        };
        let choice_term = CompiledTerm {
            id: NodeId(5),
            name: QName::local("choiceBlock"),
            kind: TermKind::Choice(CompiledChoice { branches: alloc::vec![NodeId(6)] }),
            properties: Arc::new(ResolvedProperties::default()),
        };
        let grp_term = CompiledTerm {
            id: NodeId(7),
            name: QName::local("grpRef"),
            kind: TermKind::GroupRef(NodeId(5)),
            properties: Arc::new(ResolvedProperties::default()),
        };

        let mut root_seq_term = root_seq_term;
        if let TermKind::Sequence(ref mut s) = root_seq_term.kind {
            s.members.push(NodeId(7));
        }

        let schema = CompiledSchema::new_for_test(
            NodeId(0),
            alloc::vec![
                root_term.clone(),
                root_seq_term.clone(),
                child_term.clone(),
                seq_child_term.clone(),
                grand_term.clone(),
                choice_term.clone(),
                branch_term.clone(),
                grp_term.clone(),
            ],
            Default::default(),
        );

        // Find path through nested complex elements
        let p1 = InfosetPath::parse("/root/child/grand");
        assert_eq!(schema.find_term_by_path(&p1).map(|t| t.id), Some(NodeId(3)));

        // Path with '.' and '..' steps
        let p2 = InfosetPath::parse("/root/child/./grand");
        assert_eq!(schema.find_term_by_path(&p2).map(|t| t.id), Some(NodeId(3)));

        // Path through GroupRef and Choice
        let p_choice = InfosetPath::parse("/root/branchElem");
        assert_eq!(schema.find_term_by_path(&p_choice).map(|t| t.id), Some(NodeId(6)));

        // Validate query style paths
        let mut sem = crate::schema::semantic::SemanticLowerer::lower_ref(&schema).unwrap();
        assert!(schema.validate_query_style_paths(&mut sem).is_ok());

        // Check query style path with array without predicate
        let array_elem = CompiledElement {
            name: QName::local("arr"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 0,
            max_occurs: None, // unbounded array
            is_nillable: false,
            default_value: None,
        };
        let array_term = CompiledTerm {
            id: NodeId(4),
            name: QName::local("arr"),
            kind: TermKind::Element(array_elem),
            properties: Arc::new(ResolvedProperties::default()),
        };
        let mut root_seq_with_arr = root_seq_term.clone();
        if let TermKind::Sequence(ref mut s) = root_seq_with_arr.kind {
            s.members.push(NodeId(4));
        }
        let schema_with_arr = CompiledSchema::new_for_test(
            NodeId(0),
            alloc::vec![
                root_term.clone(),
                root_seq_with_arr,
                child_term.clone(),
                seq_child_term.clone(),
                grand_term.clone(),
                choice_term.clone(),
                branch_term.clone(),
                grp_term.clone(),
                array_term.clone(),
            ],
            Default::default(),
        );
        let bad_path = InfosetPath::parse("/root/arr");
        assert!(schema_with_arr.check_path_for_query_style(&bad_path).is_err());
        let good_path = InfosetPath::parse("/root/arr[1]");
        assert!(schema_with_arr.check_path_for_query_style(&good_path).is_ok());
        // Required scalar indexing is rejected (with trailing period and step name), while optional scalar (minOccurs=0) indexing is allowed.
        let scalar_idx_path = InfosetPath::parse("/root/child[1]");
        let scalar_err = schema_with_arr
            .check_path_for_query_style(&scalar_idx_path)
            .unwrap_err()
            .to_string();
        assert!(scalar_err.contains("Indexing is only allowed on arrays."));
        assert!(scalar_err.contains("child[1]"));
        assert!(crate::expr::parse_expr("/root/child[@*]").is_err());
        let attr_axis_path = InfosetPath::from_parts(
            alloc::vec![
                alloc::string::String::from("root"),
                alloc::string::String::from("child[@*]")
            ],
            true,
        );
        let attr_err = schema_with_arr
            .check_path_for_query_style(&attr_axis_path)
            .unwrap_err()
            .to_string();
        assert!(attr_err.contains("unsupported axis"));
        assert!(crate::expr::parse_expr("//child").is_err());
        let opt_term = CompiledTerm {
            id: NodeId(8),
            name: QName::local("opt"),
            kind: TermKind::Element(CompiledElement {
                name: QName::local("opt"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 0,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            properties: Arc::new(ResolvedProperties::default()),
        };
        let mut root_seq_with_opt = root_seq_term;
        if let TermKind::Sequence(ref mut s) = root_seq_with_opt.kind {
            s.members.push(NodeId(4));
            s.members.push(NodeId(8));
        }
        let schema_with_arr = CompiledSchema::new_for_test(
            NodeId(0),
            alloc::vec![
                root_term,
                root_seq_with_opt,
                child_term,
                seq_child_term,
                grand_term,
                choice_term,
                branch_term,
                grp_term,
                array_term,
                opt_term,
            ],
            Default::default(),
        );
        let opt_idx_path = InfosetPath::parse("/root/opt[1]");
        assert!(schema_with_arr.check_path_for_query_style(&opt_idx_path).is_ok());

        // Check relative steps in query style check
        let dot_path = InfosetPath::parse("/root/child/../child/./arr[1]");
        assert!(schema_with_arr.check_path_for_query_style(&dot_path).is_ok());

        // Distinct sibling complex elements using scalar `Length` vs array `Length[1]` must not cross-contaminate.
        let mut b2 = crate::schema::SchemaBuilder::new();
        let scalar_len_id = b2
            .add_term_with_props(
                QName::local("Length"),
                TermKind::Element(CompiledElement {
                    name: QName::local("Length"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let scalar_user_props = ResolvedProperties {
            length_prop: DfdlProp::parse_with("{ ../Length }", |_| Ok(0)).ok(),
            ..ResolvedProperties::default()
        };
        let scalar_user_id = b2
            .add_term_with_props(
                QName::local("Payload"),
                TermKind::Element(CompiledElement {
                    name: QName::local("Payload"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                scalar_user_props,
            )
            .unwrap();
        let seg_a_seq_id = b2
            .add_term_with_props(
                QName::local("seg_a_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![scalar_len_id, scalar_user_id],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let seg_a_id = b2
            .add_term_with_props(
                QName::local("SegA"),
                TermKind::Element(CompiledElement {
                    name: QName::local("SegA"),
                    type_ir: CompiledType::Complex(seg_a_seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();

        let arr_len_id = b2
            .add_term_with_props(
                QName::local("Length"),
                TermKind::Element(CompiledElement {
                    name: QName::local("Length"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(4),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let arr_user_props = ResolvedProperties {
            length_prop: DfdlProp::parse_with("{ ../Length[1] }", |_| Ok(0)).ok(),
            ..ResolvedProperties::default()
        };
        let arr_user_id = b2
            .add_term_with_props(
                QName::local("Value"),
                TermKind::Element(CompiledElement {
                    name: QName::local("Value"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                arr_user_props,
            )
            .unwrap();
        let seg_b_seq_id = b2
            .add_term_with_props(
                QName::local("seg_b_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![arr_len_id, arr_user_id],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let seg_b_id = b2
            .add_term_with_props(
                QName::local("SegB"),
                TermKind::Element(CompiledElement {
                    name: QName::local("SegB"),
                    type_ir: CompiledType::Complex(seg_b_seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let top_seq_id = b2
            .add_term_with_props(
                QName::local("top_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![seg_a_id, seg_b_id],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let top_id = b2
            .add_term_with_props(
                QName::local("Top"),
                TermKind::Element(CompiledElement {
                    name: QName::local("Top"),
                    type_ir: CompiledType::Complex(top_seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        b2.set_root(top_id);
        let seg_schema = b2.build().unwrap();
        let mut seg_sem = crate::schema::semantic::SemanticLowerer::lower_ref(&seg_schema).unwrap();
        assert!(seg_schema.validate_query_style_paths(&mut seg_sem).is_ok());
    }

    #[test]
    fn test_resolved_properties_size_bounded() {
        let sz = core::mem::size_of::<ResolvedProperties>();
        // P2-4 reduced ResolvedProperties from >1560 B to 968 B (< 1 KiB).
        assert!(
            sz <= 1024,
            "ResolvedProperties grew unexpectedly large: {} bytes",
            sz
        );
    }

    #[test]
    fn test_validate_query_style_paths_emits_upstep_and_ambiguity_warnings() {
        let mut b = crate::schema::builder::SchemaBuilder::new();
        let arr_props = ResolvedProperties {
            input_value_calc_prop: DfdlProp::parse_str("{ fn:count(..) }").ok(),
            ..Default::default()
        };
        let leaf_a = b
            .add_term_with_props(
                QName::local("dup"),
                TermKind::Element(CompiledElement {
                    name: QName::local("dup"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                arr_props,
            )
            .unwrap();
        let leaf_b = b
            .add_term_with_props(
                QName::local("dup"),
                TermKind::Element(CompiledElement {
                    name: QName::local("dup"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let check_props = ResolvedProperties {
            discriminator: Some("{ ./dup eq 1 }".into()),
            ..Default::default()
        };
        let arr_seq = b
            .add_term_with_props(
                QName::local("arr_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![leaf_a, leaf_b],
                }),
                check_props,
            )
            .unwrap();
        let arr_el = b
            .add_term_with_props(
                QName::local("arr"),
                TermKind::Element(CompiledElement {
                    name: QName::local("arr"),
                    type_ir: CompiledType::Complex(arr_seq),
                    min_occurs: 0,
                    max_occurs: None,
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let top_seq = b
            .add_term_with_props(
                QName::local("top_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![arr_el],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let top_el = b
            .add_term_with_props(
                QName::local("top"),
                TermKind::Element(CompiledElement {
                    name: QName::local("top"),
                    type_ir: CompiledType::Complex(top_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        b.set_root(top_el);
        let schema = b.build().unwrap();
        let mut sem = crate::schema::semantic::SemanticLowerer::lower_ref(&schema).unwrap();
        assert!(schema.validate_query_style_paths(&mut sem).is_ok());
        assert!(sem
            .warnings()
            .iter()
            .any(|w| w.contains("deprecatedLastUpStepToResolveToArray")));
        assert!(sem
            .warnings()
            .iter()
            .any(|w| w.contains("query-style") && w.contains("dup")));
    }

    #[test]
    fn test_dfdl_prop_parse_with_escaped_and_unterminated() {
        let escaped = DfdlProp::parse_str("{{hello}").unwrap();
        assert_eq!(escaped.as_constant().map(|s| s.as_str()), Some("{hello}"));

        let just_brace = DfdlProp::parse_str("{{").unwrap();
        assert_eq!(just_brace.as_constant().map(|s| s.as_str()), Some("{"));

        let err = DfdlProp::parse_str("{ $x + 1").unwrap_err();
        assert_eq!(err.kind, crate::error::DFDLErrorKind::SchemaDefinition);
    }

    #[test]
    fn test_wave_c2_delimiters_escape_paths_and_facets() {
        use crate::encoding::EncodingKind;
        use crate::schema::ir::delimiter::{
            is_simple_ascii_delimiter, parse_single_delim_tokens, split_delimiter_alternatives,
            CompiledDelimiter, DelimToken,
        };
        use crate::schema::ir::escape::{CompiledEscapeScheme, EscapeKind, GenerateEscapeBlock};

        // 1. Delimiters: ASCII guard, %% split, %#rXX; raw byte, EBCDIC %NL; filtering
        assert!(!is_simple_ascii_delimiter("§"));
        assert!(is_simple_ascii_delimiter("::"));
        assert_eq!(
            split_delimiter_alternatives("%% %SP; %%"),
            alloc::vec!["%%", "%SP;", "%%"]
        );
        assert_eq!(
            parse_single_delim_tokens("%#rFF;").unwrap(),
            alloc::vec![DelimToken::RawByte(0xFF)]
        );
        assert!(parse_single_delim_tokens("%#xD800;").is_err());
        let ebcdic_nl = CompiledDelimiter::compile("%NL;", &EncodingKind::Ebcdic).unwrap();
        let cands = ebcdic_nl.nl_candidates.unwrap();
        assert!(cands.iter().all(|c| c.as_slice() != b"\x6F"));

        // 2. EscapeScheme: missing escapeEscapeCharacter errors, overlapping delims, WhenNeeded, trailing escape
        let no_eec = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character: Some("/".into()),
            escape_escape_character: None,
            extra_escaped_characters: alloc::vec![],
            ..Default::default()
        };
        assert!(no_eec.escape_text("a/b", None, None, None, None, &[("::", false)]).is_err());
        assert_eq!(
            no_eec.escape_text(":::x", None, None, None, None, &[("::", false)]).unwrap(),
            "/:/::x"
        );
        let blk = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeBlock,
            escape_character: None,
            escape_escape_character: Some("\\".into()),
            escape_block_start: Some("[".into()),
            escape_block_end: Some("]".into()),
            extra_escaped_characters: alloc::vec![],
            generate_escape_block: GenerateEscapeBlock::WhenNeeded,
            ..Default::default()
        };
        assert_eq!(blk.escape_text("plain", None, None, None, None, &[(",", false)]).unwrap(), "plain");
        assert_eq!(blk.escape_text("a]b", None, None, None, None, &[(",", false)]).unwrap(), "[a\\]b]");
        assert_eq!(blk.escape_text("[a]b\\", None, None, None, None, &[(",", false)]).unwrap(), "[[a\\]b\\\\]");

        // 3. Query-style validation skips pattern asserts, infers Decimal for div, and backtracks visited
        let mut b = crate::schema::builder::SchemaBuilder::new();
        let a_props = ResolvedProperties {
            input_value_calc_prop: DfdlProp::parse_str("{ xs:int(6) div xs:int(3) }").ok(),
            ..Default::default()
        };
        let mut pat_props = ResolvedProperties::default();
        pat_props.asserts.push(crate::schema::ir::CompiledAssert {
            test_kind: crate::schema::ir::TestKind::Pattern,
            test_expr: "[0-9]+".into(),
            test_ast: None,
            compiled_regex: None,
            failure_type: crate::schema::ir::FailureType::ProcessingError,
            message: None,
        });
        let a_id = b
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Decimal),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                a_props,
            )
            .unwrap();
        let b_id = b
            .add_term_with_props(
                QName::local("b"),
                TermKind::Element(CompiledElement {
                    name: QName::local("b"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                pat_props,
            )
            .unwrap();
        let seq = b
            .add_term(QName::local("s"), TermKind::Sequence(CompiledSequence { members: alloc::vec![a_id, b_id] }))
            .unwrap();
        let doc = b
            .add_term(
                QName::local("doc"),
                TermKind::Element(CompiledElement {
                    name: QName::local("doc"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(doc);
        let sch = b.build().unwrap();
        let mut sch_sem = crate::schema::semantic::SemanticLowerer::lower_ref(&sch).unwrap();
        assert!(sch.validate_query_style_paths(&mut sch_sem).is_ok());

        // fn:not accepts bare array path sequences, while nested comparison inside fn:not rejects query paths.
        let build_not_schema = |expr: &str| {
            let mut nb = crate::schema::builder::SchemaBuilder::new();
            let arr_id = nb
                .add_term(
                    QName::local("arr"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("arr"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        min_occurs: 0,
                        max_occurs: Some(5),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            let flag_props = ResolvedProperties {
                input_value_calc_prop: DfdlProp::parse_str(expr).ok(),
                ..Default::default()
            };
            let flag_id = nb
                .add_term_with_props(
                    QName::local("flag"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("flag"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Boolean),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    flag_props,
                )
                .unwrap();
            let nseq = nb
                .add_term(
                    QName::local("ns"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![arr_id, flag_id],
                    }),
                )
                .unwrap();
            let ndoc = nb
                .add_term(
                    QName::local("doc"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("doc"),
                        type_ir: CompiledType::Complex(nseq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            nb.set_root(ndoc);
            nb.build().unwrap()
        };
        let not_ok = build_not_schema("{ fn:not(/doc/arr) }");
        let mut not_ok_sem = crate::schema::semantic::SemanticLowerer::lower_ref(&not_ok).unwrap();
        assert!(not_ok.validate_query_style_paths(&mut not_ok_sem).is_ok());
        let not_bad = build_not_schema("{ fn:not(/doc/arr eq 1) }");
        let mut not_bad_sem = crate::schema::semantic::SemanticLowerer::lower_ref(&not_bad).unwrap();
        assert!(not_bad.validate_query_style_paths(&mut not_bad_sem).is_err());

        // 4. Facets: chained extra_patterns ANDed, numeric enum value-space, zoned date, i128 bounds, exponents
        let facets = SimpleTypeFacets {
            pattern: Some("[a-z0-9]+".into()),
            compiled_pattern: crate::pattern::DfdlRegex::new_xsd_pattern("[a-z0-9]+")
                .ok()
                .map(Arc::new),
            extra_patterns: alloc::vec![(
                "[a-z]+[0-9]+".into(),
                crate::pattern::DfdlRegex::new_xsd_pattern("[a-z]+[0-9]+")
                    .ok()
                    .map(Arc::new)
            )]
            .into_boxed_slice(),
            ..Default::default()
        };
        assert!(facets.validate_value(&DfdlValue::String("ab12".into())));
        assert!(!facets.validate_value(&DfdlValue::String("123".into())));

        let num_enum = SimpleTypeFacets {
            enumeration: alloc::vec!["1".into(), "2.50".into()],
            ..Default::default()
        };
        assert!(num_enum.validate_value(&DfdlValue::Int(1)));
        assert!(num_enum.validate_value(&DfdlValue::Decimal("01".into())));
        assert!(num_enum.validate_value(&DfdlValue::Decimal("2.5".into())));

        let str_ord = SimpleTypeFacets {
            min_inclusive: Some("z".into()),
            ..Default::default()
        };
        assert!(str_ord.validate_value(&DfdlValue::String("a".into())));

        let date_ord = SimpleTypeFacets {
            min_inclusive: Some("2020-01-01+02:00".into()),
            max_inclusive: Some("2020-01-01-02:00".into()),
            ..Default::default()
        };
        assert!(date_ord.validate_value(&DfdlValue::Date("2020-01-01Z".into())));
        assert!(!date_ord.validate_value(&DfdlValue::Date("2020-01-01+05:00".into())));

        let big_bounds = SimpleTypeFacets {
            min_inclusive: Some("10.00".into()),
            max_exclusive: Some("10.01".into()),
            ..Default::default()
        };
        assert!(big_bounds.validate_value(&DfdlValue::Decimal("10.000".into())));
        assert!(!big_bounds.validate_value(&DfdlValue::Decimal("10.010".into())));

        let digit_facets = SimpleTypeFacets {
            total_digits: Some(4),
            fraction_digits: Some(2),
            ..Default::default()
        };
        assert!(digit_facets.validate_value(&DfdlValue::Double(12.34)));
        assert!(!digit_facets.validate_value(&DfdlValue::Double(1.2345)));
    }

    #[test]
    fn test_wave_pu26_escape_scheme() {
        use super::escape::{CompiledEscapeScheme, EscapeCharacterPolicy, EscapeKind, GenerateEscapeBlock};

        // P0-3: escapeEscapeCharacter != escapeCharacter preceding delimiter escapes eec as ec + eec.
        let mut scheme_all = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character_policy: EscapeCharacterPolicy::All,
            escape_character: Some("/".into()),
            escape_escape_character: Some("%".into()),
            escape_block_start: None,
            escape_block_end: None,
            extra_escaped_characters: Vec::new(),
            generate_escape_block: GenerateEscapeBlock::WhenNeeded,
            ..Default::default()
        };
        assert_eq!(
            scheme_all.escape_text("a%,", None, None, None, None, &[(",", false)]).unwrap(),
            "a/%/,"
        );
        assert_eq!(
            scheme_all.escape_text("a%%,", None, None, None, None, &[(",", false)]).unwrap(),
            "a/%/%/,"
        );
        assert_eq!(
            scheme_all.escape_text("a%/b", None, None, None, None, &[(",", false)]).unwrap(),
            "a%%/b"
        );

        // P1-16: EscapeCharacterPolicy::Delimiters leaves non-delimiter escapeCharacter unescaped without needing eec.
        scheme_all.escape_character_policy = EscapeCharacterPolicy::Delimiters;
        assert_eq!(
            scheme_all.escape_text("a%,", None, None, None, None, &[(",", false)]).unwrap(),
            "a/%/,"
        );
        assert_eq!(
            scheme_all.escape_text("a%/b", None, None, None, None, &[(",", false)]).unwrap(),
            "a/%/b"
        );
        let scheme_delim_no_eec = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character_policy: EscapeCharacterPolicy::Delimiters,
            escape_character: Some("/".into()),
            escape_escape_character: None,
            escape_block_start: None,
            escape_block_end: None,
            extra_escaped_characters: Vec::new(),
            generate_escape_block: GenerateEscapeBlock::WhenNeeded,
            ..Default::default()
        };
        assert_eq!(
            scheme_delim_no_eec
                .escape_text("a/b,c", None, None, None, None, &[(",", false)])
                .unwrap(),
            "a/b/,c"
        );
        assert!(scheme_delim_no_eec
            .escape_text("a/,c", None, None, None, None, &[(",", false)])
            .is_err());
    }

    #[test]
    fn test_wave_pu29_lookup_floating_and_compile_arity() {
        // P2-18: lookup_dfdl_property supports "floating".
        let p = ResolvedProperties::default();
        assert_eq!(p.lookup_dfdl_property("floating").unwrap().as_ref(), "no");

        // P2-17: Schema validation catches compile-time excess arguments on 0-arg / 1-arg / substring.
        for bad_expr in ["{ fn:true(1) }", "{ fn:abs(-5, 9) }", "{ fn:substring('abc', 1, 2, 3) }"] {
            let mut b = crate::schema::SchemaBuilder::new();
            let el = b
                .add_term_with_props(
                    QName::local("e"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("e"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        input_value_calc_prop: Some(DfdlProp::parse_str(bad_expr).unwrap()),
                        ..Default::default()
                    },
                )
                .unwrap();
            b.set_root(el);
            let hir = b.build().unwrap();
            let mut sem = crate::schema::semantic::SemanticLowerer::lower_ref(&hir).unwrap();
            assert_eq!(
                hir.validate_query_style_paths(&mut sem).unwrap_err().kind,
                crate::error::DFDLErrorKind::SchemaDefinition,
                "expected SDE for {}",
                bad_expr
            );
        }
    }

    #[test]
    fn test_binding_namespaces_and_source_line_fast_return() {
        let mut p = ResolvedProperties {
            in_scope_namespaces: alloc::vec![(
                alloc::string::String::from("tns"),
                alloc::string::String::from("urn:test:ns"),
            )],
            ..Default::default()
        };
        assert_eq!(
            p.binding_namespaces("initiator"),
            p.in_scope_namespaces.as_slice()
        );
        assert_eq!(p.binding_source_line("initiator"), None);

        // Allocate `ext` with empty binding vecs -> fast empty-vec path still matches.
        let _ = p.ext_mut();
        assert_eq!(
            p.binding_namespaces("separator"),
            p.in_scope_namespaces.as_slice()
        );
        assert_eq!(p.binding_source_line("separator"), None);

        let override_ns = alloc::vec![(
            alloc::string::String::from("alt"),
            alloc::string::String::from("urn:override"),
        )];
        p.ext_mut().binding_ns_envs.push((
            crate::expr::PropertyKey::Initiator.into(),
            override_ns.clone(),
        ));
        p.ext_mut()
            .binding_source_lines
            .push((crate::expr::PropertyKey::Initiator.into(), 77));
        assert_eq!(p.binding_namespaces("initiator"), override_ns.as_slice());
        assert_eq!(p.binding_source_line("initiator"), Some(77));
        assert_eq!(
            p.binding_namespaces("terminator"),
            p.in_scope_namespaces.as_slice()
        );
        assert_eq!(p.binding_source_line("terminator"), None);
    }

    #[test]
    fn test_aud01_build_with_path_validation_preserves_warnings_on_build_error() {
        let mut builder = crate::schema::builder::SchemaBuilder::new();
        builder.add_warning(alloc::string::String::from("pre-build warning"));
        let err_res = builder.build_with_path_validation();
        let Err((_, warns)) = err_res else {
            panic!("expected build() failure when no root element is set");
        };
        assert_eq!(
            warns,
            alloc::vec![alloc::string::String::from("pre-build warning")]
        );
    }

    #[test]
    fn test_aud02_validate_query_style_paths_preserves_warnings_on_error() {
        let mut builder = crate::schema::builder::SchemaBuilder::new();
        builder.add_warning(alloc::string::String::from("pre-build warning"));

        // Array parent `arr` contains a sequence with `child1` (emits deprecated `..` array
        // warning) followed by `child2` (unbound prefix triggers namespace validation error).
        let ivc_expr = crate::expr::parse_expr("fn:count(..)").unwrap();
        let p1 = ResolvedProperties {
            input_value_calc_prop: Some(DfdlProp::expression("{ fn:count(..) }", ivc_expr)),
            ..Default::default()
        };
        let child1 = builder
            .add_term_with_props(
                crate::types::QName::local("child1"),
                crate::schema::ir::TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("child1"),
                    type_ir: crate::schema::ir::CompiledType::Simple(
                        crate::infoset::DfdlSimpleType::Int,
                    ),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p1,
            )
            .unwrap();

        let bad_ivc = crate::expr::parse_expr("bogus:x").unwrap();
        let mut p2 = ResolvedProperties {
            input_value_calc_prop: Some(DfdlProp::expression("{ bogus:x }", bad_ivc)),
            ..Default::default()
        };
        p2.in_scope_namespaces = alloc::vec![(
            alloc::string::String::from("xs"),
            alloc::string::String::from("http://www.w3.org/2001/XMLSchema"),
        )];
        let child2 = builder
            .add_term_with_props(
                crate::types::QName::local("child2"),
                crate::schema::ir::TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("child2"),
                    type_ir: crate::schema::ir::CompiledType::Simple(
                        crate::infoset::DfdlSimpleType::Int,
                    ),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p2,
            )
            .unwrap();

        let inner_seq = builder
            .add_term(
                crate::types::QName::local("inner_seq"),
                crate::schema::ir::TermKind::Sequence(crate::schema::ir::CompiledSequence {
                    members: alloc::vec![child1, child2],
                }),
            )
            .unwrap();

        let arr = builder
            .add_term(
                crate::types::QName::local("arr"),
                crate::schema::ir::TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("arr"),
                    type_ir: crate::schema::ir::CompiledType::Complex(inner_seq),
                    min_occurs: 0,
                    max_occurs: None,
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();

        let root_seq = builder
            .add_term(
                crate::types::QName::local("root_seq"),
                crate::schema::ir::TermKind::Sequence(crate::schema::ir::CompiledSequence {
                    members: alloc::vec![arr],
                }),
            )
            .unwrap();

        let root = builder
            .add_term(
                crate::types::QName::local("root"),
                crate::schema::ir::TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("root"),
                    type_ir: crate::schema::ir::CompiledType::Complex(root_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        builder.set_root(root);

        let err_res = builder.build_with_path_validation();
        let Err((_, warns)) = err_res else {
            panic!("expected namespace validation error on child2");
        };
        assert!(
            warns.iter().any(|w| w == "pre-build warning"),
            "missing pre-build warning in {:?}",
            warns
        );
        assert!(
            warns
                .iter()
                .any(|w| w.contains("deprecatedLastUpStepToResolveToArray")),
            "missing path validation warning emitted before error in {:?}",
            warns
        );
    }

    #[test]
    fn test_dc03_escape_scheme_and_dispatch_key_precompiled_asts() {
        use crate::expr::properties::PropertyStore;
        use crate::schema::ir::{BinaryNumberRep, CompiledElement, CompiledType, TermKind};
        use crate::types::QName;

        let mut store = PropertyStore::new();
        store.set_property("representation", "text").unwrap();
        store.set_property("encoding", "US-ASCII").unwrap();
        store.set_property("escapeKind", "escapeCharacter").unwrap();
        store.set_property("escapeCharacter", "{ ../esc }").unwrap();
        store
            .set_property("escapeEscapeCharacter", "{ ../eesc }")
            .unwrap();
        store.set_property("choiceDispatchKey", "{ ../tag }").unwrap();
        let props = store.to_resolved_properties(None).unwrap();

        let scheme = props.escape_scheme.as_ref().unwrap();
        assert!(scheme.escape_character_ast.is_some());
        assert!(scheme.escape_escape_character_ast.is_some());
        assert!(props.lookup_dfdl_property_ast("escapeCharacter").is_some());
        assert!(props
            .lookup_dfdl_property_ast("escapeEscapeCharacter")
            .is_some());
        assert!(props.lookup_dfdl_property_ast("choiceDispatchKey").is_some());

        let bin_props = ResolvedProperties {
            representation: Representation::Binary,
            binary_number_rep: BinaryNumberRep::Binary,
            ..Default::default()
        };
        assert!(bin_props.lookup_dfdl_property_ast("escapeCharacter").is_none());
        let mut b = crate::schema::builder::SchemaBuilder::new();
        let root = b
            .add_term_with_props(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    name: QName::local("r"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        b.set_root(root);
        let built = b.build().unwrap();
        assert!(built.root_term().unwrap().properties.escape_scheme.is_some());
    }
