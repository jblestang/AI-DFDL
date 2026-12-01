//! Unit tests for CompiledSchema IR, escape schemes, facets, and path validation.

use alloc::{sync::Arc, vec::Vec};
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

        let schema = CompiledSchema {
            root_element_id: NodeId(0),
            terms: Vec::from([term]),
            variable_map: Default::default(),
            disallow_signed_integer_length_1bit: false,
            max_occurs_bounds: None,
            unqualified_path_step_policy: Default::default(),
            max_hex_binary_length_in_bytes: None,
            max_skip_length_in_bytes: crate::limits::DEFAULT_MAX_SKIP_LENGTH_IN_BYTES,
            disallow_expression_result_coercion: false,
            term_representation: Vec::new(),
            warnings: Vec::new(),
            source_name: None,
        };

        let root = schema.root_term().unwrap();
        assert_eq!(root.id, NodeId(0));
        assert_eq!(root.name.local_name, "root");
        assert_eq!(schema.find_term_by_name("root"), Some(NodeId(0)));
        assert!(schema.term_has_representation(NodeId(0)));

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
        };

        // Escapes extra chars and escape character itself
        let unp = char_scheme.escape_text("a,b/c", None, None, None, None, &[","]);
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
        };
        let unp_block = block_scheme.escape_text("data]end", None, None, None, None, &[","]);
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
        };
        assert_eq!(empty_scheme.escape_text("raw", None, None, None, None, &[]), "raw");

        let empty_block = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeBlock,
            escape_character: None,
            escape_escape_character: None,
            escape_block_start: None,
            escape_block_end: None,
            extra_escaped_characters: alloc::vec![],
            generate_escape_block: GenerateEscapeBlock::WhenNeeded,
        };
        assert_eq!(empty_block.escape_text("raw", None, None, None, None, &[]), "raw");

        let block_esc_esc = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeBlock,
            escape_character: None,
            escape_escape_character: Some("#".into()),
            escape_block_start: Some("[".into()),
            escape_block_end: Some("]".into()),
            extra_escaped_characters: alloc::vec![],
            generate_escape_block: GenerateEscapeBlock::Always,
        };
        assert_eq!(block_esc_esc.escape_text("a#b]c", None, None, None, None, &[]), "[a##b#]c]");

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

        let schema = CompiledSchema {
            root_element_id: NodeId(0),
            terms: alloc::vec![root_term, root_seq_term, child_term, seq_child_term, grand_term, choice_term, branch_term, grp_term],
            variable_map: Default::default(),
            disallow_signed_integer_length_1bit: false,
            max_occurs_bounds: None,
            unqualified_path_step_policy: Default::default(),
            max_hex_binary_length_in_bytes: None,
            max_skip_length_in_bytes: crate::limits::DEFAULT_MAX_SKIP_LENGTH_IN_BYTES,
            disallow_expression_result_coercion: false,
            term_representation: Vec::new(),
            warnings: Vec::new(),
            source_name: None,
        };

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
        let mut schema = schema;
        assert!(schema.validate_query_style_paths().is_ok());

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
        let mut schema_with_arr = schema;
        schema_with_arr.terms.push(array_term);
        if let TermKind::Sequence(ref mut s) = schema_with_arr.terms[1].kind {
            s.members.push(NodeId(4));
        }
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
        let attr_axis_path = InfosetPath::parse("//child[@*]");
        let attr_err = schema_with_arr
            .check_path_for_query_style(&attr_axis_path)
            .unwrap_err()
            .to_string();
        assert!(attr_err.contains("unsupported axis"));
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
        schema_with_arr.terms.push(opt_term);
        if let TermKind::Sequence(ref mut s) = schema_with_arr.terms[1].kind {
            s.members.push(NodeId(8));
        }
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
        let mut seg_schema = b2.build().unwrap();
        assert!(seg_schema.validate_query_style_paths().is_ok());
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
        let mut schema = b.build().unwrap();
        assert!(schema.validate_query_style_paths().is_ok());
        assert!(schema
            .warnings
            .iter()
            .any(|w| w.contains("deprecatedLastUpStepToResolveToArray")));
        assert!(schema
            .warnings
            .iter()
            .any(|w| w.contains("query-style") && w.contains("dup")));
    }
