//! Unit and integration tests for the owned DFDL Infoset tree subsystem.
//!
//! # Module Purpose & Architecture Role
//! This test module exercises the full lifecycle of the in-memory DFDL Infoset tree
//! under `crates/dfdl-core/src/infoset/tree`, bridging three cooperating layers:
//! 1. **Construction (`builder`)**: `InfosetBuilder` consumes `InfosetEvent` items via
//!    `InfosetEventSink`, maintains an open-element stack during streaming parses,
//!    supports speculative backtracking via `InfosetCheckpoint` / `rollback`,
//!    reorders unordered-sequence children (`reorder_children_from`), and supports
//!    capacity-retaining reuse across sequential messages (`take_document`, `reset`).
//! 2. **Navigation (`query`)**: `InfosetDocument::find_element`,
//!    `find_element_with_policy_checked`, `InfosetBuilder::try_active_doc`, and
//!    zero-copy `InfosetBuilder::find_element` resolve DFDL/XPath path steps over
//!    both committed trees and partially open builder stacks.
//! 3. **Transformation & Emission (`walk`, `serializer`)**: Hidden-group pruning
//!    (`strip_hidden`, `has_hidden_elements`, `into_stripped_hidden`) removes
//!    `dfdl:hiddenGroupRef` subtrees, and `InfosetTreeSource` (`InfosetSource`)
//!    flattens the tree back into DFS `InfosetEvent` streams.
//!
//! # Coverage Matrix
//! - Tree round-trips for complex, simple, `ElementState::Empty`, and
//!   `ElementState::Nil` elements, plus omission of `ElementState::Absent` nodes.
//! - Active-stack path queries (`try_active_doc`, `try_current_path`,
//!   `try_current_path_for_element`) and zero-copy `InfosetBuilder::find_element`.
//! - Namespace resolution policies (`NoNamespace`, `DefaultNamespace`,
//!   `PreferDefaultNamespace`), Clark notation (`{uri}local`), in-scope prefix
//!   bindings, wildcards (`*`), 1-based array predicates, `occurs_index`
//!   disambiguation, and strict `parent::` / root error behavior.
//! - Error paths for ambiguous queries (`DFDLErrorKind::SchemaDefinition`),
//!   orphan/mismatched `EndElement` events, and `ResourceLimits` exhaustion
//!   (`max_nesting_depth`, `max_infoset_nodes` → `ImplementationLimit`).
//!
//! # Key Invariants Verified
//! - `InfosetDocument::total_nodes` counts all element nodes under `root`
//!   (excluding the document wrapper itself and including hidden elements until
//!   stripped).
//! - Namespace-qualified or Clark-notation path steps never match unqualified local
//!   elements, and `PreferDefaultNamespace` never falls back to foreign namespaces.
//! - Builder `take_document` and `reset` reset logical document state while
//!   preserving allocated stack vector capacity.
//!
//! # Normative References
//! - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (The DFDL Infoset)
//! - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (Element Information Item)
//! - [DFDL 1.0 §4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570054) (Document Information Item)
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Representation / Nil & Empty Semantics)
//! - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Points of Uncertainty / Backtracking)
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Nil Properties)
//! - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Sequence Groups / Unordered Sequences)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
//! - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (DFDL Expression Language)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)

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

/// Verifies basic `InfosetBuilder` tree construction and `InfosetTreeSource` event round-trip.
///
/// Exercises the minimal streaming lifecycle from `StartDocument` through a complex
/// `root` element containing one scalar `item` child (`DfdlValue::Int(42)`) to
/// `EndDocument`, then re-emits the tree back through `InfosetTreeSource`.
///
/// # Preconditions
/// - Uses `ResourceLimits::default()`, which comfortably accommodates a 2-node
///   tree at nesting depth 1.
/// - `StartElement { is_nil: false }` opens a complex container; `SimpleValue`
///   attaches a leaf element directly without a separate `EndElement`.
///
/// # Verified Properties
/// - `InfosetDocument::total_nodes` equals `2` (the complex `root` and simple
///   `item` elements; document start/end markers do not count as element nodes).
/// - `InfosetTreeSource::from_document` yields the exact 5-event DFS sequence
///   (`StartDocument`, `StartElement`, `SimpleValue`, `EndElement`, `EndDocument`).
///
/// # Normative References
/// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049)
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
/// - [DFDL 1.0 §4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570054)
#[test]
fn test_infoset_tree_building_and_event_roundtrip() {
    // Arrange: define unqualified element QNames and initialize builder with default limits.
    let qn_root = QName::local("root");
    let qn_item = QName::local("item");

    let mut builder = InfosetBuilder::with_limits(ResourceLimits::default());
    // Push document start marker (starts InfosetDocument session without adding a node).
    builder.push_event(InfosetEvent::StartDocument).unwrap();
    // Push non-nilled complex container `<root>` onto the builder stack.
    builder
        .push_event(InfosetEvent::StartElement {
            name: qn_root.clone(),
            is_nil: false,
        })
        .unwrap();
    // Push scalar child `<item>42</item>` into the currently open `<root>`.
    builder
        .push_event(InfosetEvent::SimpleValue {
            name: qn_item.clone(),
            value: DfdlValue::Int(42),
        })
        .unwrap();
    // Pop and commit `<root>`, then finalize document stream with EndDocument.
    builder
        .push_event(InfosetEvent::EndElement {
            name: qn_root.clone(),
        })
        .unwrap();
    builder.push_event(InfosetEvent::EndDocument).unwrap();

    // Finalize the document and check the total element node count (root + item = 2).
    let doc = builder.build().unwrap();
    assert_eq!(doc.total_nodes, 2);

    // Act & Assert: stream the committed tree back out and check each event in DFS order.
    let mut source = InfosetTreeSource::from_document(&doc).unwrap();
    // 1st event must be StartDocument.
    assert_eq!(
        source.next_event().unwrap(),
        Some(InfosetEvent::StartDocument)
    );
    // 2nd event opens `<root>`.
    assert!(matches!(
        source.next_event().unwrap(),
        Some(InfosetEvent::StartElement { .. })
    ));
    // 3rd event emits `<item>` scalar value.
    assert!(matches!(
        source.next_event().unwrap(),
        Some(InfosetEvent::SimpleValue { .. })
    ));
    // 4th event closes `<root>`.
    assert!(matches!(
        source.next_event().unwrap(),
        Some(InfosetEvent::EndElement { .. })
    ));
    // 5th event terminates the Infoset stream with EndDocument.
    assert_eq!(
        source.next_event().unwrap(),
        Some(InfosetEvent::EndDocument)
    );
}

/// Verifies hierarchy resolution against an in-progress `InfosetBuilder` stack.
///
/// During DFDL parsing, expressions evaluated on siblings or inner elements must
/// inspect both committed nodes and ancestors that are still open on the builder
/// stack before `EndElement` or `EndDocument` has been pushed.
///
/// # Preconditions
/// - `root` and `table` are opened with `StartElement` and left open on the
///   builder stack while `_x` is pushed as a `SimpleValue`.
///
/// # Verified Properties
/// - `InfosetBuilder::try_active_doc` materializes a queryable snapshot including
///   open complex ancestors (`root`, `table`) and committed simple children (`_x`).
/// - Leading `.` or `..` segments inside an absolute-form path (`/./root/...`,
///   `/../root/...`) do not match any element during absolute root traversal.
/// - Zero-copy `InfosetBuilder::find_element` resolves both leaf scalar elements
///   (`/root/table/_x`) and open complex containers (`/root/table`) directly
///   against the live stack without cloning the active document.
///
/// # Normative References
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
#[test]
fn test_active_doc_stack_hierarchy_resolution() {
    use crate::infoset::events::InfosetEventSink;
    // Arrange: define nested hierarchy QNames `root -> table -> _x`.
    let qn_root = QName::local("root");
    let qn_table = QName::local("table");
    let qn_x = QName::local("_x");

    // Push `StartElement` for `root` and `table` (leaving both open) and scalar `_x`.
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
    // Materialize active snapshot and resolve `/root/table/_x` to verify leaf state.
    let active_doc = builder.try_active_doc().unwrap();
    let path = InfosetPath::parse("/root/table/_x");
    let found = active_doc.find_element(&path);
    assert!(found.is_some());
    assert_eq!(
        found.unwrap().state,
        crate::infoset::state::ElementState::Value(DfdlValue::Int(100))
    );

    // Absolute-looking paths containing leading `.` or `..` steps must fail to match.
    // Confirm `.` after leading `/` does not silently resolve to `/root`.
    let path_dot = InfosetPath::parse("/./root/table/_x");
    assert!(active_doc.find_element(&path_dot).is_none());

    // Confirm `..` at document root does not clamp or wrap back to `/root`.
    let path_dotdot = InfosetPath::parse("/../root/table/_x");
    assert!(active_doc.find_element(&path_dotdot).is_none());

    // Zero-copy builder element resolution directly against in-progress stack (no active_doc clone)
    // Verify scalar value matches identically to the cloned `active_doc` lookup above.
    let found_builder = builder.find_element(&path);
    assert!(found_builder.is_some());
    assert_eq!(
        found_builder.unwrap().state,
        crate::infoset::state::ElementState::Value(DfdlValue::Int(100))
    );
    // Open complex parent `/root/table` must also resolve directly from the stack.
    assert!(builder.find_element(&InfosetPath::parse("/root/table")).is_some());
}

/// Comprehensive coverage test for Infoset tree construction, manipulation, querying, and error paths.
///
/// Exercises 14 distinct functional areas across `InfosetDocument`, `InfosetBuilder`,
/// and `InfosetTreeSource`:
/// - Hidden-group stripping (`push_event_with_hidden`, `strip_hidden`) removing
///   `is_hidden` elements while preserving `total_nodes` invariants.
/// - Backtracking snapshots (`checkpoint`, `rollback`) restoring child counts at
///   DFDL points of uncertainty.
/// - Occurrence counting (`count_child_occurrences`) and unordered-sequence child
///   reordering (`reorder_children_from`).
/// - Policy-checked path lookup (`find_element_with_policy_checked`) with
///   wildcards (`*`), Clark notation (`{uri}local`), prefixed steps via
///   `in_scope_namespaces`, `DefaultNamespace` / `PreferDefaultNamespace` policies,
///   1-based explicit predicates (`[1]`, out-of-bounds `[99]`), and ambiguity errors
///   (`DFDLErrorKind::SchemaDefinition`).
/// - `InfosetTreeSource` flattening for `NilValue`, `EmptyValue`, and nested
///   complex elements, plus root-level `EmptyValue` and `NilValue` documents.
/// - `InfosetBuilder` edge conditions: empty `build()`, auto-closing unclosed
///   stack elements, orphan/mismatched `EndElement` errors, `Default` states,
///   `current_child_count()` and `reorder_children_from` on empty/simple roots,
///   and `ResourceLimits::max_nesting_depth` enforcement.
///
/// # Normative References
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
/// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117)
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
#[test]
fn test_infoset_tree_extended_coverage() {
    use crate::types::UnqualifiedPathStepPolicy;

    // 1. strip_hidden: verify hidden elements are tracked during parse and pruned afterward.
    let mut builder = InfosetBuilder::new();
    // Open visible complex root element (`hidden = false`).
    builder.push_event_with_hidden(InfosetEvent::StartElement {
        name: QName::local("root"),
        is_nil: false,
    }, false).unwrap();
    // Non-hidden child element should survive `strip_hidden`.
    builder.push_event_with_hidden(InfosetEvent::SimpleValue {
        name: QName::local("visible"),
        value: DfdlValue::Int(1),
    }, false).unwrap();
    // Hidden child element (simulating `dfdl:hiddenGroupRef`) should be removed by `strip_hidden`.
    builder.push_event_with_hidden(InfosetEvent::SimpleValue {
        name: QName::local("secret"),
        value: DfdlValue::Int(99),
    }, true).unwrap();
    // Close root element without marking it hidden.
    builder.push_event_with_hidden(InfosetEvent::EndElement {
        name: QName::local("root"),
    }, false).unwrap();

    // Unstripped document includes all 3 nodes (`root`, `visible`, `secret`); stripped keeps only 2.
    let doc = builder.build().unwrap();
    assert_eq!(doc.total_nodes, 3);
    let stripped = doc.strip_hidden();
    assert_eq!(stripped.total_nodes, 2);
    // Visible child remains queryable while hidden `secret` is absent from the stripped tree.
    assert!(stripped.find_element(&InfosetPath::parse("/root/visible")).is_some());
    assert!(stripped.find_element(&InfosetPath::parse("/root/secret")).is_none());

    // 2. checkpoint and rollback: simulate backtracking at a DFDL point of uncertainty.
    let mut b2 = InfosetBuilder::new();
    b2.push_event(InfosetEvent::StartElement {
        name: QName::local("root"),
        is_nil: false,
    }).unwrap();
    // Capture checkpoint before pushing speculative `tmp` child, then roll back.
    let cp = b2.checkpoint();
    b2.push_event(InfosetEvent::SimpleValue {
        name: QName::local("tmp"),
        value: DfdlValue::String("temp".into()),
    }).unwrap();
    // Before rollback, `tmp` is attached as the 1st child of `root`.
    assert_eq!(b2.current_child_count(), 1);
    // Rolling back to `cp` truncates children created after the checkpoint.
    b2.rollback(cp);
    assert_eq!(b2.current_child_count(), 0);

    // 3. current_path, count_child_occurrences, and reordering (unordered sequence support).
    // Push children out of schema declaration order: `c`, `a`, `b`.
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

    // Verify per-name occurrence counting and total child count on the open `root`.
    assert_eq!(b2.count_child_occurrences("a"), 1);
    assert_eq!(b2.count_child_occurrences("c"), 1);
    // Nonexistent child names must report 0 occurrences.
    assert_eq!(b2.count_child_occurrences("missing"), 0);
    assert_eq!(b2.current_child_count(), 3);

    // Reorder children from index 0 into canonical schema order `["a", "b", "c"]`.
    b2.reorder_children_from(0, &["a", "b", "c"]);
    // Inspect the open root on `b2.stack` to confirm `"a"` moved to position 0.
    let root_elem = b2.stack.first().unwrap();
    let first_child_name = match &root_elem.children[0] {
        InfosetNode::Element(e) => &e.name.local_name,
    };
    assert_eq!(first_child_name, "a");

    // 4. Policy checked path search: wildcard, clark notation, qualified, and policies.
    // Construct a tree mixing namespaced, unqualified, and nilled children under `root`.
    let mut b_policy = InfosetBuilder::new();
    b_policy.push_event(InfosetEvent::StartElement {
        name: QName::local("root"),
        is_nil: false,
    }).unwrap();
    // Namespaced child with prefix `ex` and URI `http://example.com/ns`.
    b_policy.push_event(InfosetEvent::SimpleValue {
        name: QName::with_namespace("http://example.com/ns", "item", Some("ex")),
        value: DfdlValue::String("namespaced".into()),
    }).unwrap();
    // Unqualified local child (`namespace = None`).
    b_policy.push_event(InfosetEvent::SimpleValue {
        name: QName::local("plain"),
        value: DfdlValue::String("plain".into()),
    }).unwrap();
    // Nilled child (`ElementState::Nil`, per DFDL 1.0 §13.11).
    b_policy.push_event(InfosetEvent::NilValue {
        name: QName::local("nildata"),
    }).unwrap();
    // Close `root` and finalize `doc_policy` for path queries.
    b_policy.push_event(InfosetEvent::EndElement {
        name: QName::local("root"),
    }).unwrap();

    let doc_policy = b_policy.build().unwrap();

    // Wildcard step `*` selects child at 1-based `occurs_index = 1` without schema ambiguity error.
    // Note: `is_self_or_descendant = false` treats this as an ordinary path expression.
    let res_wild = doc_policy.find_element_with_policy_checked(
        &InfosetPath::parse("/root/*"),
        1,
        false,
        UnqualifiedPathStepPolicy::NoNamespace,
        &[],
    );
    assert!(res_wild.is_ok());

    // Clark notation `{uri}local` matches namespaced child without requiring prefix bindings.
    // Empty `in_scope_namespaces` (`&[]`) verifies URI matching is self-contained.
    let clark_path = InfosetPath::parse("/root/{http://example.com/ns}item");
    let res_clark = doc_policy.find_element_with_policy_checked(
        &clark_path,
        1,
        false,
        UnqualifiedPathStepPolicy::NoNamespace,
        &[],
    );
    assert!(res_clark.unwrap().is_some());

    // Qualified step with in_scope_namespaces resolves `ex` -> `http://example.com/ns`.
    // Prefix lookup in `in_scope_namespaces` maps `ex` to the child's target namespace URI.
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

    // Policy `DefaultNamespace` with empty scope (`&[]`) falls back to unqualified `plain`.
    // When no default namespace URI is bound, `DefaultNamespace` targets `namespace == None`.
    let plain_path = InfosetPath::parse("/root/plain");
    let res_def = doc_policy.find_element_with_policy_checked(
        &plain_path,
        1,
        false,
        UnqualifiedPathStepPolicy::DefaultNamespace,
        &[],
    );
    assert!(res_def.unwrap().is_some());

    // Policy `PreferDefaultNamespace` with empty scope also matches unqualified `plain`.
    let res_pref = doc_policy.find_element_with_policy_checked(
        &plain_path,
        1,
        false,
        UnqualifiedPathStepPolicy::PreferDefaultNamespace,
        &[],
    );
    assert!(res_pref.unwrap().is_some());

    // InfosetTreeSource flattening NilValue: confirm `NilValue` event is emitted for `nildata`.
    // Iterate all emitted events from `doc_policy` and check for `InfosetEvent::NilValue`.
    let mut src = InfosetTreeSource::from_document(&doc_policy).unwrap();
    let mut found_nil = false;
    while let Some(ev) = src.next_event().unwrap() {
        if matches!(ev, InfosetEvent::NilValue { .. }) {
            found_nil = true;
        }
    }
    assert!(found_nil);

    // Root EmptyValue and NilValue: single-element documents without `StartElement`/`EndElement`.
    // Pushing `EmptyValue` at root level builds a 1-node document in `ElementState::Empty`.
    let mut b_empty_root = InfosetBuilder::new();
    b_empty_root.push_event(InfosetEvent::EmptyValue { name: QName::local("emptyRoot") }).unwrap();
    let doc_empty = b_empty_root.build().unwrap();
    assert_eq!(doc_empty.total_nodes, 1);

    // Pushing `NilValue` at root level builds a 1-node document in `ElementState::Nil`.
    let mut b_nil_root = InfosetBuilder::new();
    b_nil_root.push_event(InfosetEvent::NilValue { name: QName::local("nilRoot") }).unwrap();
    let doc_nil = b_nil_root.build().unwrap();
    assert_eq!(doc_nil.total_nodes, 1);

    // InfosetTreeSource flattening EmptyValue: verify `EmptyValue` root event is preserved.
    // Confirms single-node empty root documents round-trip via `InfosetTreeSource`.
    let mut src_empty = InfosetTreeSource::from_document(&doc_empty).unwrap();
    let mut found_empty = false;
    while let Some(ev) = src_empty.next_event().unwrap() {
        if matches!(ev, InfosetEvent::EmptyValue { .. }) {
            found_empty = true;
        }
    }
    assert!(found_empty);

    // 1. Clark notation and wildcard path lookup in find_element (lines 250-261):
    // Build a manual document with two sibling `child` elements in `http://example.com`.
    let mut root_elem = InfosetElement::complex(QName::local("root"));
    // Add two same-named children (`c1`, `c2`) to exercise indexed disambiguation.
    let child1 = InfosetElement::simple(QName::with_namespace("http://example.com", "child", Some("ex")), ElementState::Value(DfdlValue::String("c1".into())));
    let child2 = InfosetElement::simple(QName::with_namespace("http://example.com", "child", Some("ex")), ElementState::Value(DfdlValue::String("c2".into())));
    root_elem.try_add_child(InfosetNode::Element(child1)).unwrap();
    root_elem.try_add_child(InfosetNode::Element(child2)).unwrap();
    // `total_nodes = 3` accounts for `root` plus `child1` and `child2`.
    let doc_clark = InfosetDocument { root: Some(root_elem), total_nodes: 3 };

    // Explicit 1-based predicate `[1]` resolves the first matching Clark-notation child.
    let path_clark = InfosetPath::from_parts(alloc::vec!["root".into(), "{http://example.com}child[1]".into()], true);
    let found_clark = doc_clark.find_element_with_policy_checked(&path_clark, 1, false, crate::types::UnqualifiedPathStepPolicy::NoNamespace, &[]).unwrap();
    assert!(found_clark.is_some());

    // Explicit 1-based predicate `[1]` on wildcard `*` resolves the first child element.
    let path_wild = InfosetPath::from_parts(alloc::vec!["root".into(), "*[1]".into()], true);
    let found_wild = doc_clark.find_element_with_policy_checked(&path_wild, 1, false, crate::types::UnqualifiedPathStepPolicy::NoNamespace, &[]).unwrap();
    assert!(found_wild.is_some());

    // 2. Ambiguous query-style path without predicate returns SchemaDefinition error (lines 371-394):
    // With `occurs_index = 0` and `is_self_or_descendant = false`, 2 matches cannot be disambiguated.
    // DFDL 1.0 §18.5 requires non-array path steps to resolve to at most one node unless indexed.
    let path_ambig = InfosetPath::from_parts(alloc::vec!["root".into(), "{http://example.com}child".into()], true);
    let err_ambig = doc_clark.find_element_with_policy_checked(&path_ambig, 0, false, crate::types::UnqualifiedPathStepPolicy::NoNamespace, &[]).unwrap_err();
    assert_eq!(err_ambig.kind, DFDLErrorKind::SchemaDefinition);

    // 3. InfosetBuilder empty build and unclosed stack build (lines 662-668):
    // Building an untouched builder yields `root: None`.
    let b_empty = InfosetBuilder::new();
    let doc_empty_b = b_empty.build().unwrap();
    assert!(doc_empty_b.root.is_none());

    // Building with an unclosed `StartElement` on the stack auto-commits it as `doc.root`.
    // Ensures partial trees produced before an early error or EOF remain inspectable.
    let mut b_unclosed = InfosetBuilder::new();
    b_unclosed.push_event(InfosetEvent::StartElement { name: QName::local("unclosed"), is_nil: false }).unwrap();
    let doc_unclosed = b_unclosed.build().unwrap();
    assert!(doc_unclosed.root.is_some());

    // 4. EndElement error branches (empty stack & mismatched name) (lines 701-708):
    // Closing an element on an empty stack must return an error.
    let mut b_orphan_end = InfosetBuilder::new();
    assert!(b_orphan_end.push_event(InfosetEvent::EndElement { name: QName::local("orphan") }).is_err());

    // Closing `different` while `actual` is on top of the stack must return a mismatch error.
    let mut b_mismatch_end = InfosetBuilder::new();
    b_mismatch_end.push_event(InfosetEvent::StartElement { name: QName::local("actual"), is_nil: false }).unwrap();
    assert!(b_mismatch_end.push_event(InfosetEvent::EndElement { name: QName::local("different") }).is_err());

    // 5. InfosetTreeSource flattening nested complex elements (lines 819-830):
    // Expect StartDocument + StartElement(root) + 2*SimpleValue + EndElement(root) + EndDocument (>= 5).
    // Verify the pull iterator visits every nested child before emitting `EndElement(root)`.
    let mut src_nested = InfosetTreeSource::from_document(&doc_clark).unwrap();
    let mut ev_count = 0;
    while src_nested.next_event().unwrap().is_some() {
        ev_count += 1;
    }
    assert!(ev_count >= 5);

    // 6. Default implementations, active_doc, and builder inspection (lines 96-98, 472-474, 512-535):
    // `InfosetDocument::default()` starts empty with `total_nodes == 0`.
    let default_doc = InfosetDocument::default();
    assert_eq!(default_doc.total_nodes, 0);

    // `InfosetBuilder::default()` starts with no root in either `document()` or `try_active_doc()`.
    let mut default_builder = InfosetBuilder::default();
    assert!(default_builder.document().root.is_none());
    assert_eq!(default_builder.try_active_doc().unwrap().total_nodes, 0);

    // Opening `active_root` makes it visible via `try_active_doc()` prior to `EndElement`.
    default_builder.push_event(InfosetEvent::StartElement { name: QName::local("active_root"), is_nil: false }).unwrap();
    let active_doc = default_builder.try_active_doc().unwrap();
    assert!(active_doc.root.is_some());

    // 7. current_child_count and reorder_children_from edge branches (lines 618-637):
    // On an empty stack, `current_child_count()` is 0 and `reorder_children_from` is a safe no-op.
    let mut b_count = InfosetBuilder::new();
    assert_eq!(b_count.current_child_count(), 0);
    b_count.reorder_children_from(5, &["a", "b"]);

    // On a simple-valued root (no open complex element on stack), child count is 0 and reorder is a no-op.
    b_count.push_event(InfosetEvent::SimpleValue { name: QName::local("root_val"), value: DfdlValue::Int(1) }).unwrap();
    assert_eq!(b_count.current_child_count(), 0);
    b_count.reorder_children_from(0, &["root_val"]);

    // 8. Nesting limit exhaustion and EmptyValue in parent element (lines 684, 733):
    // `max_nesting_depth: 1` permits `l1` at depth 1 and rejects nested `l2` at depth 2.
    let mut b_limits = InfosetBuilder::with_limits(ResourceLimits { max_nesting_depth: 1, ..Default::default() });
    b_limits.push_event(InfosetEvent::StartElement { name: QName::local("l1"), is_nil: false }).unwrap();
    assert!(b_limits.push_event(InfosetEvent::StartElement { name: QName::local("l2"), is_nil: false }).is_err());

    // Pushing an `EmptyValue` child under an open complex `parent` attaches cleanly.
    // Represents a zero-length / empty-representation element per DFDL 1.0 §9.2.
    let mut b_empty_val = InfosetBuilder::new();
    b_empty_val.push_event(InfosetEvent::StartElement { name: QName::local("parent"), is_nil: false }).unwrap();
    b_empty_val.push_event(InfosetEvent::EmptyValue { name: QName::local("empty_child") }).unwrap();
    b_empty_val.push_event(InfosetEvent::EndElement { name: QName::local("parent") }).unwrap();
    let doc_empty_val = b_empty_val.build().unwrap();
    assert!(doc_empty_val.root.is_some());

    // 9. InfosetTreeSource with EmptyValue and NilValue elements (lines 797-810):
    // Tree with complex `root` and `Empty` + `Nil` children yields at least 6 events.
    let mut doc_nil_empty = InfosetDocument::new();
    let mut root_nil = InfosetElement::complex(QName::local("root"));
    // Attach one `ElementState::Empty` child (`e1`) and one `ElementState::Nil` child (`e2`).
    root_nil.try_add_child(InfosetNode::Element(InfosetElement::simple(QName::local("e1"), ElementState::Empty))).unwrap();
    root_nil.try_add_child(InfosetNode::Element(InfosetElement::simple(QName::local("e2"), ElementState::Nil))).unwrap();
    doc_nil_empty.root = Some(root_nil);
    // Stream all events and verify StartDoc + StartElem + Empty + Nil + EndElem + EndDoc >= 6.
    let mut src_ne = InfosetTreeSource::from_document(&doc_nil_empty).unwrap();
    let mut ne_events = alloc::vec![];
    while let Some(ev) = src_ne.next_event().unwrap() {
        ne_events.push(ev);
    }
    assert!(ne_events.len() >= 6);

    // 10. Explicit index out of bounds in find_element (line 405):
    // 1-based predicate `[99]` exceeds the 2 available children and returns `Ok(None)`.
    // Out-of-range array indices are treated as non-matching rather than panicking.
    let path_oob = InfosetPath::from_parts(alloc::vec!["root".into(), "child[99]".into()], true);
    let res_oob = doc_clark.find_element_with_policy_checked(&path_oob, 1, false, crate::types::UnqualifiedPathStepPolicy::NoNamespace, &[]).unwrap();
    assert!(res_oob.is_none());
}

/// Tests remaining edge cases in tree navigation, occurrence counting,
/// ambiguous path error formatting, and child reordering.
///
/// Exercises 13 targeted boundary conditions across `InfosetBuilder`,
/// `InfosetDocument`, and `InfosetTreeSource`:
/// 1. `count_child_occurrences` returning `0` vs `1` on a simple root element.
/// 2. `try_current_path` appending 1-based `[2]` index suffixes when a second
///    same-named sibling is opened on the builder stack.
/// 3. Ambiguous path error formatting across three prefix/namespace combinations
///    (`pfx:{urn:test}`, `{urn:test2}`, and `ns:{urn:test2}`).
/// 4. Missing leaf and missing intermediate path steps returning `Ok(None)`.
/// 5. `reorder_children_from` safely ignoring `start_index` beyond `children.len()`.
/// 6. Explicit 1-based index predicate `[1]` selecting the first array match.
/// 7. `occurs_index = 2` with `is_self_or_descendant = true` selecting the second
///    array occurrence without an explicit predicate.
/// 8. `InfosetTreeSource` emitting `EmptyValue` and `NilValue` events.
/// 9. `UnqualifiedPathStepPolicy::DefaultNamespace` matching unqualified children
///    when no default namespace URI is bound.
/// 10. `UnqualifiedPathStepPolicy::PreferDefaultNamespace` and Clark `{urn:default}item`
///     resolving default-namespaced children.
/// 11. Qualified path step (`my_pfx:child`) matching via the element's stored prefix.
/// 12. `PreferDefaultNamespace` rejecting children in foreign namespaces (`urn:other`)
///     even when a default namespace is configured.
/// 13. `PreferDefaultNamespace` rejecting namespaced children when no default URI exists.
///
/// # Normative References
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
#[test]
fn test_tree_extended_edge_coverage() {
    // 1. count_child_occurrences on doc root non-match (line 606):
    // When the stack is empty and a simple root exists, matching queries return 1 and others 0.
    let mut b_occ = InfosetBuilder::new();
    b_occ.push_event(InfosetEvent::SimpleValue { name: QName::local("root_elem"), value: DfdlValue::Int(42) }).unwrap();
    // Querying an unrelated element name must return 0.
    assert_eq!(b_occ.count_child_occurrences("non_matching"), 0);
    // Querying the committed root element's local name returns 1.
    assert_eq!(b_occ.count_child_occurrences("root_elem"), 1);

    // 2. current_path with multiple siblings in stack (line 559):
    // Opening a second `item` after a prior `item` child formats the active step as `item[2]`.
    let mut b_path = InfosetBuilder::new();
    b_path.push_event(InfosetEvent::StartElement { name: QName::local("root"), is_nil: false }).unwrap();
    // Push 1st `item` occurrence (committed) and open 2nd `item` occurrence (still on stack).
    b_path.push_event(InfosetEvent::SimpleValue { name: QName::local("item"), value: DfdlValue::Int(1) }).unwrap();
    b_path.push_event(InfosetEvent::StartElement { name: QName::local("item"), is_nil: false }).unwrap();
    let path = b_path.try_current_path().unwrap();
    assert!(path.segments().iter().any(|s| s.contains("item[2]")));

    // 3. Ambiguous path errors with namespace and prefix combinations (lines 375-380):
    // Build a document with two same-named children carrying both prefix `pfx` and namespace `urn:test`.
    let mut doc_ambig = InfosetDocument::new();
    let mut root_ambig = InfosetElement::complex(QName::local("root"));
    // First match has prefix `pfx` and namespace `urn:test`; two siblings trigger ambiguity.
    let e1 = InfosetElement::simple(QName::with_namespace("urn:test", "multi", Some("pfx")), ElementState::Value(DfdlValue::Int(1)));
    let e2 = InfosetElement::simple(QName::with_namespace("urn:test", "multi", Some("pfx")), ElementState::Value(DfdlValue::Int(2)));
    root_ambig.try_add_child(InfosetNode::Element(e1)).unwrap();
    root_ambig.try_add_child(InfosetNode::Element(e2)).unwrap();
    doc_ambig.root = Some(root_ambig);

    // Expect error diagnostic to format both element prefix and namespace (`pfx:{urn:test}`).
    let p_ambig = InfosetPath::from_parts(alloc::vec!["root".into(), "{urn:test}multi".into()], true);
    let err_ambig1 = doc_ambig.find_element_with_policy_checked(&p_ambig, 0, false, crate::types::UnqualifiedPathStepPolicy::NoNamespace, &[]).unwrap_err();
    assert!(err_ambig1.message.as_str().contains("pfx:{urn:test}"));

    // Match with namespace `urn:test2` but no prefix on the elements (line 379).
    let mut doc_ambig2 = InfosetDocument::new();
    let mut root_ambig2 = InfosetElement::complex(QName::local("root"));
    // Construct two unprefixed elements in `urn:test2` to exercise the no-prefix diagnostic branch.
    let e3 = InfosetElement::simple(QName::with_namespace("urn:test2", "multi2", None), ElementState::Value(DfdlValue::Int(1)));
    let e4 = InfosetElement::simple(QName::with_namespace("urn:test2", "multi2", None), ElementState::Value(DfdlValue::Int(2)));
    root_ambig2.try_add_child(InfosetNode::Element(e3)).unwrap();
    root_ambig2.try_add_child(InfosetNode::Element(e4)).unwrap();
    doc_ambig2.root = Some(root_ambig2);

    // Clark-step ambiguity diagnostic contains `{urn:test2}` without a prefix.
    let p_ambig2 = InfosetPath::from_parts(alloc::vec!["root".into(), "{urn:test2}multi2".into()], true);
    let err_ambig2 = doc_ambig2.find_element_with_policy_checked(&p_ambig2, 0, false, crate::types::UnqualifiedPathStepPolicy::NoNamespace, &[]).unwrap_err();
    assert!(err_ambig2.message.as_str().contains("{urn:test2}"));

    // Match with prefix `ns` in the path step but no prefix on the element (line 377).
    // Diagnostic falls back to the step's prefix `ns` paired with the resolved namespace `urn:test2`.
    let p_ambig3 = InfosetPath::from_parts(alloc::vec!["root".into(), "ns:multi2".into()], true);
    let ns_scope = [(alloc::string::String::from("ns"), alloc::string::String::from("urn:test2"))];
    let err_ambig3 = doc_ambig2.find_element_with_policy_checked(&p_ambig3, 0, false, crate::types::UnqualifiedPathStepPolicy::NoNamespace, &ns_scope).unwrap_err();
    assert!(err_ambig3.message.as_str().contains("ns:{urn:test2}"));

    // 4. Missing intermediate and leaf step traversal (lines 418, 424):
    // Nonexistent leaf step must yield `Ok(None)` rather than an error.
    let p_nonexistent_leaf = InfosetPath::from_parts(alloc::vec!["root".into(), "does_not_exist".into()], true);
    let res_leaf = doc_ambig.find_element_with_policy_checked(&p_nonexistent_leaf, 0, false, crate::types::UnqualifiedPathStepPolicy::NoNamespace, &[]).unwrap();
    assert!(res_leaf.is_none());

    // Nonexistent intermediate parent step must also short-circuit cleanly to `Ok(None)`.
    let p_nonexistent_mid = InfosetPath::from_parts(alloc::vec!["root".into(), "missing_parent".into(), "child".into()], true);
    let res_mid = doc_ambig.find_element_with_policy_checked(&p_nonexistent_mid, 0, false, crate::types::UnqualifiedPathStepPolicy::NoNamespace, &[]).unwrap();
    assert!(res_mid.is_none());

    // 5. reorder_children_from beyond child bounds (line 637):
    // `start_index = 100` exceeds `children.len()` (1) and must be a safe no-op without panicking.
    let mut b_reorder = InfosetBuilder::new();
    b_reorder.push_event(InfosetEvent::StartElement { name: QName::local("r"), is_nil: false }).unwrap();
    b_reorder.push_event(InfosetEvent::SimpleValue { name: QName::local("c"), value: DfdlValue::Int(1) }).unwrap();
    b_reorder.reorder_children_from(100, &["c"]);

    // 6. Explicit index within matches range (lines 397-404):
    // Verify indexing array elements by 1-based index returns the exact child (`Int(1)`).
    // Even with `occurs_index = 0`, explicit `[1]` removes path ambiguity.
    let p_exp_idx = InfosetPath::from_parts(alloc::vec!["root".into(), "{urn:test}multi[1]".into()], true);
    let elem_exp = doc_ambig.find_element_with_policy_checked(&p_exp_idx, 0, false, crate::types::UnqualifiedPathStepPolicy::NoNamespace, &[]).unwrap();
    assert!(elem_exp.is_some());
    if let Some(el) = elem_exp {
        assert_eq!(el.state, ElementState::Value(DfdlValue::Int(1)));
    }

    // 7. Last step occurs_index resolution on multiple matches (lines 408-415):
    // `occurs_index = 2` with `is_self_or_descendant = true` selects the 2nd occurrence (`Int(2)`).
    // Models DFDL array-context relative expressions resolving the current occurrence index.
    let p_self_ref = InfosetPath::from_parts(alloc::vec!["root".into(), "{urn:test}multi".into()], true);
    let elem_occurs = doc_ambig.find_element_with_policy_checked(&p_self_ref, 2, true, crate::types::UnqualifiedPathStepPolicy::NoNamespace, &[]).unwrap();
    assert!(elem_occurs.is_some());
    if let Some(el) = elem_occurs {
        assert_eq!(el.state, ElementState::Value(DfdlValue::Int(2)));
    }

    // 8. EventStream flattening with Empty and Nil element states (lines 796-810):
    // Verify EventStream round-trips both empty element and nillable element variants.
    let mut doc_states = InfosetDocument::new();
    let mut root_states = InfosetElement::complex(QName::local("r_states"));
    // Construct simple children directly in `Empty` and `Nil` states.
    let e_empty = InfosetElement::simple(QName::local("e_empty"), ElementState::Empty);
    let e_nil = InfosetElement::simple(QName::local("e_nil"), ElementState::Nil);
    root_states.try_add_child(InfosetNode::Element(e_empty)).unwrap();
    root_states.try_add_child(InfosetNode::Element(e_nil)).unwrap();
    doc_states.root = Some(root_states);

    // Collect all streamed events and confirm both `EmptyValue` and `NilValue` appear.
    let mut stream = InfosetTreeSource::from_document(&doc_states).unwrap();
    let mut events = Vec::new();
    while let Some(ev) = stream.next_event().unwrap() {
        events.push(ev);
    }
    // Verify both special scalar states were emitted rather than dropped or turned into SimpleValue.
    assert!(events.iter().any(|ev| matches!(ev, InfosetEvent::EmptyValue { .. })));
    assert!(events.iter().any(|ev| matches!(ev, InfosetEvent::NilValue { .. })));

    // 9. UnqualifiedPathStepPolicy coverage: DefaultNamespace and PreferDefaultNamespace
    // Exercises child resolution when a default namespace binding `("", "urn:default")` is configured or absent.
    let mut doc_policy = InfosetDocument::new();
    let mut root_policy = InfosetElement::complex(QName::local("r_pol"));
    // Place an unqualified `item` and a `urn:default`-namespaced `item` under the same parent.
    let child_no_ns = InfosetElement::simple(QName::local("item"), ElementState::Value(DfdlValue::Int(10)));
    let child_with_ns = InfosetElement::simple(QName::with_namespace("urn:default", "item", None), ElementState::Value(DfdlValue::Int(20)));
    root_policy.try_add_child(InfosetNode::Element(child_no_ns)).unwrap();
    root_policy.try_add_child(InfosetNode::Element(child_with_ns)).unwrap();
    doc_policy.root = Some(root_policy);

    let p_item = InfosetPath::from_parts(alloc::vec!["r_pol".into(), "item".into()], true);
    // DefaultNamespace with no default uri configured matches child without namespace.
    let found_no_ns = doc_policy.find_element_with_policy_checked(&p_item, 0, false, crate::types::UnqualifiedPathStepPolicy::DefaultNamespace, &[]).unwrap();
    assert!(found_no_ns.is_some());

    // PreferDefaultNamespace when default uri (`"" -> "urn:default"`) is present matches child with default namespace.
    let ns_def = [(alloc::string::String::new(), alloc::string::String::from("urn:default"))];
    let found_def_ns = doc_policy.find_element_with_policy_checked(&p_item, 0, false, crate::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace, &ns_def).unwrap();
    assert!(found_def_ns.is_some());

    // 10. Clark notation path step: `{urn:default}item` resolves directly by namespace URI.
    let p_clark = InfosetPath::from_parts(alloc::vec!["r_pol".into(), "{urn:default}item".into()], true);
    let found_clark = doc_policy.find_element_with_policy_checked(&p_clark, 0, false, crate::types::UnqualifiedPathStepPolicy::NoNamespace, &[]).unwrap();
    assert!(found_clark.is_some());

    // 11. Qualified path step where prefix is on element itself (lines 270-274):
    // Even with empty `in_scope_namespaces`, `my_pfx:child` matches `child_pfx` via stored prefix.
    let mut doc_pfx = InfosetDocument::new();
    let mut root_pfx = InfosetElement::complex(QName::local("r_pfx"));
    let child_pfx = InfosetElement::simple(QName::with_namespace("urn:my", "child", Some("my_pfx")), ElementState::Value(DfdlValue::Int(30)));
    root_pfx.try_add_child(InfosetNode::Element(child_pfx)).unwrap();
    doc_pfx.root = Some(root_pfx);
    // Query with `my_pfx:child` and `&[]` to exercise element-prefix fallback matching.
    let p_pfx = InfosetPath::from_parts(alloc::vec!["r_pfx".into(), "my_pfx:child".into()], true);
    let found_pfx = doc_pfx.find_element_with_policy_checked(&p_pfx, 0, false, crate::types::UnqualifiedPathStepPolicy::NoNamespace, &[]).unwrap();
    assert!(found_pfx.is_some());

    // 12. PreferDefaultNamespace must NOT fall back to foreign namespaces (P0-14):
    // Child in `urn:other` must not match when default namespace is `urn:default`.
    let mut doc_other = InfosetDocument::new();
    let mut root_other = InfosetElement::complex(QName::local("r_pol"));
    let child_other = InfosetElement::simple(QName::with_namespace("urn:other", "item", None), ElementState::Value(DfdlValue::Int(40)));
    root_other.try_add_child(InfosetNode::Element(child_other)).unwrap();
    doc_other.root = Some(root_other);
    // Unqualified `item` under `PreferDefaultNamespace` must reject `urn:other`.
    let found_other = doc_other.find_element_with_policy_checked(&p_item, 0, false, crate::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace, &ns_def).unwrap();
    assert!(found_other.is_none());

    // 13. PreferDefaultNamespace without default uri also must NOT match namespaced children.
    // Prevents unqualified steps from silently matching arbitrary target namespaces.
    let found_other_no_def = doc_other.find_element_with_policy_checked(&p_item, 0, false, crate::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace, &[]).unwrap();
    assert!(found_other_no_def.is_none());
}

/// Verifies strict DFDL/XSD 1.0 namespace matching for prefixed and Clark-notation path steps.
///
/// Under XML Schema / DFDL path resolution, a namespace-qualified step (either
/// `prefix:local` bound in `in_scope_namespaces` or `{uri}local` in Clark notation)
/// explicitly specifies a target namespace and MUST NOT match an unqualified local
/// element (which has `namespace == None`), even under `PreferDefaultNamespace`.
/// Conversely, when both qualified and unqualified siblings coexist, the qualified
/// step must select only the namespace-matching element.
///
/// # Preconditions
/// - `in_scope_ns` maps prefix `"ms"` to namespace URI `"urn:nato:stanag"`.
/// - First document contains only an unqualified `<field>` (`namespace = None`).
/// - Second document places both unqualified `<field>` (`1`) and qualified
///   `<ms:field>` (`2`) as siblings under `<root>`.
///
/// # Verified Properties
/// - Prefixed step `ms:field` and Clark step `{urn:nato:stanag}field` return
///   `Ok(None)` against an unqualified child, even with `PreferDefaultNamespace`.
/// - When both siblings exist, both lookups return the qualified child with
///   `namespace == Some("urn:nato:stanag")`.
///
/// # Normative References
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
#[test]
fn test_prefixed_and_clark_strict_namespace_matching() {
    // Arrange: build a document containing only an unqualified `field` child.
    let mut doc = InfosetDocument::new();
    let mut root = InfosetElement::complex(QName::local("root"));

    // Unqualified child element (no namespace, no prefix)
    let unqual_child = InfosetElement::simple(
        QName::local("field"),
        ElementState::Value(DfdlValue::Int(100)),
    );
    root.try_add_child(InfosetNode::Element(unqual_child)).unwrap();
    doc.root = Some(root);

    // Bind prefix `ms` to `urn:nato:stanag` for path lookup.
    let in_scope_ns = [("ms".into(), "urn:nato:stanag".into())];

    // 1. Prefixed step `ms:field` does NOT match unqualified element even with PreferDefaultNamespace.
    // `PreferDefaultNamespace` only applies to unprefixed steps, never prefixed ones.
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

    // 2. Clark notation step `{urn:nato:stanag}field` does NOT match unqualified element.
    // Explicit `{uri}` qualification requires an identical `Some(uri)` on the element QName.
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

    // 3. When a qualified child exists alongside an unqualified sibling, both prefixed and Clark
    // steps must resolve exclusively to the qualified child (`urn:nato:stanag`).
    let mut doc_both = InfosetDocument::new();
    let mut root_both = InfosetElement::complex(QName::local("root"));
    // First sibling: local unqualified `field` (`1`).
    let unqual = InfosetElement::simple(
        QName::local("field"),
        ElementState::Value(DfdlValue::Int(1)),
    );
    // Second sibling: qualified `ms:field` in `urn:nato:stanag` (`2`).
    let qual = InfosetElement::simple(
        QName::with_namespace("urn:nato:stanag", "field", Some("ms")),
        ElementState::Value(DfdlValue::Int(2)),
    );
    root_both.try_add_child(InfosetNode::Element(unqual)).unwrap();
    root_both.try_add_child(InfosetNode::Element(qual)).unwrap();
    doc_both.root = Some(root_both);

    // Assert prefixed lookup resolves to the qualified child under `NoNamespace` policy.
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

    // Assert Clark-notation lookup resolves to the same qualified child without needing prefix match.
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

/// Verifies `InfosetDocument::has_hidden_elements` and consuming `into_stripped_hidden`.
///
/// DFDL hidden groups (`dfdl:hiddenGroupRef`) remain in the Infoset during parsing
/// so expressions can reference hidden fields, and are stripped before final
/// Infoset output. `into_stripped_hidden` avoids unnecessary tree mutations when
/// `has_hidden_elements` reports `false`, and otherwise removes hidden subtrees
/// in place while recomputing `total_nodes`.
///
/// # Preconditions
/// - First tree (`Root -> Field1`) contains zero hidden nodes (`is_hidden == false`).
/// - Second tree (`Frame -> PublicField, HiddenPad`) marks `HiddenPad` via `.with_hidden(true)`.
///
/// # Verified Properties
/// - Clean documents report `has_hidden_elements == false` and retain `total_nodes == 2`.
/// - Documents with `is_hidden == true` children report `has_hidden_elements == true`,
///   and `into_stripped_hidden` removes hidden nodes, leaves `PublicField`, and updates
///   `total_nodes` to `2`.
///
/// # Normative References
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
#[test]
fn test_strip_hidden_in_place_and_into_stripped_hidden() {
    // Document with no hidden elements: `has_hidden_elements` returns false, `into_stripped_hidden` is a fast no-op.
    let mut root_clean = InfosetElement::complex(QName::local("Root"));
    root_clean.try_add_child(InfosetNode::Element(InfosetElement::simple(
        QName::local("Field1"),
        ElementState::Value(DfdlValue::Int(42)),
    ))).unwrap();
    let doc_clean = InfosetDocument::with_root(root_clean);
    // Confirm the pre-scan predicate detects no hidden descendants.
    assert!(!InfosetDocument::has_hidden_elements(doc_clean.root.as_ref().unwrap()));

    // Verify clean document preserves `total_nodes == 2` and single child (`Field1`).
    let stripped_clean = doc_clean.clone().into_stripped_hidden();
    assert_eq!(stripped_clean.total_nodes, 2);
    assert_eq!(stripped_clean.root.as_ref().unwrap().children.len(), 1);

    // Document with hidden elements: add one visible field and one hidden padding field.
    let mut root_hidden = InfosetElement::complex(QName::local("Frame"));
    root_hidden.try_add_child(InfosetNode::Element(InfosetElement::simple(
        QName::local("PublicField"),
        ElementState::Value(DfdlValue::Int(10)),
    ))).unwrap();
    // Mark `HiddenPad` with `.with_hidden(true)` to model a `dfdl:hiddenGroupRef` element.
    root_hidden.try_add_child(InfosetNode::Element(
        InfosetElement::simple(
            QName::local("HiddenPad"),
            ElementState::Value(DfdlValue::Int(99)),
        ).with_hidden(true)
    )).unwrap();
    let doc_hidden = InfosetDocument::with_root(root_hidden);
    // Pre-scan must return `true` when any descendant has `is_hidden == true`.
    assert!(InfosetDocument::has_hidden_elements(doc_hidden.root.as_ref().unwrap()));

    // Stripping in place removes `HiddenPad`, leaving `Frame` + `PublicField` (`total_nodes == 2`).
    let stripped_doc = doc_hidden.into_stripped_hidden();
    assert_eq!(stripped_doc.total_nodes, 2); // Frame + PublicField
    assert_eq!(stripped_doc.root.as_ref().unwrap().children.len(), 1);
    // Verify the remaining child is `PublicField` rather than `HiddenPad`.
    match &stripped_doc.root.as_ref().unwrap().children[0] {
        InfosetNode::Element(ref e) => assert_eq!(e.name.local_name, "PublicField"),
    }
}

/// Verifies Wave C3 strict infoset path resolution and event omission rules:
/// Clark-notation `current_path`, strict `parent::` axis matching without sibling
/// fallback, predicate evaluation error propagation, strict root matching, and
/// omitting `ElementState::Absent` nodes in `InfosetTreeSource`.
///
/// # Verified Properties
/// - `InfosetBuilder::try_current_path` preserves Clark-notation namespace URIs
///   (`{urn:test:ns}root`).
/// - Absolute lookups whose first step mismatches the document root (`/wrongroot/child`,
///   `/root/root/child`) return `None` without silently skipping/re-rooting.
/// - Evaluating `parent::wrong` via `eval_expr` fails instead of falling back to
///   a sibling named `wrong`.
/// - Dynamic predicate evaluation errors (`child[1 div 0]`) propagate as `Err`.
/// - `InfosetTreeSource` skips `ElementState::Absent` elements during event output.
///
/// # Normative References
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
#[test]
fn test_wave_c3_clark_paths_strict_axes_and_absent_events() {
    use crate::expr::eval::{eval_expr, ExprContext};
    use crate::expr::parse_expr;
    use crate::infoset::events::{InfosetEvent, InfosetEventSink};

    // 1. InfosetBuilder::current_path preserves Clark-notation namespaces ({ns}local).
    // Open `{urn:test:ns}root`, verify its active path, push `{urn:test:ns}child`, and close.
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
    // Active path segment uses `{uri}local` regardless of source prefix `t`.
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
    // Build `/root` with nested `/root/child/leaf`, sibling `/root/wrong`, and `/root/absentLeaf`.
    let mut root = InfosetElement::complex(QName::local("root"));
    let mut child = InfosetElement::complex(QName::local("child"));
    // Attach scalar `leaf` under `child`.
    child
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("leaf"),
            ElementState::Value(DfdlValue::Int(42)),
        )))
        .unwrap();
    root.try_add_child(InfosetNode::Element(child)).unwrap();
    // Attach sibling `wrong` directly under `root` to test `parent::wrong` non-fallback.
    root.try_add_child(InfosetNode::Element(InfosetElement::simple(
        QName::local("wrong"),
        ElementState::Value(DfdlValue::Int(99)),
    )))
    .unwrap();
    // Attach an `Absent` leaf element that must not appear in serialized event output.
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
    // Division by zero inside `child[1 div 0]` must surface an evaluation error.
    let root_path = InfosetPath::parse("/root");
    let mut root_ctx = ExprContext::new(Some(&doc), &root_path, &[]);
    let bad_pred = parse_expr("child[1 div 0]").unwrap();
    assert!(eval_expr(&bad_pred, &mut root_ctx).is_err());

    // 3. InfosetTreeSource omits ElementState::Absent elements when emitting events.
    // Drain all events from `doc` and confirm `absentLeaf` never appears in any event.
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

/// Verifies `ResourceLimits::max_infoset_nodes` enforcement and `try_current_path_for_element` states.
///
/// Tests that node-budget limits prevent unbounded Infoset growth across both
/// `StartElement` and `push_simple_value_with_location`, returning
/// `DFDLErrorKind::ImplementationLimit` when `max_infoset_nodes` is exceeded.
/// Also verifies `is_root_closed()` and `try_current_path_for_element` before and
/// after closing the root element.
///
/// # Preconditions
/// - Configures `ResourceLimits { max_infoset_nodes: 2, ..Default::default() }`.
/// - Pushes 1st node (`StartElement("a")`) and 2nd node (child `SimpleValue("a")`),
///   then attempts a 3rd node (`SimpleValue("b")`).
///
/// # Verified Properties
/// - `is_root_closed()` transitions from `false` while `a` is open to `true` after
///   `end_element("a")`.
/// - `try_current_path_for_element(Some("a"))` yields `/a/a` while outer `a` is
///   open on the stack and `/a` once the root has been closed.
/// - Exceeding `max_infoset_nodes` fails cleanly with `DFDLErrorKind::ImplementationLimit`.
///
/// # Normative References
/// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045) (Processing Errors / Implementation Limits)
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
#[test]
fn test_wave_pu25_node_limits_and_path_helper() {
    // P2-4: ResourceLimits::max_infoset_nodes enforced on StartElement / SimpleValue / fast push.
    let limits = crate::limits::ResourceLimits {
        max_infoset_nodes: 2,
        ..Default::default()
    };
    let mut b = InfosetBuilder::with_limits(limits);
    // Root has not yet been closed on an empty builder.
    assert!(!b.is_root_closed());
    // Push 1st node (`<a>`, count = 1).
    b.push_event(InfosetEvent::StartElement {
        name: QName::local("a"),
        is_nil: false,
    })
    .unwrap();
    // Recursive same-named child path appends before pushing inner <a>.
    let rec_path = b.try_current_path_for_element(Some("a")).unwrap();
    assert_eq!(alloc::format!("{}", rec_path), "/a/a");
    // Second node (`a`) succeeds within `max_infoset_nodes: 2` (count = 2).
    b.push_simple_value_with_location(QName::local("a"), DfdlValue::Int(1), false, None)
        .unwrap();
    // Third node (`b`) exceeds the limit of 2 and must fail with `ImplementationLimit`.
    let exceeded = b.push_simple_value_with_location(QName::local("b"), DfdlValue::Int(2), false, None);
    assert_eq!(exceeded.unwrap_err().kind, crate::error::DFDLErrorKind::ImplementationLimit);
    // Closing the root marks `is_root_closed()` true and returns `/a` for root-level queries.
    b.end_element(&QName::local("a")).unwrap();
    assert!(b.is_root_closed());
    assert_eq!(
        alloc::format!("{}", b.try_current_path_for_element(Some("a")).unwrap()),
        "/a"
    );
}

/// Verifies `InfosetBuilder::try_current_path_for_element` Clark-notation formatting and 1-based indexing.
///
/// Ensures that when predicting the path for an element under an open namespaced
/// parent, `try_current_path_for_element` preserves `{namespace}local` Clark
/// formatting and appends `[N]` (1-based) on the `last_step()` once prior
/// same-named sibling occurrences exist.
///
/// # Preconditions
/// - Opens `{urn:ns}root` (`prefix = Some("tns")`) on `InfosetBuilder`.
/// - Pushes two consecutive `{urn:ns}rec` simple children via `push_simple_value_with_location`.
///
/// # Verified Properties
/// - After 1st occurrence, `try_current_path_for_element(Some("rec"))` formats
///   `/{urn:ns}root/{urn:ns}rec` with no `[1]` predicate.
/// - After 2nd occurrence, it formats `/{urn:ns}root/{urn:ns}rec[2]` and sets
///   `last_step().and_then(|s| s.index_predicate)` to `Some(2)`.
///
/// # Normative References
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
#[test]
fn test_wave_pu37_current_path_for_element_clark_and_index() {
    // Arrange: open a namespaced complex root `{urn:ns}root`.
    let mut b = InfosetBuilder::new();
    let root_qn = QName::with_namespace("urn:ns", "root", Some("tns"));
    let rec_qn = QName::with_namespace("urn:ns", "rec", Some("tns"));
    b.push_event(InfosetEvent::StartElement {
        name: root_qn.clone(),
        is_nil: false,
    })
    .unwrap();
    // Push first `rec` child; path helper omits `[1]` when only one occurrence exists.
    b.push_simple_value_with_location(rec_qn.clone(), DfdlValue::String("one".into()), false, None)
        .unwrap();
    assert_eq!(
        alloc::format!("{}", b.try_current_path_for_element(Some("rec")).unwrap()),
        "/{urn:ns}root/{urn:ns}rec"
    );
    // Push second `rec` child; path helper formats the 1-based predicate `[2]` on `last_step`.
    b.push_simple_value_with_location(rec_qn, DfdlValue::String("two".into()), false, None)
        .unwrap();
    let p2 = b.try_current_path_for_element(Some("rec")).unwrap();
    assert_eq!(alloc::format!("{}", p2), "/{urn:ns}root/{urn:ns}rec[2]");
    // Verify the parsed `InfosetPathStep` carries `index_predicate == Some(2)`.
    assert_eq!(
        p2.last_step().and_then(|s| s.index_predicate),
        Some(2)
    );
}

/// Verifies parity between `query::bare_local_name` fast path and `QNameRef::parse`.
///
/// The query engine uses `bare_local_name` as a zero-allocation fast path when
/// extracting the local name from path steps and QNames. This test confirms exact
/// equivalence with `QNameRef::parse(sample).local` across empty inputs, plain
/// ASCII names, prefixed QNames, Clark-notation strings, whitespace-padded tokens,
/// and non-ASCII Unicode identifiers.
///
/// # Verified Properties
/// - `bare_local_name(sample) == QNameRef::parse(sample).local` for all 9 sample
///   inputs covering empty, bare, prefixed, Clark, padded, and UTF-8 cases.
#[test]
fn test_bare_local_name_fast_path_parity() {
    use super::query::bare_local_name;
    use crate::types::QNameRef;

    // Exercise empty, bare ASCII, prefixed, Clark-notation, padded, and Unicode samples.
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
        // Fast-path local extraction must match full `QNameRef::parse` on every sample.
        assert_eq!(
            bare_local_name(sample),
            QNameRef::parse(sample).local,
            "mismatch on sample {:?}",
            sample
        );
    }
}

/// Verifies that `InfosetBuilder::take_document` and `InfosetBuilder::reset` retain stack capacity.
///
/// Reusing a single `InfosetBuilder` across many parsed messages should avoid
/// reallocating the internal element stack `Vec` on every document. Both
/// `take_document()` and `reset()` must clear the logical document (`root: None`,
/// `total_nodes: 0`) while keeping `stack.capacity()` intact.
///
/// # Preconditions
/// - Fresh `InfosetBuilder::new()` begins with `stack.capacity() == 0`.
/// - Pushing the first `StartElement` grows the stack buffer to `cap_after_first >= 4`.
///
/// # Verified Properties
/// - `take_document()` returns the completed 2-node `InfosetDocument`, resets
///   `document().root` to `None` and `total_nodes` to `0`, and retains `cap_after_first`.
/// - Subsequent `reset()` after a second parse also clears `document().root` while
///   preserving `stack.capacity() == cap_after_first`.
#[test]
fn test_infoset_builder_reset_and_take_document_retains_stack_capacity() {
    // Arrange: a fresh builder starts with zero heap capacity on its element stack.
    let mut b = InfosetBuilder::new();
    assert_eq!(b.stack.capacity(), 0);

    // Opening the first element allocates the builder stack buffer (`capacity >= 4`).
    b.push_event(InfosetEvent::StartElement {
        name: QName::local("root"),
        is_nil: false,
    })
    .unwrap();
    let cap_after_first = b.stack.capacity();
    assert!(cap_after_first >= 4);

    // Populate a child, close `root`, and extract the document via `take_document`.
    b.push_simple_value_with_location(QName::local("leaf"), DfdlValue::Int(42), false, None)
        .unwrap();
    b.end_element(&QName::local("root")).unwrap();

    // Assert `take_document` yields the 2-node document, clears builder state, and keeps capacity.
    let doc1 = b.take_document().unwrap();
    assert_eq!(doc1.total_nodes, 2);
    assert!(b.document().root.is_none());
    assert_eq!(b.document().total_nodes, 0);
    assert_eq!(b.stack.capacity(), cap_after_first);

    // Next document reuse starts cleanly and produces an identical document.
    // Re-open `root`, push `leaf`, close `root`, and verify `reset()` preserves stack capacity.
    b.push_event(InfosetEvent::StartElement {
        name: QName::local("root"),
        is_nil: false,
    })
    .unwrap();
    b.push_simple_value_with_location(QName::local("leaf"), DfdlValue::Int(42), false, None)
        .unwrap();
    b.end_element(&QName::local("root")).unwrap();
    // Explicit `reset()` also clears the document while preserving stack buffer capacity.
    b.reset();
    assert!(b.document().root.is_none());
    assert_eq!(b.stack.capacity(), cap_after_first);
}
