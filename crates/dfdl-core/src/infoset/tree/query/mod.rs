//! Infoset path navigation and strict/loose element query helpers.
//!
//! Provides XPath 2.0 / DFDL path expression traversal over both finalized
//! `InfosetDocument` trees and in-progress `InfosetBuilder` element stacks.
//!
//! # Key Responsibilities
//! - **Namespace & Policy Resolution**: Evaluates `StepTarget` variants (`Wildcard`,
//!   `Clark`, `Prefixed`, `Unprefixed`) against `UnqualifiedPathStepPolicy` and lexical
//!   `in_scope_namespaces` bindings.
//! - **1-Based Predicate Indexing**: Validates explicit `[N]` predicates (`1..=match_len`)
//!   and `occurs_index` array context, emitting `DFDLErrorCode::ArrayIndexOutOfRange` or
//!   empty node sequences depending on `TreeLookupMode`.
//! - **In-Flight Builder Integration**: Splices `open_stack` active elements onto committed
//!   parent `children` using pointer identity (`core::ptr::eq`) with zero cloning.
//! - **Query-Style Ambiguity Enforcement**: Rejects unpredicated multi-match steps in single
//!   evaluation mode as schema definition errors per DFDL path semantics.
//!
//! # Normative References
//! - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (Element Information Item)
//! - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Path Expressions)
//! - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (Expression Evaluation)
//! - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (Expression Language)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/)


pub mod arena;
pub mod builder;
pub mod document;
mod engine;
pub mod matcher;

pub use arena::InfosetArenaQueryExt;
pub use builder::InfosetBuilderQueryExt;
pub use document::{
    count_simple_relative_siblings, find_element_in_tree, find_elements_in_tree_impl,
    InfosetDocumentQueryExt,
};
pub(crate) use matcher::path_step_from_qname;
pub use matcher::{bare_local_name, TreeLookupMode};

/// Unit tests for fast-path relative sibling counting and absent-element exclusion.
#[cfg(all(test, feature = "expr-parser"))]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::infoset::{DfdlValue, ElementState, InfosetDocument, InfosetElement, InfosetNode};
    use crate::types::{InfosetPath, QName, UnqualifiedPathStepPolicy};
    use alloc::vec::Vec;

    /// Constructs a leaf `InfosetElement` with no children, location, or nil attribute for tests.
    ///
    /// # Arguments
    /// - `name`: Local element name.
    /// - `state`: Initial `ElementState` (`NoValue`, `Value`, or `Absent`).
    ///
    /// # Returns
    /// Minimal `InfosetElement` suitable for constructing synthetic test trees.
    fn make_simple(name: &str, state: ElementState) -> InfosetElement {
        InfosetElement {
            name: QName::local(name),
            state,
            children: Vec::new(),
            is_hidden: false,
            nil_attribute: None,
            location: None,
        }
    }

    /// Verifies `count_simple_relative_siblings` for `../item` and `./item` while skipping `Absent` nodes.
    #[test]
    fn test_count_simple_relative_siblings_parent_and_self_and_absent() {
        // Arrange: build `/root/ackID` with `count`, two present `item`s, and one `Absent` `item`.
        let mut ack_id = make_simple("ackID", ElementState::NoValue);
        ack_id.children.push(InfosetNode::Element(make_simple(
            "count",
            ElementState::Value(DfdlValue::UnsignedShort(2)),
        )));
        ack_id.children.push(InfosetNode::Element(make_simple(
            "item",
            ElementState::Value(DfdlValue::Int(10)),
        )));
        ack_id.children.push(InfosetNode::Element(make_simple(
            "item",
            ElementState::Value(DfdlValue::Int(20)),
        )));
        ack_id.children.push(InfosetNode::Element(make_simple(
            "item",
            ElementState::Absent,
        )));
        let mut root = make_simple("root", ElementState::NoValue);
        root.children.push(InfosetNode::Element(ack_id));
        let doc = InfosetDocument {
            root: Some(root),
            total_nodes: 6,
        };

        // Act & Assert (parent hop `../item` from `/root/ackID/count`): only 2 present items count.
        let cur_on_count = InfosetPath::parse("/root/ackID/count");
        let rel_parent_item = InfosetPath::parse("../item");
        assert_eq!(
            count_simple_relative_siblings(
                &doc,
                &cur_on_count,
                &rel_parent_item,
                UnqualifiedPathStepPolicy::PreferDefaultNamespace,
                &[],
            ),
            Some(2)
        );

        // Act & Assert (self hop `./item` from `/root/ackID`): only 2 present items count.
        let cur_on_ack_id = InfosetPath::parse("/root/ackID");
        let rel_self_item = InfosetPath::parse("./item");
        assert_eq!(
            count_simple_relative_siblings(
                &doc,
                &cur_on_ack_id,
                &rel_self_item,
                UnqualifiedPathStepPolicy::PreferDefaultNamespace,
                &[],
            ),
            Some(2)
        );
    }
}
