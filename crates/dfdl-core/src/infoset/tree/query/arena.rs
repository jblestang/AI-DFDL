//! Path navigation and relative sibling counting helpers for flat `InfosetArena` trees.

extern crate alloc;
use alloc::vec::Vec;
use core::ops::ControlFlow;

use super::engine::{count_simple_relative_siblings_impl, find_nodes_impl, InfosetNavBackend};
use super::matcher::TreeLookupMode;
use crate::error::DFDLResult;
use crate::infoset::{ArenaElementState, ArenaNodeId, InfosetArena};
use crate::types::{InfosetPath, QName, UnqualifiedPathStepPolicy};

/// Lightweight [`InfosetNavBackend`] view over a flat [`InfosetArena`].
struct ArenaNavBackend<'a>(&'a InfosetArena);

impl<'a> InfosetNavBackend<'a> for ArenaNavBackend<'a> {
    type Node = ArenaNodeId;

    #[inline]
    fn root(&self) -> Option<Self::Node> {
        self.0.root()
    }

    #[inline]
    fn node_qname(&self, node: Self::Node) -> Option<&'a QName> {
        self.0.node(node).and_then(|n| self.0.node_name(n))
    }

    #[inline]
    fn is_absent(&self, node: Self::Node) -> bool {
        self.0
            .node(node)
            .is_some_and(|n| matches!(n.state, ArenaElementState::Absent))
    }

    #[inline]
    fn for_each_child<F>(&self, node: Self::Node, mut f: F)
    where
        F: FnMut(Self::Node) -> ControlFlow<()>,
    {
        for (cid, _) in self.0.children(node) {
            if f(cid).is_break() {
                return;
            }
        }
    }
}

/// Extension trait attaching `InfosetPath` navigation helpers onto [`InfosetArena`].
pub trait InfosetArenaQueryExt {
    /// Resolves all matching node IDs along `path` in XPath node-sequence mode.
    fn find_nodes_sequence(
        &self,
        path: &InfosetPath,
        policy: UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> DFDLResult<Vec<ArenaNodeId>>;

    /// Resolves a single node ID in `self` respecting policy, namespaces, and ambiguity rules.
    fn find_node_with_policy_checked(
        &self,
        path: &InfosetPath,
        occurs_index: usize,
        is_self_ref: bool,
        policy: UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> DFDLResult<Option<ArenaNodeId>>;

    /// Zero-allocation relative sibling count (`local`, `./local`, or `../local`), skipping `Absent` nodes.
    fn count_simple_relative_siblings(
        &self,
        current_path: &InfosetPath,
        rel_path: &InfosetPath,
        policy: UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> Option<usize>;
}

impl InfosetArenaQueryExt for InfosetArena {
    fn find_nodes_sequence(
        &self,
        path: &InfosetPath,
        policy: UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> DFDLResult<Vec<ArenaNodeId>> {
        let backend = ArenaNavBackend(self);
        find_nodes_impl(
            &backend,
            path,
            TreeLookupMode::Sequence,
            policy,
            in_scope_namespaces,
        )
    }

    fn find_node_with_policy_checked(
        &self,
        path: &InfosetPath,
        occurs_index: usize,
        is_self_ref: bool,
        policy: UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> DFDLResult<Option<ArenaNodeId>> {
        let backend = ArenaNavBackend(self);
        find_nodes_impl(
            &backend,
            path,
            TreeLookupMode::Single {
                occurs_index,
                is_self_ref,
            },
            policy,
            in_scope_namespaces,
        )
        .map(|mut v| v.pop())
    }

    fn count_simple_relative_siblings(
        &self,
        current_path: &InfosetPath,
        rel_path: &InfosetPath,
        policy: UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> Option<usize> {
        let backend = ArenaNavBackend(self);
        count_simple_relative_siblings_impl(
            &backend,
            current_path,
            rel_path,
            policy,
            in_scope_namespaces,
        )
    }
}
