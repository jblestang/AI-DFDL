//! Tests moved from `dfdl-core/src/schema/semantic/capability.rs`.

extern crate alloc;

/// Unit tests verifying [`analyze_capability`] across [`BackendProfile`] contracts, diagnostic
/// emission, partial JIT choice guards, and DAG-aware reachable term counting.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_hir::ir::{
        AlignmentKind, AlignmentUnits, CompiledAssert, CompiledElement, CompiledSequence,
        CompiledType, FailureType, ResolvedProperties, TermKind, TestKind,
    };
    use dfdl_infoset::DfdlSimpleType;
    use dfdl_sir::semantic::capability::analyze_capability;
    use dfdl_sir::semantic::capability::*;
    use dfdl_sir::types::{LengthKind, Representation, SequenceKind};
    use dfdl_types::QName;

    /// Verifies that a clean fixed-binary schema is `Supported` across `FullInterpreter`,
    /// `NativeJitDecoder`, and `PortableBinaryValidator`, while a schema containing an expression
    /// assert and an unordered sequence is `Unsupported` with both structured diagnostics.
    #[test]
    fn test_capability_profiles_fixed_binary_vs_unsupported_features() {
        // Shared baseline binary framing properties: 1-bit aligned implicit-length binary terms.
        let bin_props = ResolvedProperties {
            representation: Representation::Binary,
            alignment: 1,
            alignment_units: AlignmentUnits::Bits,
            alignment_kind: AlignmentKind::Manual,
            length_kind: LengthKind::Implicit,
            ..Default::default()
        };

        // 1. Clean fixed-binary packet: Supported by FullInterpreter, NativeJitDecoder, PortableBinaryValidator.
        // Arrange: build `root -> seq -> tag (xs:unsignedInt)`.
        let mut b = SchemaBuilder::new();
        // Add a scalar 32-bit unsigned integer leaf element with implicit binary length.
        let f_id = b
            .add_term_with_props(
                QName::local("tag"),
                TermKind::Element(CompiledElement {
                    name: QName::local("tag"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_props.clone(),
            )
            .unwrap();
        // Wrap `tag` inside an ordered sequence model group.
        let seq_id = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![f_id],
                }),
                bin_props.clone(),
            )
            .unwrap();
        // Wrap the sequence inside a singular complex root element (required by restricted backends).
        let root_id = b
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_props.clone(),
            )
            .unwrap();
        // Register `root` as the schema entry point and lower into Semantic IR.
        b.set_root(root_id);
        let schema = b.build_semantic().unwrap();

        // Act & Assert: all three profiles accept the 3-term fixed-binary packet.
        // FullInterpreter accepts any invariant-valid lowered schema.
        assert_eq!(
            analyze_capability(
                &schema,
                schema.root_element_id(),
                BackendProfile::FullInterpreter
            )
            .status,
            CapabilityStatus::Supported
        );
        // NativeJitDecoder accepts the MSB-first implicit-length fixed binary layout.
        assert_eq!(
            analyze_capability(
                &schema,
                schema.root_element_id(),
                BackendProfile::NativeJitDecoder
            )
            .status,
            CapabilityStatus::Supported
        );
        // PortableBinaryValidator accepts all 3 terms (`root`, `seq`, `tag`) with zero guards.
        let val_rep = analyze_capability(
            &schema,
            schema.root_element_id(),
            BackendProfile::PortableBinaryValidator,
        );
        assert_eq!(val_rep.status, CapabilityStatus::Supported);
        assert_eq!(val_rep.supported_term_count, 3);

        // 2. Assert + unordered sequence rejected with structured diagnostics.
        // Arrange: build `root -> uSeq (unordered) -> badField (with expression assert)`.
        let mut b2 = SchemaBuilder::new();
        // Attach a DFDL expression assert (`{ . gt 0 }`) to trigger statement rejection.
        let mut bad_props = bin_props.clone();
        bad_props.asserts.push(CompiledAssert {
            test_kind: TestKind::Expression,
            test_expr: String::from("{ . gt 0 }"),
            test_ast: dfdl_core::expr::parse_expr(". gt 0").ok(),
            compiled_regex: None,
            message: None,
            failure_type: FailureType::ProcessingError,
        });
        // Add the assert-bearing scalar element `badField`.
        let bad_el = b2
            .add_term_with_props(
                QName::local("badField"),
                TermKind::Element(CompiledElement {
                    name: QName::local("badField"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bad_props,
            )
            .unwrap();
        // Place `badField` inside an unordered sequence (`dfdl:sequenceKind="unordered"`).
        let bad_seq = b2
            .add_term_with_props(
                QName::local("uSeq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![bad_el],
                }),
                ResolvedProperties {
                    sequence_kind: SequenceKind::Unordered,
                    ..bin_props.clone()
                },
            )
            .unwrap();
        // Wrap `uSeq` inside a valid complex root element so traversal reaches both violations.
        let bad_root = b2
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(bad_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_props,
            )
            .unwrap();
        b2.set_root(bad_root);
        let bad_schema = b2.build_semantic().unwrap();

        // Act: analyze against `PortableBinaryValidator`, which inspects every sequence member
        // even after flagging `SequenceKind::Unordered`.
        let bad_rep = analyze_capability(
            &bad_schema,
            bad_schema.root_element_id(),
            BackendProfile::PortableBinaryValidator,
        );

        // Assert: report is `Unsupported` and captures both the assert statement and unordered
        // sequence diagnostics.
        assert_eq!(bad_rep.status, CapabilityStatus::Unsupported);
        // Member-level assert diagnostic must be preserved alongside the enclosing sequence failure.
        assert!(bad_rep.reasons.iter().any(|r| matches!(
            r.reason,
            UnsupportedReason::UnsupportedStatement("assert/discriminator")
        )));
        // Sequence-level unordered diagnostic must also be reported.
        assert!(bad_rep
            .reasons
            .iter()
            .any(|r| r.reason == UnsupportedReason::UnorderedSequenceUnsupported));
    }

    /// Verifies two invariants on a schema containing both detached arena terms and a partially
    /// JIT-compatible choice:
    /// 1. `FullInterpreter` counts only the 4 reachable terms rather than detached arena entries.
    /// 2. `NativeJitDecoder` returns `SupportedWithGuards` with `PartialChoiceBranchFiltering`
    ///    when one choice branch is JIT-eligible and the other carries an assert.
    #[test]
    fn test_capability_full_interpreter_subtree_count_and_choice_guards() {
        use dfdl_hir::ir::{CompiledChoice, LengthKind, Representation};

        // Shared baseline binary properties for all terms in the test schema.
        let bin_props = ResolvedProperties {
            representation: Representation::Binary,
            alignment: 1,
            alignment_units: AlignmentUnits::Bits,
            alignment_kind: AlignmentKind::Manual,
            length_kind: LengthKind::Implicit,
            ..Default::default()
        };

        // Build a schema with a detached unused complex subtree (3 extra terms)
        // plus a reachable choice with one JIT-eligible branch (key "1") and
        // one assert-bearing branch (key "2").
        let mut b = SchemaBuilder::new();
        // Arrange: create detached terms that remain unreachable from `root`.
        // Detached leaf element present in the schema arena but not referenced by `root`.
        let _detached_leaf = b
            .add_term_with_props(
                QName::local("detachedLeaf"),
                TermKind::Element(CompiledElement {
                    name: QName::local("detachedLeaf"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_props.clone(),
            )
            .unwrap();
        // Detached sequence wrapping `_detached_leaf`; also unreachable from `root`.
        let _detached_seq = b
            .add_term_with_props(
                QName::local("detachedSeq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![_detached_leaf],
                }),
                bin_props.clone(),
            )
            .unwrap();

        // Arrange: build a clean JIT-eligible branch with key `"1"`.
        // Setting `choice_branch_key` provides a single-byte tag for JIT choice dispatch.
        let good_branch = b
            .add_term_with_props(
                QName::local("goodBranch"),
                TermKind::Element(CompiledElement {
                    name: QName::local("goodBranch"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    choice_branch_key: Some(String::from("1")),
                    ..bin_props.clone()
                },
            )
            .unwrap();

        // Arrange: build an assert-bearing branch with key `"2"` that JIT must skip.
        let mut assert_props = ResolvedProperties {
            choice_branch_key: Some(String::from("2")),
            ..bin_props.clone()
        };
        // Adding a DFDL assert disqualifies `badBranch` from native JIT execution.
        assert_props.asserts.push(CompiledAssert {
            test_kind: TestKind::Expression,
            test_expr: String::from("{ . gt 0 }"),
            test_ast: dfdl_core::expr::parse_expr(". gt 0").ok(),
            compiled_regex: None,
            message: None,
            failure_type: FailureType::ProcessingError,
        });
        // Add the disqualified branch element with key `"2"`.
        let bad_branch = b
            .add_term_with_props(
                QName::local("badBranch"),
                TermKind::Element(CompiledElement {
                    name: QName::local("badBranch"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                assert_props,
            )
            .unwrap();

        // Arrange: assemble choice and root complex element.
        // Choice wraps one JIT-compatible branch (`goodBranch`) and one guarded-out branch.
        let ch_id = b
            .add_term_with_props(
                QName::local("pktChoice"),
                TermKind::Choice(CompiledChoice {
                    branches: alloc::vec![good_branch, bad_branch],
                }),
                ResolvedProperties {
                    choice_dispatch_key: Some(String::from("{ xs:string(dfdlx:lookAhead(0, 8)) }")),
                    choice_dispatch_key_ast: dfdl_core::expr::parse_expr(
                        "xs:string(dfdlx:lookAhead(0, 8))",
                    )
                    .ok()
                    .map(alloc::boxed::Box::new),
                    ..bin_props.clone()
                },
            )
            .unwrap();
        // Complex root wraps `pktChoice` directly.
        let root_id = b
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(ch_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_props,
            )
            .unwrap();
        b.set_root(root_id);
        let schema = b.build_semantic().unwrap();

        // 1. FullInterpreter subtree check must count only the 4 reachable terms (root, choice, 2 branches),
        // ignoring the 2 detached terms in `schema.terms()`.
        // Act & Assert (FullInterpreter): unconditionally `Supported` with count 4 and no guards.
        let full_rep = analyze_capability(&schema, root_id, BackendProfile::FullInterpreter);
        assert_eq!(full_rep.status, CapabilityStatus::Supported);
        assert_eq!(full_rep.supported_term_count, 4);
        assert!(full_rep.guards.is_empty());

        // 2. NativeJitDecoder supports the choice with an explicit PartialChoiceBranchFiltering guard
        // because 1 branch is JIT-eligible while 1 branch carries an assert.
        // Act & Assert (NativeJitDecoder): `SupportedWithGuards`, `is_supported() == true`, and 1
        // `PartialChoiceBranchFiltering` guard recording `skipped_branches == 1`.
        let jit_rep = analyze_capability(&schema, root_id, BackendProfile::NativeJitDecoder);
        assert_eq!(jit_rep.status, CapabilityStatus::SupportedWithGuards);
        assert!(jit_rep.is_supported());
        assert_eq!(
            jit_rep.guards,
            alloc::vec![CapabilityGuard::PartialChoiceBranchFiltering {
                choice_term_id: ch_id,
                skipped_branches: 1,
            }]
        );
    }

    /// Verifies that `count_reachable_terms` (via `BackendProfile::FullInterpreter`) deduplicates
    /// shared DAG subtrees reached through multiple `GroupRef` nodes while excluding detached
    /// terms in the schema arena.
    #[test]
    fn test_count_reachable_terms_shared_dag_and_detached() {
        use dfdl_hir::ir::{LengthKind, Representation};

        // Shared baseline binary properties for all nodes in the DAG.
        let bin_props = ResolvedProperties {
            representation: Representation::Binary,
            alignment: 1,
            alignment_units: AlignmentUnits::Bits,
            alignment_kind: AlignmentKind::Manual,
            length_kind: LengthKind::Implicit,
            ..Default::default()
        };

        // Arrange: create one detached term, one shared `sharedSeq -> leaf` subgraph, two
        // `GroupRef` handles (`grefA`, `grefB`) targeting `sharedSeq`, and an `outerSeq -> root`.
        let mut b = SchemaBuilder::new();
        // Detached arena term that is never reachable from `root_id`.
        let _detached = b
            .add_term_with_props(
                QName::local("detached"),
                TermKind::Element(CompiledElement {
                    name: QName::local("detached"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_props.clone(),
            )
            .unwrap();
        // Shared scalar leaf nested inside `sharedSeq`.
        let leaf = b
            .add_term_with_props(
                QName::local("leaf"),
                TermKind::Element(CompiledElement {
                    name: QName::local("leaf"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_props.clone(),
            )
            .unwrap();
        // Shared sequence target referenced twice via `grefA` and `grefB`.
        let shared_seq = b
            .add_term_with_props(
                QName::local("sharedSeq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![leaf],
                }),
                bin_props.clone(),
            )
            .unwrap();
        // Both group references point to the same `sharedSeq` node, creating a diamond DAG.
        let gref_a = b
            .add_term_with_props(
                QName::local("grefA"),
                TermKind::GroupRef(shared_seq),
                bin_props.clone(),
            )
            .unwrap();
        // Second reference to `sharedSeq` verifying DAG deduplication in `count_reachable_terms`.
        let gref_b = b
            .add_term_with_props(
                QName::local("grefB"),
                TermKind::GroupRef(shared_seq),
                bin_props.clone(),
            )
            .unwrap();
        // Outer sequence holding both group references in order.
        let outer_seq = b
            .add_term_with_props(
                QName::local("outerSeq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![gref_a, gref_b],
                }),
                bin_props.clone(),
            )
            .unwrap();
        // Root complex element anchoring the reachable DAG.
        let root_id = b
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(outer_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_props,
            )
            .unwrap();
        b.set_root(root_id);
        let schema = b.build_semantic().unwrap();

        // Reachable DAG nodes: root, outerSeq, grefA, grefB, sharedSeq, leaf = 6 unique nodes
        // (sharedSeq and leaf visited once despite 2 incoming GroupRefs; detached excluded).
        // Act: analyze full-interpreter capability from `root_id`.
        let rep = analyze_capability(&schema, root_id, BackendProfile::FullInterpreter);
        // Assert: `Supported` and exactly 6 unique reachable terms counted:
        // `{root, outerSeq, grefA, grefB, sharedSeq, leaf}` (not 8 from double-counting, not 7
        // from `_detached`).
        assert_eq!(rep.status, CapabilityStatus::Supported);
        assert_eq!(rep.supported_term_count, 6);
    }
}
