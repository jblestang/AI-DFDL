//! Unit tests for [`InfosetArena`], checkpoints, hidden-stripping, and streaming adapters.

use super::*;
use crate::events::{InfosetEvent, InfosetEventSink, InfosetSource};
use crate::state::ElementState;
use crate::tree::{InfosetDocument, InfosetElement, InfosetNode};
use core::mem::size_of;
use dfdl_types::error::DFDLErrorKind;

/// Verifies compile-time type size budgets and zero-growth capacity reuse across `reset()`.
#[test]
fn test_arena_layout_sizes_and_reusable_capacity() {
    // Assert runtime size checks match compile-time layout budgets.
    assert!(size_of::<ArenaValue>() <= 24);
    assert!(size_of::<ArenaElementState>() <= 24);
    assert!(size_of::<ArenaNode>() <= 80);

    // Arrange: pre-allocate arena and populate a 3-node Infoset tree with slab string + uint.
    let mut arena = InfosetArena::with_capacity(16, 128);
    let q_root = QName::local("root");
    let q_a = QName::local("a");
    let q_b = QName::local("b");

    arena.start_element(q_root.clone(), false, None).unwrap();
    arena
        .push_simple_value(
            q_a.clone(),
            &DfdlValue::String(String::from("HELLO")),
            false,
            Some((0, 40)),
        )
        .unwrap();
    arena
        .push_simple_value(
            q_b.clone(),
            &DfdlValue::UnsignedInt(42),
            false,
            Some((40, 32)),
        )
        .unwrap();
    arena.end_element(&q_root).unwrap();

    // Capture allocated capacities and reset the arena.
    let cap_nodes = arena.nodes_capacity();
    let cap_bytes = arena.bytes_capacity();
    assert_eq!(arena.node_count(), 3);

    arena.reset();
    assert_eq!(arena.node_count(), 0);
    assert!(arena.root().is_none());
    assert_eq!(arena.nodes_capacity(), cap_nodes);
    assert_eq!(arena.bytes_capacity(), cap_bytes);

    // Act/Assert: second parse reuses exact capacities with zero heap growth.
    arena.start_element(q_root.clone(), false, None).unwrap();
    let sp = arena.push_str("WORLD").unwrap();
    arena
        .push_simple_arena_value(q_a, ArenaValue::String(sp), false, Some((0, 40)))
        .unwrap();
    arena
        .push_simple_arena_value(q_b, ArenaValue::UnsignedInt(7), false, Some((40, 32)))
        .unwrap();
    arena.end_element(&q_root).unwrap();
    assert_eq!(arena.nodes_capacity(), cap_nodes);
    assert_eq!(arena.bytes_capacity(), cap_bytes);
}

/// Verifies O(1) `checkpoint`/`rollback` restoration and in-place hidden-group pruning.
#[test]
fn test_arena_checkpoint_rollback_and_hidden_strip() {
    // Arrange: open namespaced root and insert one visible child before taking a checkpoint.
    let mut arena = InfosetArena::new();
    let q_root = QName::with_namespace("urn:test", "root", Some("t"));
    let q_vis = QName::local("vis");
    let q_hid = QName::local("hid");

    arena.start_element(q_root.clone(), false, None).unwrap();
    arena
        .push_simple_arena_value(q_vis.clone(), ArenaValue::Int(10), false, None)
        .unwrap();

    // Speculatively insert hidden and visible nodes, then roll back.
    let cp = arena.checkpoint();
    arena
        .push_simple_arena_value(q_hid.clone(), ArenaValue::Int(99), true, None)
        .unwrap();
    arena
        .push_simple_arena_value(q_vis.clone(), ArenaValue::Int(100), false, None)
        .unwrap();
    assert_eq!(arena.node_count(), 4);

    arena.rollback(cp);
    assert_eq!(arena.node_count(), 2);
    let root_id = arena.root().unwrap();
    assert_eq!(arena.node(root_id).unwrap().child_count, 1);

    // Add hidden node followed by a visible sibling, then strip hidden nodes in place.
    arena
        .push_simple_arena_value(q_hid, ArenaValue::Int(77), true, None)
        .unwrap();
    arena
        .push_simple_arena_value(q_vis, ArenaValue::Int(20), false, None)
        .unwrap();
    arena.end_element(&q_root).unwrap();
    assert_eq!(arena.node_count(), 4);

    // Assert: hidden child is unlinked and materialized `InfosetDocument` contains only 3 nodes.
    arena.strip_hidden_in_place();
    assert_eq!(arena.node_count(), 3);
    let doc = arena.to_document().unwrap();
    assert_eq!(doc.total_nodes, 3);
    let root = doc.root.unwrap();
    assert_eq!(root.children.len(), 2);
}

/// Verifies lossless `from_document`/`to_document` round-trip across all `DfdlValue` and
/// `ElementState` variants, including nilled containers, empty leaves, locations, and raw calendars.
#[test]
fn test_arena_document_roundtrip_all_value_variants() {
    // Arrange: build a complex root with location metadata and a nilled nested container.
    let mut root = InfosetElement::complex(QName::with_namespace("urn:r", "root", Some("r")));
    root.location = Some((0, 512));

    let mut nested = InfosetElement::complex(QName::local("nested"));
    nested
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("empty"),
            ElementState::Empty,
        )))
        .unwrap();
    // Per GFD-R-P.240 §4.2, a nilled element has no children or data value.
    let mut nil_elem = InfosetElement::simple(QName::local("nilled"), ElementState::Nil)
        .with_nil_attribute(Some(true));
    nil_elem.location = Some((512, 0));

    // Cover every scalar variant, including canonical binary calendars and raw lexical fallbacks.
    let samples = [
        ("s", DfdlValue::String(String::from("abc")), Some((8, 24))),
        ("b", DfdlValue::Boolean(true), None),
        ("i8", DfdlValue::Byte(-5), None),
        ("i16", DfdlValue::Short(-1024), None),
        ("i32", DfdlValue::Int(-123_456), None),
        ("i64", DfdlValue::Long(-9_000_000_000), None),
        ("u8", DfdlValue::UnsignedByte(250), None),
        ("u16", DfdlValue::UnsignedShort(65000), None),
        ("u32", DfdlValue::UnsignedInt(123_456), None),
        ("u64", DfdlValue::UnsignedLong(9_000_000_000), None),
        ("f32", DfdlValue::Float(1.5), None),
        ("f64", DfdlValue::Double(-3.25), None),
        (
            "hex",
            DfdlValue::HexBinary(alloc::vec![0xDE, 0xAD, 0xBE, 0xEF]),
            None,
        ),
        ("dec", DfdlValue::Decimal(String::from("12345.6789")), None),
        (
            "dt_bin",
            DfdlValue::DateTime("2026-12-18T07:35:00Z".into()),
            None,
        ),
        ("d_bin", DfdlValue::Date("2026-12-18".into()), None),
        ("t_bin", DfdlValue::Time("07:35:00".into()), None),
        (
            "dt_raw",
            DfdlValue::DateTime("2026-12-18T07:35:00.1234567890".into()),
            None,
        ),
        ("d_raw", DfdlValue::Date(" 2026-12-18".into()), None),
        ("t_raw", DfdlValue::Time("12:00:00.0000000001".into()), None),
    ];

    for (name, val, loc) in samples {
        let mut el = InfosetElement::simple(QName::local(name), ElementState::Value(val));
        el.location = loc;
        root.try_add_child(InfosetNode::Element(el)).unwrap();
    }
    // Per GFD-R-P.240 §4.2, a nilled complex element retains `NoValue` + `nil_attribute: Some(true)`.
    let nil_complex =
        InfosetElement::complex(QName::local("nil_cx")).with_nil_attribute(Some(true));
    let mut nil_complex_with_child =
        InfosetElement::complex(QName::local("nil_cx_child")).with_nil_attribute(Some(true));
    nil_complex_with_child
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("ignored"),
            ElementState::Value(DfdlValue::Int(1)),
        )))
        .unwrap();
    root.try_add_child(InfosetNode::Element(nested)).unwrap();
    root.try_add_child(InfosetNode::Element(nil_elem)).unwrap();
    root.try_add_child(InfosetNode::Element(nil_complex))
        .unwrap();
    root.try_add_child(InfosetNode::Element(nil_complex_with_child))
        .unwrap();

    // Act: ingest into `InfosetArena` and materialize back to `InfosetDocument`.
    let doc = InfosetDocument::with_root(root);
    let arena = InfosetArena::from_document(&doc).unwrap();
    let roundtrip = arena.to_document().unwrap();

    // Assert: tree structure, values, locations, and total node counts match identically.
    assert_eq!(roundtrip, doc);
    assert_eq!(roundtrip.total_nodes, doc.total_nodes);
    assert_eq!(roundtrip.root.as_ref().unwrap().location, Some((0, 512)));

    // Assert: serialized event stream is identical before and after arena round-trip.
    let collect_events = |d: &InfosetDocument| {
        use crate::events::InfosetSource;
        let mut src = crate::tree::InfosetTreeSource::from_document(d).unwrap();
        let mut out = Vec::new();
        while let Some(ev) = src.next_event().unwrap() {
            out.push(ev);
        }
        out
    };
    assert_eq!(collect_events(&roundtrip), collect_events(&doc));
}

/// Verifies `P0-1`/`P1-1`/`P1-2`/`P2-3` arena fixes: `try_with_capacity`, `try_to_dfdl_value`,
/// rollback across `end_element`, duplicate-root rejection, `LOC_NONE` clamping, and deep
/// iterative `ingest_document`/`strip_hidden_in_place`/`to_document` round-trip.
#[test]
fn test_arena_audit_fixes_rollback_limits_and_deep_tree() {
    let mut arena = InfosetArena::try_with_capacity(8, 64).unwrap();
    let q_root = QName::local("root");
    let q_grp = QName::local("grp");
    let q_a = QName::local("a");
    let q_b = QName::local("b");

    let root_id = arena.start_element(q_root.clone(), false, None).unwrap();
    // Duplicate root rejection when stack is empty.
    let mut dup = InfosetArena::new();
    dup.push_leaf_state(q_a.clone(), ArenaElementState::Empty, false, None, None)
        .unwrap();
    assert_eq!(
        dup.push_leaf_state(q_b.clone(), ArenaElementState::Empty, false, None, None)
            .unwrap_err()
            .kind,
        DFDLErrorKind::Parse
    );

    // LOC_NONE sentinel collision guard at `usize::MAX`.
    arena.set_node_location(root_id, usize::MAX, 0);
    assert!(arena.node(root_id).unwrap().location().is_some());

    // `try_to_dfdl_value` round-trips slab-backed values.
    let sp = arena.push_str("ok").unwrap();
    assert_eq!(
        arena.try_to_dfdl_value(&ArenaValue::String(sp)).unwrap(),
        DfdlValue::String(String::from("ok"))
    );

    // Rollback across `end_element`: checkpoint inside `grp`, close `grp`, append `b` to `root`, roll back.
    let grp_id = arena.start_element(q_grp.clone(), false, None).unwrap();
    arena
        .push_simple_arena_value(q_a.clone(), ArenaValue::Int(1), false, None)
        .unwrap();
    let cp = arena.checkpoint();
    arena
        .push_simple_arena_value(q_a.clone(), ArenaValue::Int(2), false, None)
        .unwrap();
    arena.end_element(&q_grp).unwrap();
    arena
        .push_simple_arena_value(q_b, ArenaValue::Int(3), false, None)
        .unwrap();
    assert_eq!(arena.node(root_id).unwrap().child_count, 2);

    arena.rollback(cp);
    assert_eq!(arena.node(root_id).unwrap().child_count, 1);
    assert_eq!(arena.node(root_id).unwrap().last_child, grp_id.0);
    assert_eq!(arena.node(grp_id).unwrap().child_count, 1);
    // Stack must be restored so pushing `a` links under `grp`, and `end_element(grp)` succeeds.
    arena
        .push_simple_arena_value(q_a, ArenaValue::Int(9), false, None)
        .unwrap();
    assert_eq!(arena.node(grp_id).unwrap().child_count, 2);
    arena.end_element(&q_grp).unwrap();
    arena.end_element(&q_root).unwrap();

    // Deep 250-level iterative ingest/strip/materialize round-trip (default max depth 256).
    let mut curr =
        InfosetElement::simple(QName::local("leaf"), ElementState::Value(DfdlValue::Int(7)))
            .with_hidden(true);
    for _ in 0..249 {
        let mut p = InfosetElement::complex(QName::local("d"));
        p.try_add_child(InfosetNode::Element(curr)).unwrap();
        curr = p;
    }
    let deep_doc = InfosetDocument::with_root(curr);
    let mut deep_arena = InfosetArena::from_document(&deep_doc).unwrap();
    assert_eq!(deep_arena.node_count(), 250);
    deep_arena.try_strip_hidden_in_place().unwrap();
    assert_eq!(deep_arena.node_count(), 249);
    let mat = deep_arena.to_document().unwrap();
    assert_eq!(mat.total_nodes, 249);
}

/// Verifies `ArenaChildBatch` commit semantics, early partial drops, zero-push drops,
/// limit/stack error handling, overflow rejection, checkpoint rollback, and hidden stripping.
#[test]
fn test_arena_child_batch_semantics() {
    let q_root = QName::local("root");
    let q_a = QName::local("a");
    let q_b = QName::local("b");
    let q_c = QName::local("c");
    let q_h = QName::local("h");

    // Opening a batch with no active parent fails with `Parse`.
    let mut arena = InfosetArena::new();
    assert_eq!(
        arena.begin_child_batch(2, false).err().map(|e| e.kind),
        Some(dfdl_types::error::DFDLErrorKind::Parse)
    );

    let root_id = arena.start_element(q_root.clone(), false, None).unwrap();

    // Zero-push batch drop leaves parent untouched.
    {
        let batch = arena.begin_child_batch(3, false).unwrap();
        drop(batch);
    }
    assert_eq!(arena.node(root_id).unwrap().child_count, 0);
    assert_eq!(arena.node(root_id).unwrap().first_child, ARENA_NONE);
    assert_eq!(arena.node(root_id).unwrap().last_child, ARENA_NONE);

    // Full batch commit on empty parent links sibling chain and records locations.
    let mut batch = arena.begin_child_batch(2, false).unwrap();
    let a_id = batch
        .push_simple(q_a.clone(), ArenaValue::Int(10), Some((0, 32)))
        .unwrap();
    let sp = batch.push_bytes(b"hi").unwrap();
    assert_eq!(batch.arena().bytes_span(sp), b"hi");
    let b_id = batch
        .push_simple(q_b.clone(), ArenaValue::String(sp), Some((32, 16)))
        .unwrap();
    // Exceeding `expected_count` returns `ImplementationLimit` without mutating the batch.
    assert_eq!(
        batch
            .push_simple(q_c.clone(), ArenaValue::Int(99), None)
            .err()
            .map(|e| e.kind),
        Some(dfdl_types::error::DFDLErrorKind::ImplementationLimit)
    );
    batch.finish();

    let root = arena.node(root_id).unwrap();
    assert_eq!(root.child_count, 2);
    assert_eq!(root.first_child, a_id.0);
    assert_eq!(root.last_child, b_id.0);
    assert_eq!(arena.node(a_id).unwrap().next_sibling, b_id.0);
    assert_eq!(arena.node(b_id).unwrap().next_sibling, ARENA_NONE);
    assert_eq!(arena.node(a_id).unwrap().location(), Some((0, 32)));
    assert_eq!(arena.node(b_id).unwrap().location(), Some((32, 16)));
    assert_eq!(arena.visible_nodes, 3);

    // Partial batch dropped early stitches onto existing tail and seals new tail.
    let c_id = {
        let mut partial = arena.begin_child_batch(5, false).unwrap();
        partial.push_simple(q_c, ArenaValue::Int(30), None).unwrap()
    };
    assert_eq!(arena.node(b_id).unwrap().next_sibling, c_id.0);
    assert_eq!(arena.node(c_id).unwrap().next_sibling, ARENA_NONE);
    assert_eq!(arena.node(root_id).unwrap().last_child, c_id.0);
    assert_eq!(arena.node(root_id).unwrap().child_count, 3);
    assert_eq!(arena.visible_nodes, 4);

    // Checkpoint + batch + rollback restores exact pre-batch state.
    let cp = arena.checkpoint();
    {
        let mut rb_batch = arena.begin_child_batch(2, false).unwrap();
        rb_batch
            .push_simple(q_a.clone(), ArenaValue::Int(77), None)
            .unwrap();
        rb_batch.finish();
    }
    assert_eq!(arena.node(root_id).unwrap().child_count, 4);
    arena.rollback(cp);
    assert_eq!(arena.node(root_id).unwrap().child_count, 3);
    assert_eq!(arena.node(root_id).unwrap().last_child, c_id.0);
    assert_eq!(arena.node(c_id).unwrap().next_sibling, ARENA_NONE);
    assert_eq!(arena.visible_nodes, 4);

    // Hidden batch sets `any_hidden` and is cleanly removed by `try_strip_hidden_in_place`.
    {
        let mut h_batch = arena.begin_child_batch(1, true).unwrap();
        h_batch.push_simple(q_h, ArenaValue::Int(1), None).unwrap();
        h_batch.finish();
    }
    assert_eq!(arena.node(root_id).unwrap().child_count, 4);
    assert_eq!(arena.visible_nodes, 5);
    arena.try_strip_hidden_in_place().unwrap();
    assert_eq!(arena.node(root_id).unwrap().child_count, 3);
    assert_eq!(arena.visible_nodes, 4);
    assert_eq!(arena.node(c_id).unwrap().next_sibling, ARENA_NONE);

    // `max_infoset_nodes` limit rejects batches whose `len + expected_count` exceeds the cap.
    let limits = dfdl_types::limits::ResourceLimits {
        max_infoset_nodes: 2,
        ..Default::default()
    };
    let mut limited = InfosetArena::with_limits(limits);
    limited.start_element(q_root, false, None).unwrap();
    assert_eq!(
        limited.begin_child_batch(2, false).err().map(|e| e.kind),
        Some(dfdl_types::error::DFDLErrorKind::ImplementationLimit)
    );
    // Exactly reaching the limit (`1 + 1 == 2`) succeeds.
    let mut ok_batch = limited.begin_child_batch(1, false).unwrap();
    ok_batch.push_simple(q_a, ArenaValue::Int(1), None).unwrap();
    ok_batch.finish();
    assert_eq!(limited.node_count(), 2);
}

#[test]
fn test_o1_schema_bound_names_copy_node_and_reset_reuse() {
    assert!(core::mem::size_of::<ArenaNode>() <= 64);
    assert!(!core::mem::needs_drop::<ArenaNode>());

    let q_root = QName::local("root");
    let q_a = QName::local("a");
    let q_b = QName::local("b");
    let slots = [Some(&q_root), None, Some(&q_a), Some(&q_b)];

    let mut arena = InfosetArena::with_capacity(8, 32);
    arena
        .bind_schema_names(42, slots.len(), |i| slots.get(i).copied().flatten())
        .unwrap();
    assert_eq!(arena.schema_uid(), 42);

    arena.start_element_id(ArenaNameId(0), false, None).unwrap();
    let mut batch = arena.begin_child_batch(2, false).unwrap();
    batch
        .push_simple_id(ArenaNameId(2), ArenaValue::UnsignedInt(11), Some((0, 32)))
        .unwrap();
    batch
        .push_simple_id(ArenaNameId(3), ArenaValue::Int(-7), Some((32, 32)))
        .unwrap();
    batch.finish();
    arena.end_element_id(ArenaNameId(0)).unwrap();

    let doc1 = arena.to_document().unwrap();
    assert_eq!(doc1.total_nodes, 3);

    // `reset()` preserves schema-bound names table and reuses capacity with zero drop loop.
    let names_cap = arena.names.capacity();
    arena.reset();
    assert_eq!(arena.schema_uid(), 42);
    assert_eq!(arena.names.len(), slots.len());
    assert_eq!(arena.names.capacity(), names_cap);

    arena
        .bind_schema_names(42, slots.len(), |i| slots.get(i).copied().flatten())
        .unwrap();
    arena.start_element_id(ArenaNameId(0), false, None).unwrap();
    arena
        .push_simple_arena_value_id(
            ArenaNameId(2),
            ArenaValue::UnsignedInt(11),
            false,
            Some((0, 32)),
        )
        .unwrap();
    arena
        .push_simple_arena_value_id(ArenaNameId(3), ArenaValue::Int(-7), false, Some((32, 32)))
        .unwrap();
    arena.end_element_id(ArenaNameId(0)).unwrap();
    assert_eq!(arena.to_document().unwrap(), doc1);
}

#[test]
fn test_pivot_mediation_api_lookup_mutate_unlink_and_copy() {
    let q_root = QName::local("root");
    let q_hdr = QName::local("hdr");
    let q_a = QName::local("a");
    let q_b = QName::local("b");
    let q_c = QName::local("c");
    let q_d = QName::local("d");
    let slots = [
        Some(&q_root),
        Some(&q_hdr),
        Some(&q_a),
        Some(&q_b),
        Some(&q_c),
        Some(&q_d),
    ];

    let mut arena = InfosetArena::with_capacity(16, 64);
    arena
        .bind_schema_names(7, slots.len(), |i| slots.get(i).copied().flatten())
        .unwrap();
    let root_id = arena.start_element_id(ArenaNameId(0), false, None).unwrap();
    let hdr_id = arena.start_element_id(ArenaNameId(1), false, None).unwrap();
    let a_id = arena
        .push_simple_arena_value_id(ArenaNameId(2), ArenaValue::Int(1), false, Some((0, 32)))
        .unwrap();
    let b_id = arena
        .push_simple_arena_value_id(ArenaNameId(3), ArenaValue::Int(2), false, Some((32, 32)))
        .unwrap();
    let c_sp = arena.push_str("alpha").unwrap();
    let c_id = arena
        .push_simple_arena_value_id(
            ArenaNameId(4),
            ArenaValue::String(c_sp),
            false,
            Some((64, 40)),
        )
        .unwrap();
    let d_sp = arena.push_bytes(&[0xDE, 0xAD]).unwrap();
    let d_id = arena
        .push_simple_arena_value_id(
            ArenaNameId(5),
            ArenaValue::HexBinary(d_sp),
            true,
            Some((104, 16)),
        )
        .unwrap();
    arena.end_element_id(ArenaNameId(1)).unwrap();
    arena.end_element_id(ArenaNameId(0)).unwrap();

    // Lookup by QName and ArenaNameId.
    assert_eq!(
        arena.find_child_by_name(root_id, &q_hdr).map(|p| p.0),
        Some(hdr_id)
    );
    assert_eq!(
        arena
            .find_child_by_name_id(hdr_id, ArenaNameId(4))
            .map(|p| p.0),
        Some(c_id)
    );
    assert!(arena
        .find_child_by_name_id(hdr_id, ArenaNameId(0))
        .is_none());

    // Mutate scalar, string, and bytes; reject mutating a container with children.
    assert!(arena.set_scalar_value(hdr_id, ArenaValue::Int(0)).is_err());
    arena.set_scalar_value(a_id, ArenaValue::Int(99)).unwrap();
    arena.set_str_value(c_id, "omega-long").unwrap();
    arena.set_bytes_value(d_id, &[0xCA, 0xFE, 0xBA]).unwrap();
    assert_eq!(
        arena.node(a_id).unwrap().state,
        ArenaElementState::Value(ArenaValue::Int(99))
    );
    let sp_c = match arena.node(c_id).unwrap().state {
        ArenaElementState::Value(ArenaValue::String(sp)) => Some(sp),
        _ => None,
    }
    .unwrap();
    assert_eq!(arena.str_span(sp_c), "omega-long");
    let sp_d = match arena.node(d_id).unwrap().state {
        ArenaElementState::Value(ArenaValue::HexBinary(sp)) => Some(sp),
        _ => None,
    }
    .unwrap();
    assert_eq!(arena.bytes_span(sp_d), &[0xCA, 0xFE, 0xBA]);

    // Unlink middle, first, and last children, checking `visible_nodes` and links.
    assert_eq!(arena.node_count(), 6);
    arena.unlink_child(hdr_id, b_id).unwrap();
    assert_eq!(arena.node_count(), 5);
    assert_eq!(arena.node(hdr_id).unwrap().child_count, 3);
    assert!(arena.unlink_child(hdr_id, b_id).is_err());
    arena.unlink_child(hdr_id, a_id).unwrap();
    assert_eq!(arena.node(hdr_id).unwrap().first_child, c_id.0);
    arena.unlink_child(hdr_id, d_id).unwrap();
    assert_eq!(arena.node(hdr_id).unwrap().last_child, c_id.0);
    assert_eq!(arena.node(hdr_id).unwrap().child_count, 1);
    assert_eq!(arena.node_count(), 3);

    // Copy subtree into a second schema-bound arena; slab bytes re-intern cleanly.
    let mut dst = InfosetArena::with_capacity(8, 32);
    dst.bind_schema_names(7, slots.len(), |i| slots.get(i).copied().flatten())
        .unwrap();
    let copied_root = arena.copy_subtree_into(root_id, &mut dst).unwrap();
    assert_eq!(dst.node_count(), 3);
    assert_eq!(dst.root(), Some(copied_root));
    assert_eq!(dst.to_document().unwrap(), arena.to_document().unwrap());

    // Copy into an arena with a tighter node limit fails atomically and leaves `dst` empty.
    let mut tiny = InfosetArena::with_limits(dfdl_types::limits::ResourceLimits {
        max_infoset_nodes: 2,
        ..Default::default()
    });
    assert_eq!(
        arena
            .copy_subtree_into(root_id, &mut tiny)
            .err()
            .map(|e| e.kind),
        Some(DFDLErrorKind::ImplementationLimit)
    );
    assert_eq!(tiny.node_count(), 0);
    assert!(tiny.root().is_none());

    // Unlinking a complex subtree deducts all descendants from `visible_nodes`.
    arena.unlink_child(root_id, hdr_id).unwrap();
    assert_eq!(arena.node_count(), 1);
    assert_eq!(arena.node(root_id).unwrap().child_count, 0);
    assert_eq!(arena.node(root_id).unwrap().first_child, ARENA_NONE);
    assert_eq!(arena.node(root_id).unwrap().last_child, ARENA_NONE);

    // Verify `copy_subtree_into` with complex `NoValue` + `nil_attribute: Some(true)` and unbound dst.
    let mut src_nil = InfosetArena::new();
    let rn = src_nil
        .start_element(q_root.clone(), false, Some(true))
        .unwrap();
    src_nil.end_element(&q_root).unwrap();
    let mut dst_nil = InfosetArena::new();
    src_nil.copy_subtree_into(rn, &mut dst_nil).unwrap();
    assert_eq!(
        dst_nil.to_document().unwrap(),
        src_nil.to_document().unwrap()
    );

    // Unlinking the only child clears both head and tail.
    let mut only = InfosetArena::new();
    let p = only.start_element(q_root.clone(), false, None).unwrap();
    let ch = only
        .push_simple_arena_value(q_a, ArenaValue::Int(7), false, None)
        .unwrap();
    only.end_element(&q_root).unwrap();
    only.unlink_child(p, ch).unwrap();
    assert_eq!(only.node_count(), 1);
    assert_eq!(only.node(p).unwrap().first_child, ARENA_NONE);
    assert_eq!(only.node(p).unwrap().last_child, ARENA_NONE);
    assert_eq!(only.node(p).unwrap().child_count, 0);
}

#[test]
fn test_arena_source_and_sink_helpers_parity() {
    let mut root = InfosetElement::complex(QName::local("root"));
    root.try_add_child(InfosetNode::Element(InfosetElement::simple(
        QName::local("z"),
        ElementState::Value(DfdlValue::Int(1)),
    )))
    .unwrap();
    root.try_add_child(InfosetNode::Element(InfosetElement::simple(
        QName::local("a"),
        ElementState::Value(DfdlValue::String(String::from("hi"))),
    )))
    .unwrap();
    root.try_add_child(InfosetNode::Element(InfosetElement::simple(
        QName::local("e"),
        ElementState::Empty,
    )))
    .unwrap();
    root.try_add_child(InfosetNode::Element(
        InfosetElement::simple(QName::local("n"), ElementState::Nil)
            .with_nil_attribute(Some(true)),
    ))
    .unwrap();
    root.try_add_child(InfosetNode::Element(InfosetElement::simple(
        QName::local("abs"),
        ElementState::Absent,
    )))
    .unwrap();
    root.try_add_child(InfosetNode::Element(
        InfosetElement::complex(QName::local("nil_cx")).with_nil_attribute(Some(true)),
    ))
    .unwrap();

    let doc = InfosetDocument::with_root(root);
    let arena = InfosetArena::from_document(&doc).unwrap();

    let mut tree_src = crate::tree::InfosetTreeSource::from_document(&doc).unwrap();
    let mut tree_events = Vec::new();
    while let Some(ev) = tree_src.next_event().unwrap() {
        tree_events.push(ev);
    }

    let mut arena_src = InfosetArenaSource::from_arena(&arena);
    let mut arena_events = Vec::new();
    while let Some(ev) = arena_src.next_event().unwrap() {
        arena_events.push(ev);
    }
    assert_eq!(arena_events, tree_events);

    // Verify `InfosetEventSink`, `current_child_count`, `count_child_occurrences_qname`,
    // and `reorder_children_qname_from` parity with `InfosetBuilder`.
    let mut b = crate::tree::InfosetBuilder::new();
    let mut a = InfosetArena::new();
    let q_r = QName::local("r");
    let q_b = QName::local("b");
    let q_c = QName::local("c");
    for ev in [
        InfosetEvent::StartDocument,
        InfosetEvent::StartElement {
            name: q_r.clone(),
            is_nil: false,
        },
        InfosetEvent::SimpleValue {
            name: q_c.clone(),
            value: DfdlValue::Int(1),
        },
        InfosetEvent::SimpleValue {
            name: q_b.clone(),
            value: DfdlValue::Int(2),
        },
        InfosetEvent::SimpleValue {
            name: q_c.clone(),
            value: DfdlValue::Int(3),
        },
    ] {
        b.push_event(ev.clone()).unwrap();
        a.push_event(ev).unwrap();
    }
    assert_eq!(a.current_child_count(), b.current_child_count());
    assert_eq!(
        a.count_child_occurrences_qname(&q_c, false),
        b.count_child_occurrences_qname(&q_c, false)
    );
    assert_eq!(a.count_child_occurrences_qname(&q_c, true), 0);
    let order = [(None, "b"), (None, "c")];
    b.reorder_children_qname_from(1, &order);
    a.reorder_children_qname_from(1, &order).unwrap();
    b.push_event(InfosetEvent::EndElement { name: q_r.clone() })
        .unwrap();
    a.push_event(InfosetEvent::EndElement { name: q_r })
        .unwrap();
    assert_eq!(a.to_document().unwrap(), b.take_document().unwrap());
}
