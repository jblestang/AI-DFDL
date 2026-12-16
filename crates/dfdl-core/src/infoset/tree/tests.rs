#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::arithmetic_side_effects
)]
use super::*;
use crate::error::DFDLErrorKind;
use crate::infoset::events::{InfosetEvent, InfosetEventSink, InfosetSource};
use crate::infoset::value::DfdlValue;
use crate::limits::ResourceLimits;
use crate::types::{InfosetPath, QName};

#[test]
fn test_infoset_tree_building_and_event_roundtrip() {
    let qn_root = QName::local("root");
    let qn_item = QName::local("item");

    let mut builder = InfosetBuilder::with_limits(ResourceLimits::default());
    builder.push_event(InfosetEvent::StartDocument).unwrap();
    builder
        .push_event(InfosetEvent::StartElement {
            name: qn_root.clone(),
            is_nil: false,
        })
        .unwrap();
    builder
        .push_event(InfosetEvent::SimpleValue {
            name: qn_item.clone(),
            value: DfdlValue::Int(42),
        })
        .unwrap();
    builder
        .push_event(InfosetEvent::EndElement {
            name: qn_root.clone(),
        })
        .unwrap();
    builder.push_event(InfosetEvent::EndDocument).unwrap();

    let doc = builder.build().unwrap();
    assert_eq!(doc.total_nodes, 2);

    let mut source = InfosetTreeSource::from_document(&doc).unwrap();
    assert_eq!(
        source.next_event().unwrap(),
        Some(InfosetEvent::StartDocument)
    );
    assert!(matches!(
        source.next_event().unwrap(),
        Some(InfosetEvent::StartElement { .. })
    ));
    assert!(matches!(
        source.next_event().unwrap(),
        Some(InfosetEvent::SimpleValue { .. })
    ));
    assert!(matches!(
        source.next_event().unwrap(),
        Some(InfosetEvent::EndElement { .. })
    ));
    assert_eq!(
        source.next_event().unwrap(),
        Some(InfosetEvent::EndDocument)
    );
}

#[test]
fn test_active_doc_stack_hierarchy_resolution() {
    use crate::infoset::events::InfosetEventSink;
    let qn_root = QName::local("root");
    let qn_table = QName::local("table");
    let qn_x = QName::local("_x");

    let mut builder = InfosetBuilder::new();
    builder
        .push_event(InfosetEvent::StartElement {
            name: qn_root.clone(),
            is_nil: false,
        })
        .unwrap();
    builder
        .push_event(InfosetEvent::StartElement {
            name: qn_table.clone(),
            is_nil: false,
        })
        .unwrap();
    builder
        .push_event(InfosetEvent::SimpleValue {
            name: qn_x.clone(),
            value: DfdlValue::Int(100),
        })
        .unwrap();

    // While root and table are still open on stack, active_doc must reflect full hierarchy
    let active_doc = builder.try_active_doc().unwrap();
    let path = InfosetPath::parse("/root/table/_x");
    let found = active_doc.find_element(&path);
    assert!(found.is_some());
    assert_eq!(
        found.unwrap().state,
        crate::infoset::state::ElementState::Value(DfdlValue::Int(100))
    );

    let path_dot = InfosetPath::parse("/./root/table/_x");
    assert!(active_doc.find_element(&path_dot).is_none());

    let path_dotdot = InfosetPath::parse("/../root/table/_x");
    assert!(active_doc.find_element(&path_dotdot).is_none());

    // Zero-copy builder element resolution directly against in-progress stack (no active_doc clone)
    let found_builder = builder.find_element(&path);
    assert!(found_builder.is_some());
    assert_eq!(
        found_builder.unwrap().state,
        crate::infoset::state::ElementState::Value(DfdlValue::Int(100))
    );
    assert!(builder.find_element(&InfosetPath::parse("/root/table")).is_some());
}

#[test]
fn test_infoset_tree_extended_coverage() {
    use crate::types::UnqualifiedPathStepPolicy;

    // 1. strip_hidden
    let mut builder = InfosetBuilder::new();
    builder.push_event_with_hidden(InfosetEvent::StartElement {
        name: QName::local("root"),
        is_nil: false,
    }, false).unwrap();
    builder.push_event_with_hidden(InfosetEvent::SimpleValue {
        name: QName::local("visible"),
        value: DfdlValue::Int(1),
    }, false).unwrap();
    builder.push_event_with_hidden(InfosetEvent::SimpleValue {
        name: QName::local("secret"),
        value: DfdlValue::Int(99),
    }, true).unwrap();
    builder.push_event_with_hidden(InfosetEvent::EndElement {
        name: QName::local("root"),
    }, false).unwrap();

    let doc = builder.build().unwrap();
    assert_eq!(doc.total_nodes, 3);
    let stripped = doc.strip_hidden();
    assert_eq!(stripped.total_nodes, 2);
    assert!(stripped.find_element(&InfosetPath::parse("/root/visible")).is_some());
    assert!(stripped.find_element(&InfosetPath::parse("/root/secret")).is_none());

    // 2. checkpoint and rollback
    let mut b2 = InfosetBuilder::new();
    b2.push_event(InfosetEvent::StartElement {
        name: QName::local("root"),
        is_nil: false,
    }).unwrap();
    let cp = b2.checkpoint();
    b2.push_event(InfosetEvent::SimpleValue {
        name: QName::local("tmp"),
        value: DfdlValue::String("temp".into()),
    }).unwrap();
    assert_eq!(b2.current_child_count(), 1);
    b2.rollback(cp);
    assert_eq!(b2.current_child_count(), 0);

    // 3. current_path, count_child_occurrences, and reordering
    b2.push_event(InfosetEvent::SimpleValue {
        name: QName::local("c"),
        value: DfdlValue::Int(3),
    }).unwrap();
    b2.push_event(InfosetEvent::SimpleValue {
        name: QName::local("a"),
        value: DfdlValue::Int(1),
    }).unwrap();
    b2.push_event(InfosetEvent::SimpleValue {
        name: QName::local("b"),
        value: DfdlValue::Int(2),
    }).unwrap();

    assert_eq!(b2.count_child_occurrences("a"), 1);
    assert_eq!(b2.count_child_occurrences("c"), 1);
    assert_eq!(b2.count_child_occurrences("missing"), 0);
    assert_eq!(b2.current_child_count(), 3);

    b2.reorder_children_from(0, &["a", "b", "c"]);
    let root_elem = b2.stack.first().unwrap();
    let first_child_name = match &root_elem.children[0] {
        InfosetNode::Element(e) => &e.name.local_name,
    };
    assert_eq!(first_child_name, "a");

    // 4. Policy checked path search: wildcard, clark notation, qualified, and policies
    let mut b_policy = InfosetBuilder::new();
    b_policy.push_event(InfosetEvent::StartElement {
        name: QName::local("root"),
        is_nil: false,
    }).unwrap();
    b_policy.push_event(InfosetEvent::SimpleValue {
        name: QName::with_namespace("http://example.com/ns", "item", Some("ex")),
        value: DfdlValue::String("namespaced".into()),
    }).unwrap();
    b_policy.push_event(InfosetEvent::SimpleValue {
        name: QName::local("plain"),
        value: DfdlValue::String("plain".into()),
    }).unwrap();
    b_policy.push_event(InfosetEvent::NilValue {
        name: QName::local("nildata"),
    }).unwrap();
    b_policy.push_event(InfosetEvent::EndElement {
        name: QName::local("root"),
    }).unwrap();

    let doc_policy = b_policy.build().unwrap();

    // Wildcard
    let res_wild = doc_policy.find_element_with_policy_checked(
        &InfosetPath::parse("/root/*"),
        1,
        false,
        UnqualifiedPathStepPolicy::NoNamespace,
        &[],
    );
    assert!(res_wild.is_ok());

    // Clark notation
    let clark_path = InfosetPath::parse("/root/{http://example.com/ns}item");
    let res_clark = doc_policy.find_element_with_policy_checked(
        &clark_path,
        1,
        false,
        UnqualifiedPathStepPolicy::NoNamespace,
        &[],
    );
    assert!(res_clark.unwrap().is_some());

    // Qualified step with in_scope_namespaces
    let ns_pair = (alloc::string::String::from("ex"), alloc::string::String::from("http://example.com/ns"));
    let q_path = InfosetPath::parse("/root/ex:item");
    let res_q = doc_policy.find_element_with_policy_checked(
        &q_path,
        1,
        false,
        UnqualifiedPathStepPolicy::NoNamespace,
        &[ns_pair],
    );
    assert!(res_q.unwrap().is_some());

    // Policies: DefaultNamespace and PreferDefaultNamespace
    let plain_path = InfosetPath::parse("/root/plain");
    let res_def = doc_policy.find_element_with_policy_checked(
        &plain_path,
        1,
        false,
        UnqualifiedPathStepPolicy::DefaultNamespace,
        &[],
    );
    assert!(res_def.unwrap().is_some());

    let res_pref = doc_policy.find_element_with_policy_checked(
        &plain_path,
        1,
        false,
        UnqualifiedPathStepPolicy::PreferDefaultNamespace,
        &[],
    );
    assert!(res_pref.unwrap().is_some());

    // InfosetTreeSource flattening NilValue
    let mut src = InfosetTreeSource::from_document(&doc_policy).unwrap();
    let mut found_nil = false;
    while let Some(ev) = src.next_event().unwrap() {
        if matches!(ev, InfosetEvent::NilValue { .. }) {
            found_nil = true;
        }
    }
    assert!(found_nil);

    // Root EmptyValue and NilValue
    let mut b_empty_root = InfosetBuilder::new();
    b_empty_root.push_event(InfosetEvent::EmptyValue { name: QName::local("emptyRoot") }).unwrap();
    let doc_empty = b_empty_root.build().unwrap();
    assert_eq!(doc_empty.total_nodes, 1);

    let mut b_nil_root = InfosetBuilder::new();
    b_nil_root.push_event(InfosetEvent::NilValue { name: QName::local("nilRoot") }).unwrap();
    let doc_nil = b_nil_root.build().unwrap();
    assert_eq!(doc_nil.total_nodes, 1);

    // InfosetTreeSource flattening EmptyValue
    let mut src_empty = InfosetTreeSource::from_document(&doc_empty).unwrap();
    let mut found_empty = false;
    while let Some(ev) = src_empty.next_event().unwrap() {
        if matches!(ev, InfosetEvent::EmptyValue { .. }) {
            found_empty = true;
        }
    }
    assert!(found_empty);

    // 1. Clark notation and wildcard path lookup in find_element (lines 250-261)
    let mut root_elem = InfosetElement::complex(QName::local("root"));
    let child1 = InfosetElement::simple(QName::with_namespace("http://example.com", "child", Some("ex")), ElementState::Value(DfdlValue::String("c1".into())));
    let child2 = InfosetElement::simple(QName::with_namespace("http://example.com", "child", Some("ex")), ElementState::Value(DfdlValue::String("c2".into())));
    root_elem.try_add_child(InfosetNode::Element(child1)).unwrap();
    root_elem.try_add_child(InfosetNode::Element(child2)).unwrap();
    let doc_clark = InfosetDocument { root: Some(root_elem), total_nodes: 3 };

    let path_clark = InfosetPath::from_parts(alloc::vec!["root".into(), "{http://example.com}child[1]".into()], true);
    let found_clark = doc_clark.find_element_with_policy_checked(&path_clark, 1, false, crate::types::UnqualifiedPathStepPolicy::NoNamespace, &[]).unwrap();
    assert!(found_clark.is_some());

    let path_wild = InfosetPath::from_parts(alloc::vec!["root".into(), "*[1]".into()], true);
    let found_wild = doc_clark.find_element_with_policy_checked(&path_wild, 1, false, crate::types::UnqualifiedPathStepPolicy::NoNamespace, &[]).unwrap();
    assert!(found_wild.is_some());

    // 2. Ambiguous query-style path without predicate returns SchemaDefinition error (lines 371-394)
    let path_ambig = InfosetPath::from_parts(alloc::vec!["root".into(), "{http://example.com}child".into()], true);
    let err_ambig = doc_clark.find_element_with_policy_checked(&path_ambig, 0, false, crate::types::UnqualifiedPathStepPolicy::NoNamespace, &[]).unwrap_err();
    assert_eq!(err_ambig.kind, DFDLErrorKind::SchemaDefinition);

    // 3. InfosetBuilder empty build and unclosed stack build (lines 662-668)
    let b_empty = InfosetBuilder::new();
    let doc_empty_b = b_empty.build().unwrap();
    assert!(doc_empty_b.root.is_none());

    let mut b_unclosed = InfosetBuilder::new();
    b_unclosed.push_event(InfosetEvent::StartElement { name: QName::local("unclosed"), is_nil: false }).unwrap();
    let doc_unclosed = b_unclosed.build().unwrap();
    assert!(doc_unclosed.root.is_some());

    // 4. EndElement error branches (empty stack & mismatched name) (lines 701-708)
    let mut b_orphan_end = InfosetBuilder::new();
    assert!(b_orphan_end.push_event(InfosetEvent::EndElement { name: QName::local("orphan") }).is_err());

    let mut b_mismatch_end = InfosetBuilder::new();
    b_mismatch_end.push_event(InfosetEvent::StartElement { name: QName::local("actual"), is_nil: false }).unwrap();
    assert!(b_mismatch_end.push_event(InfosetEvent::EndElement { name: QName::local("different") }).is_err());

    // 5. InfosetTreeSource flattening nested complex elements (lines 819-830)
    let mut src_nested = InfosetTreeSource::from_document(&doc_clark).unwrap();
    let mut ev_count = 0;
    while src_nested.next_event().unwrap().is_some() {
        ev_count += 1;
    }
    assert!(ev_count >= 5);

    // 6. Default implementations, active_doc, and builder inspection (lines 96-98, 472-474, 512-535)
    let default_doc = InfosetDocument::default();
    assert_eq!(default_doc.total_nodes, 0);

    let mut default_builder = InfosetBuilder::default();
    assert!(default_builder.document().root.is_none());
    assert_eq!(default_builder.try_active_doc().unwrap().total_nodes, 0);

    default_builder.push_event(InfosetEvent::StartElement { name: QName::local("active_root"), is_nil: false }).unwrap();
    let active_doc = default_builder.try_active_doc().unwrap();
    assert!(active_doc.root.is_some());

    // 7. current_child_count and reorder_children_from edge branches (lines 618-637)
    let mut b_count = InfosetBuilder::new();
    assert_eq!(b_count.current_child_count(), 0);
    b_count.reorder_children_from(5, &["a", "b"]);

    b_count.push_event(InfosetEvent::SimpleValue { name: QName::local("root_val"), value: DfdlValue::Int(1) }).unwrap();
    assert_eq!(b_count.current_child_count(), 0);
    b_count.reorder_children_from(0, &["root_val"]);

    // 8. Nesting limit exhaustion and EmptyValue in parent element (lines 684, 733)
    let mut b_limits = InfosetBuilder::with_limits(ResourceLimits { max_nesting_depth: 1, ..Default::default() });
    b_limits.push_event(InfosetEvent::StartElement { name: QName::local("l1"), is_nil: false }).unwrap();
    assert!(b_limits.push_event(InfosetEvent::StartElement { name: QName::local("l2"), is_nil: false }).is_err());

    let mut b_empty_val = InfosetBuilder::new();
    b_empty_val.push_event(InfosetEvent::StartElement { name: QName::local("parent"), is_nil: false }).unwrap();
    b_empty_val.push_event(InfosetEvent::EmptyValue { name: QName::local("empty_child") }).unwrap();
    b_empty_val.push_event(InfosetEvent::EndElement { name: QName::local("parent") }).unwrap();
    let doc_empty_val = b_empty_val.build().unwrap();
    assert!(doc_empty_val.root.is_some());

    // 9. InfosetTreeSource with EmptyValue and NilValue elements (lines 797-810)
    let mut doc_nil_empty = InfosetDocument::new();
    let mut root_nil = InfosetElement::complex(QName::local("root"));
    root_nil.try_add_child(InfosetNode::Element(InfosetElement::simple(QName::local("e1"), ElementState::Empty))).unwrap();
    root_nil.try_add_child(InfosetNode::Element(InfosetElement::simple(QName::local("e2"), ElementState::Nil))).unwrap();
    doc_nil_empty.root = Some(root_nil);
    let mut src_ne = InfosetTreeSource::from_document(&doc_nil_empty).unwrap();
    let mut ne_events = alloc::vec![];
    while let Some(ev) = src_ne.next_event().unwrap() {
        ne_events.push(ev);
    }
    assert!(ne_events.len() >= 6);

    // 10. Explicit index out of bounds in find_element (line 405)
    let path_oob = InfosetPath::from_parts(alloc::vec!["root".into(), "child[99]".into()], true);
    let res_oob = doc_clark.find_element_with_policy_checked(&path_oob, 1, false, crate::types::UnqualifiedPathStepPolicy::NoNamespace, &[]).unwrap();
    assert!(res_oob.is_none());
}

/// Tests remaining edge cases in tree navigation, occurrence counting,
/// ambiguous path error formatting, and child reordering.
///
/// Verifies that:
/// 1. `count_child_occurrences` returns 0 when the root name does not match the target.
/// 2. `current_path` correctly appends index suffixes for multiple sibling elements.
/// 3. Ambiguous path step errors properly format prefix and namespace variants.
/// 4. Path traversal over nonexistent intermediate or leaf steps returns `Ok(None)`.
/// 5. Child reordering safely returns when `start_index` exceeds child count.
#[test]
fn test_tree_extended_edge_coverage() {
    // 1. count_child_occurrences on doc root non-match (line 606)
    let mut b_occ = InfosetBuilder::new();
    b_occ.push_event(InfosetEvent::SimpleValue { name: QName::local("root_elem"), value: DfdlValue::Int(42) }).unwrap();
    assert_eq!(b_occ.count_child_occurrences("non_matching"), 0);
    assert_eq!(b_occ.count_child_occurrences("root_elem"), 1);

    // 2. current_path with multiple siblings in stack (line 559)
    let mut b_path = InfosetBuilder::new();
    b_path.push_event(InfosetEvent::StartElement { name: QName::local("root"), is_nil: false }).unwrap();
    b_path.push_event(InfosetEvent::SimpleValue { name: QName::local("item"), value: DfdlValue::Int(1) }).unwrap();
    b_path.push_event(InfosetEvent::StartElement { name: QName::local("item"), is_nil: false }).unwrap();
    let path = b_path.try_current_path().unwrap();
    assert!(path.segments().iter().any(|s| s.contains("item[2]")));

    // 3. Ambiguous path errors with namespace and prefix combinations (lines 375-380)
    let mut doc_ambig = InfosetDocument::new();
    let mut root_ambig = InfosetElement::complex(QName::local("root"));
    // First match has prefix and namespace
    let e1 = InfosetElement::simple(QName::with_namespace("urn:test", "multi", Some("pfx")), ElementState::Value(DfdlValue::Int(1)));
    let e2 = InfosetElement::simple(QName::with_namespace("urn:test", "multi", Some("pfx")), ElementState::Value(DfdlValue::Int(2)));
    root_ambig.try_add_child(InfosetNode::Element(e1)).unwrap();
    root_ambig.try_add_child(InfosetNode::Element(e2)).unwrap();
    doc_ambig.root = Some(root_ambig);

    let p_ambig = InfosetPath::from_parts(alloc::vec!["root".into(), "{urn:test}multi".into()], true);
    let err_ambig1 = doc_ambig.find_element_with_policy_checked(&p_ambig, 0, false, crate::types::UnqualifiedPathStepPolicy::NoNamespace, &[]).unwrap_err();
    assert!(err_ambig1.message.as_str().contains("pfx:{urn:test}"));

    // Match with namespace but no prefix (line 379)
    let mut doc_ambig2 = InfosetDocument::new();
    let mut root_ambig2 = InfosetElement::complex(QName::local("root"));
    let e3 = InfosetElement::simple(QName::with_namespace("urn:test2", "multi2", None), ElementState::Value(DfdlValue::Int(1)));
    let e4 = InfosetElement::simple(QName::with_namespace("urn:test2", "multi2", None), ElementState::Value(DfdlValue::Int(2)));
    root_ambig2.try_add_child(InfosetNode::Element(e3)).unwrap();
    root_ambig2.try_add_child(InfosetNode::Element(e4)).unwrap();
    doc_ambig2.root = Some(root_ambig2);

    let p_ambig2 = InfosetPath::from_parts(alloc::vec!["root".into(), "{urn:test2}multi2".into()], true);
    let err_ambig2 = doc_ambig2.find_element_with_policy_checked(&p_ambig2, 0, false, crate::types::UnqualifiedPathStepPolicy::NoNamespace, &[]).unwrap_err();
    assert!(err_ambig2.message.as_str().contains("{urn:test2}"));

    // Match with prefix in step but no prefix on element (line 377)
    let p_ambig3 = InfosetPath::from_parts(alloc::vec!["root".into(), "ns:multi2".into()], true);
    let ns_scope = [(alloc::string::String::from("ns"), alloc::string::String::from("urn:test2"))];
    let err_ambig3 = doc_ambig2.find_element_with_policy_checked(&p_ambig3, 0, false, crate::types::UnqualifiedPathStepPolicy::NoNamespace, &ns_scope).unwrap_err();
    assert!(err_ambig3.message.as_str().contains("ns:{urn:test2}"));

    // 4. Missing intermediate and leaf step traversal (lines 418, 424)
    let p_nonexistent_leaf = InfosetPath::from_parts(alloc::vec!["root".into(), "does_not_exist".into()], true);
    let res_leaf = doc_ambig.find_element_with_policy_checked(&p_nonexistent_leaf, 0, false, crate::types::UnqualifiedPathStepPolicy::NoNamespace, &[]).unwrap();
    assert!(res_leaf.is_none());

    let p_nonexistent_mid = InfosetPath::from_parts(alloc::vec!["root".into(), "missing_parent".into(), "child".into()], true);
    let res_mid = doc_ambig.find_element_with_policy_checked(&p_nonexistent_mid, 0, false, crate::types::UnqualifiedPathStepPolicy::NoNamespace, &[]).unwrap();
    assert!(res_mid.is_none());

    // 5. reorder_children_from beyond child bounds (line 637)
    let mut b_reorder = InfosetBuilder::new();
    b_reorder.push_event(InfosetEvent::StartElement { name: QName::local("r"), is_nil: false }).unwrap();
    b_reorder.push_event(InfosetEvent::SimpleValue { name: QName::local("c"), value: DfdlValue::Int(1) }).unwrap();
    b_reorder.reorder_children_from(100, &["c"]);

    // 6. Explicit index within matches range (lines 397-404)
    // Verify indexing array elements by 1-based index returns the exact child
    let p_exp_idx = InfosetPath::from_parts(alloc::vec!["root".into(), "{urn:test}multi[1]".into()], true);
    let elem_exp = doc_ambig.find_element_with_policy_checked(&p_exp_idx, 0, false, crate::types::UnqualifiedPathStepPolicy::NoNamespace, &[]).unwrap();
    assert!(elem_exp.is_some());
    if let Some(el) = elem_exp {
        assert_eq!(el.state, ElementState::Value(DfdlValue::Int(1)));
    }

    // 7. Last step occurs_index resolution on multiple matches (lines 408-415)
    // Occurs index selects the matching occurrence in array context
    let p_self_ref = InfosetPath::from_parts(alloc::vec!["root".into(), "{urn:test}multi".into()], true);
    let elem_occurs = doc_ambig.find_element_with_policy_checked(&p_self_ref, 2, true, crate::types::UnqualifiedPathStepPolicy::NoNamespace, &[]).unwrap();
    assert!(elem_occurs.is_some());
    if let Some(el) = elem_occurs {
        assert_eq!(el.state, ElementState::Value(DfdlValue::Int(2)));
    }

    // 8. EventStream flattening with Empty and Nil element states (lines 796-810)
    // Verify EventStream round-trips both empty element and nillable element variants
    let mut doc_states = InfosetDocument::new();
    let mut root_states = InfosetElement::complex(QName::local("r_states"));
    let e_empty = InfosetElement::simple(QName::local("e_empty"), ElementState::Empty);
    let e_nil = InfosetElement::simple(QName::local("e_nil"), ElementState::Nil);
    root_states.try_add_child(InfosetNode::Element(e_empty)).unwrap();
    root_states.try_add_child(InfosetNode::Element(e_nil)).unwrap();
    doc_states.root = Some(root_states);

    let mut stream = InfosetTreeSource::from_document(&doc_states).unwrap();
    let mut events = Vec::new();
    while let Some(ev) = stream.next_event().unwrap() {
        events.push(ev);
    }
    assert!(events.iter().any(|ev| matches!(ev, InfosetEvent::EmptyValue { .. })));
    assert!(events.iter().any(|ev| matches!(ev, InfosetEvent::NilValue { .. })));

    // 9. UnqualifiedPathStepPolicy coverage: DefaultNamespace and PreferDefaultNamespace
    // Exercises child resolution when default namespace is configured or absent
    let mut doc_policy = InfosetDocument::new();
    let mut root_policy = InfosetElement::complex(QName::local("r_pol"));
    let child_no_ns = InfosetElement::simple(QName::local("item"), ElementState::Value(DfdlValue::Int(10)));
    let child_with_ns = InfosetElement::simple(QName::with_namespace("urn:default", "item", None), ElementState::Value(DfdlValue::Int(20)));
    root_policy.try_add_child(InfosetNode::Element(child_no_ns)).unwrap();
    root_policy.try_add_child(InfosetNode::Element(child_with_ns)).unwrap();
    doc_policy.root = Some(root_policy);

    let p_item = InfosetPath::from_parts(alloc::vec!["r_pol".into(), "item".into()], true);
    // DefaultNamespace with no default uri configured matches child without namespace
    let found_no_ns = doc_policy.find_element_with_policy_checked(&p_item, 0, false, crate::types::UnqualifiedPathStepPolicy::DefaultNamespace, &[]).unwrap();
    assert!(found_no_ns.is_some());

    // PreferDefaultNamespace when default uri is present matches child with default namespace
    let ns_def = [(alloc::string::String::new(), alloc::string::String::from("urn:default"))];
    let found_def_ns = doc_policy.find_element_with_policy_checked(&p_item, 0, false, crate::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace, &ns_def).unwrap();
    assert!(found_def_ns.is_some());

    // 10. Clark notation path step: {urn:default}item
    let p_clark = InfosetPath::from_parts(alloc::vec!["r_pol".into(), "{urn:default}item".into()], true);
    let found_clark = doc_policy.find_element_with_policy_checked(&p_clark, 0, false, crate::types::UnqualifiedPathStepPolicy::NoNamespace, &[]).unwrap();
    assert!(found_clark.is_some());

    // 11. Qualified path step where prefix is on element itself (lines 270-274)
    let mut doc_pfx = InfosetDocument::new();
    let mut root_pfx = InfosetElement::complex(QName::local("r_pfx"));
    let child_pfx = InfosetElement::simple(QName::with_namespace("urn:my", "child", Some("my_pfx")), ElementState::Value(DfdlValue::Int(30)));
    root_pfx.try_add_child(InfosetNode::Element(child_pfx)).unwrap();
    doc_pfx.root = Some(root_pfx);
    let p_pfx = InfosetPath::from_parts(alloc::vec!["r_pfx".into(), "my_pfx:child".into()], true);
    let found_pfx = doc_pfx.find_element_with_policy_checked(&p_pfx, 0, false, crate::types::UnqualifiedPathStepPolicy::NoNamespace, &[]).unwrap();
    assert!(found_pfx.is_some());

    // 12. PreferDefaultNamespace must NOT fall back to foreign namespaces (P0-14)
    let mut doc_other = InfosetDocument::new();
    let mut root_other = InfosetElement::complex(QName::local("r_pol"));
    let child_other = InfosetElement::simple(QName::with_namespace("urn:other", "item", None), ElementState::Value(DfdlValue::Int(40)));
    root_other.try_add_child(InfosetNode::Element(child_other)).unwrap();
    doc_other.root = Some(root_other);
    let found_other = doc_other.find_element_with_policy_checked(&p_item, 0, false, crate::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace, &ns_def).unwrap();
    assert!(found_other.is_none());

    // 13. PreferDefaultNamespace without default uri also must NOT match namespaced children
    let found_other_no_def = doc_other.find_element_with_policy_checked(&p_item, 0, false, crate::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace, &[]).unwrap();
    assert!(found_other_no_def.is_none());
}

/// Verifies strict DFDL/XSD 1.0 namespace matching for prefixed and Clark-notation path steps.
///
/// A prefixed or Clark step must NOT match an unqualified local element (no namespace).
#[test]
fn test_prefixed_and_clark_strict_namespace_matching() {
    let mut doc = InfosetDocument::new();
    let mut root = InfosetElement::complex(QName::local("root"));

    // Unqualified child element (no namespace, no prefix)
    let unqual_child = InfosetElement::simple(
        QName::local("field"),
        ElementState::Value(DfdlValue::Int(100)),
    );
    root.try_add_child(InfosetNode::Element(unqual_child)).unwrap();
    doc.root = Some(root);

    let in_scope_ns = [("ms".into(), "urn:nato:stanag".into())];

    // 1. Prefixed step ms:field does NOT match unqualified element
    let p_prefixed = InfosetPath::from_parts(alloc::vec!["root".into(), "ms:field".into()], true);
    let found_pfx = doc
        .find_element_with_policy_checked(
            &p_prefixed,
            0,
            false,
            crate::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace,
            &in_scope_ns,
        )
        .unwrap();
    assert!(found_pfx.is_none());

    // 2. Clark notation step {urn:nato:stanag}field does NOT match unqualified element
    let p_clark = InfosetPath::from_parts(
        alloc::vec!["root".into(), "{urn:nato:stanag}field".into()],
        true,
    );
    let found_clark = doc
        .find_element_with_policy_checked(
            &p_clark,
            0,
            false,
            crate::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace,
            &in_scope_ns,
        )
        .unwrap();
    assert!(found_clark.is_none());

    // 3. When a qualified child exists, both prefixed and Clark steps match the qualified child
    let mut doc_both = InfosetDocument::new();
    let mut root_both = InfosetElement::complex(QName::local("root"));
    let unqual = InfosetElement::simple(
        QName::local("field"),
        ElementState::Value(DfdlValue::Int(1)),
    );
    let qual = InfosetElement::simple(
        QName::with_namespace("urn:nato:stanag", "field", Some("ms")),
        ElementState::Value(DfdlValue::Int(2)),
    );
    root_both.try_add_child(InfosetNode::Element(unqual)).unwrap();
    root_both.try_add_child(InfosetNode::Element(qual)).unwrap();
    doc_both.root = Some(root_both);

    let found_qual = doc_both
        .find_element_with_policy_checked(
            &p_prefixed,
            0,
            false,
            crate::types::UnqualifiedPathStepPolicy::NoNamespace,
            &in_scope_ns,
        )
        .unwrap();
    assert!(found_qual.is_some());
    assert_eq!(found_qual.unwrap().name.namespace.as_deref(), Some("urn:nato:stanag"));

    let found_qual_clark = doc_both
        .find_element_with_policy_checked(
            &p_clark,
            0,
            false,
            crate::types::UnqualifiedPathStepPolicy::NoNamespace,
            &in_scope_ns,
        )
        .unwrap();
    assert!(found_qual_clark.is_some());
    assert_eq!(found_qual_clark.unwrap().name.namespace.as_deref(), Some("urn:nato:stanag"));
}

#[test]
fn test_strip_hidden_in_place_and_into_stripped_hidden() {
    // Document with no hidden elements: has_hidden_elements returns false, into_stripped_hidden is a fast no-op
    let mut root_clean = InfosetElement::complex(QName::local("Root"));
    root_clean.try_add_child(InfosetNode::Element(InfosetElement::simple(
        QName::local("Field1"),
        ElementState::Value(DfdlValue::Int(42)),
    ))).unwrap();
    let doc_clean = InfosetDocument::with_root(root_clean);
    assert!(!InfosetDocument::has_hidden_elements(doc_clean.root.as_ref().unwrap()));

    let stripped_clean = doc_clean.clone().into_stripped_hidden();
    assert_eq!(stripped_clean.total_nodes, 2);
    assert_eq!(stripped_clean.root.as_ref().unwrap().children.len(), 1);

    // Document with hidden elements
    let mut root_hidden = InfosetElement::complex(QName::local("Frame"));
    root_hidden.try_add_child(InfosetNode::Element(InfosetElement::simple(
        QName::local("PublicField"),
        ElementState::Value(DfdlValue::Int(10)),
    ))).unwrap();
    root_hidden.try_add_child(InfosetNode::Element(
        InfosetElement::simple(
            QName::local("HiddenPad"),
            ElementState::Value(DfdlValue::Int(99)),
        ).with_hidden(true)
    )).unwrap();
    let doc_hidden = InfosetDocument::with_root(root_hidden);
    assert!(InfosetDocument::has_hidden_elements(doc_hidden.root.as_ref().unwrap()));

    let stripped_doc = doc_hidden.into_stripped_hidden();
    assert_eq!(stripped_doc.total_nodes, 2); // Frame + PublicField
    assert_eq!(stripped_doc.root.as_ref().unwrap().children.len(), 1);
    match &stripped_doc.root.as_ref().unwrap().children[0] {
        InfosetNode::Element(ref e) => assert_eq!(e.name.local_name, "PublicField"),
    }
}

/// Verifies Wave C3 strict infoset path resolution and event omission rules:
/// Clark-notation `current_path`, strict `parent::` axis matching without sibling
/// fallback, predicate evaluation error propagation, strict root matching, and
/// omitting `ElementState::Absent` nodes in `InfosetTreeSource`.
#[test]
fn test_wave_c3_clark_paths_strict_axes_and_absent_events() {
    use crate::expr::eval::{eval_expr, ExprContext};
    use crate::expr::parse_expr;
    use crate::infoset::events::{InfosetEvent, InfosetEventSink};

    // 1. InfosetBuilder::current_path preserves Clark-notation namespaces ({ns}local).
    let mut builder = InfosetBuilder::new();
    let ns_root = QName::with_namespace("urn:test:ns", "root", Some("t"));
    let ns_child = QName::with_namespace("urn:test:ns", "child", Some("t"));
    builder.push_event(InfosetEvent::StartDocument).unwrap();
    builder
        .push_event(InfosetEvent::StartElement {
            name: ns_root.clone(),
            is_nil: false,
        })
        .unwrap();
    assert_eq!(builder.try_current_path().unwrap().segments(), ["{urn:test:ns}root"]);
    builder
        .push_event(InfosetEvent::SimpleValue {
            name: ns_child,
            value: DfdlValue::Int(7),
        })
        .unwrap();
    builder
        .push_event(InfosetEvent::EndElement { name: ns_root })
        .unwrap();
    builder.push_event(InfosetEvent::EndDocument).unwrap();

    // 2. Strict parent:: matching and strict root path lookup (/wrongroot & /root/root).
    let mut root = InfosetElement::complex(QName::local("root"));
    let mut child = InfosetElement::complex(QName::local("child"));
    child
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("leaf"),
            ElementState::Value(DfdlValue::Int(42)),
        )))
        .unwrap();
    root.try_add_child(InfosetNode::Element(child)).unwrap();
    root.try_add_child(InfosetNode::Element(InfosetElement::simple(
        QName::local("wrong"),
        ElementState::Value(DfdlValue::Int(99)),
    )))
    .unwrap();
    let absent_leaf = InfosetElement::simple(QName::local("absentLeaf"), ElementState::Absent);
    root.try_add_child(InfosetNode::Element(absent_leaf)).unwrap();
    let doc = InfosetDocument::with_root(root);

    // /wrongroot/child and /root/root/child must never resolve via root fallback.
    assert!(doc
        .find_element(&InfosetPath::parse("/wrongroot/child"))
        .is_none());
    assert!(doc
        .find_element(&InfosetPath::parse("/root/root/child"))
        .is_none());

    // parent::wrong evaluated from /root/child/leaf must fail rather than falling back to sibling /root/wrong.
    let leaf_path = InfosetPath::parse("/root/child/leaf");
    let mut leaf_ctx = ExprContext::new(Some(&doc), &leaf_path, &[]);
    let parent_wrong = parse_expr("parent::wrong").unwrap();
    assert!(eval_expr(&parent_wrong, &mut leaf_ctx).is_err());

    // Dynamic predicate errors must propagate instead of silently dropping/skipping steps.
    let root_path = InfosetPath::parse("/root");
    let mut root_ctx = ExprContext::new(Some(&doc), &root_path, &[]);
    let bad_pred = parse_expr("child[1 div 0]").unwrap();
    assert!(eval_expr(&bad_pred, &mut root_ctx).is_err());

    // 3. InfosetTreeSource omits ElementState::Absent elements when emitting events.
    let mut source = InfosetTreeSource::from_document(&doc).unwrap();
    let mut saw_absent = false;
    while let Some(ev) = source.next_event().unwrap() {
        let ev_name = match ev {
            InfosetEvent::StartElement { name, .. }
            | InfosetEvent::EndElement { name }
            | InfosetEvent::SimpleValue { name, .. }
            | InfosetEvent::EmptyValue { name }
            | InfosetEvent::NilValue { name } => Some(name),
            InfosetEvent::StartDocument | InfosetEvent::EndDocument => None,
        };
        if ev_name.is_some_and(|q| q.local_name == "absentLeaf") {
            saw_absent = true;
        }
    }
    assert!(!saw_absent);
}

#[test]
fn test_wave_pu25_node_limits_and_path_helper() {
    // P2-4: ResourceLimits::max_infoset_nodes enforced on StartElement / SimpleValue / fast push.
    let limits = crate::limits::ResourceLimits {
        max_infoset_nodes: 2,
        ..Default::default()
    };
    let mut b = InfosetBuilder::with_limits(limits);
    assert!(!b.is_root_closed());
    b.push_event(InfosetEvent::StartElement {
        name: QName::local("a"),
        is_nil: false,
    })
    .unwrap();
    // Recursive same-named child path appends before pushing inner <a>.
    let rec_path = b.try_current_path_for_element(Some("a")).unwrap();
    assert_eq!(alloc::format!("{}", rec_path), "/a/a");
    b.push_simple_value_with_location(QName::local("a"), DfdlValue::Int(1), false, None)
        .unwrap();
    let exceeded = b.push_simple_value_with_location(QName::local("b"), DfdlValue::Int(2), false, None);
    assert_eq!(exceeded.unwrap_err().kind, crate::error::DFDLErrorKind::ImplementationLimit);
    b.end_element(&QName::local("a")).unwrap();
    assert!(b.is_root_closed());
    assert_eq!(
        alloc::format!("{}", b.try_current_path_for_element(Some("a")).unwrap()),
        "/a"
    );
}

#[test]
fn test_wave_pu37_current_path_for_element_clark_and_index() {
    let mut b = InfosetBuilder::new();
    let root_qn = QName::with_namespace("urn:ns", "root", Some("tns"));
    let rec_qn = QName::with_namespace("urn:ns", "rec", Some("tns"));
    b.push_event(InfosetEvent::StartElement {
        name: root_qn.clone(),
        is_nil: false,
    })
    .unwrap();
    b.push_simple_value_with_location(rec_qn.clone(), DfdlValue::String("one".into()), false, None)
        .unwrap();
    assert_eq!(
        alloc::format!("{}", b.try_current_path_for_element(Some("rec")).unwrap()),
        "/{urn:ns}root/{urn:ns}rec"
    );
    b.push_simple_value_with_location(rec_qn, DfdlValue::String("two".into()), false, None)
        .unwrap();
    let p2 = b.try_current_path_for_element(Some("rec")).unwrap();
    assert_eq!(alloc::format!("{}", p2), "/{urn:ns}root/{urn:ns}rec[2]");
    assert_eq!(
        p2.last_step().and_then(|s| s.index_predicate),
        Some(2)
    );
}

#[test]
fn test_bare_local_name_fast_path_parity() {
    use super::query::bare_local_name;
    use crate::types::QNameRef;

    for sample in [
        "",
        "field",
        "camelCase_123-elem",
        "ns:foo",
        "tns:sub_item",
        "{urn:example}foo",
        "  paddedName  ",
        "donnée",
        "  {urn:x}nœud ",
    ] {
        assert_eq!(
            bare_local_name(sample),
            QNameRef::parse(sample).local,
            "mismatch on sample {:?}",
            sample
        );
    }
}

#[test]
fn test_infoset_builder_reset_and_take_document_retains_stack_capacity() {
    let mut b = InfosetBuilder::new();
    assert_eq!(b.stack.capacity(), 0);

    b.push_event(InfosetEvent::StartElement {
        name: QName::local("root"),
        is_nil: false,
    })
    .unwrap();
    let cap_after_first = b.stack.capacity();
    assert!(cap_after_first >= 4);

    b.push_simple_value_with_location(QName::local("leaf"), DfdlValue::Int(42), false, None)
        .unwrap();
    b.end_element(&QName::local("root")).unwrap();

    let doc1 = b.take_document().unwrap();
    assert_eq!(doc1.total_nodes, 2);
    assert!(b.document().root.is_none());
    assert_eq!(b.document().total_nodes, 0);
    assert_eq!(b.stack.capacity(), cap_after_first);

    // Next document reuse starts cleanly and produces an identical document.
    b.push_event(InfosetEvent::StartElement {
        name: QName::local("root"),
        is_nil: false,
    })
    .unwrap();
    b.push_simple_value_with_location(QName::local("leaf"), DfdlValue::Int(42), false, None)
        .unwrap();
    b.end_element(&QName::local("root")).unwrap();
    b.reset();
    assert!(b.document().root.is_none());
    assert_eq!(b.stack.capacity(), cap_after_first);
}
