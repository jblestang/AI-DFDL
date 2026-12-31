//! Path navigation and query helpers for finalized `InfosetDocument` trees.

extern crate alloc;
use alloc::vec::Vec;
use core::ops::ControlFlow;

use super::engine::{count_simple_relative_siblings_impl, find_nodes_impl, InfosetNavBackend};
use super::matcher::TreeLookupMode;
use crate::error::DFDLResult;
use crate::infoset::state::ElementState;
use crate::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use crate::types::{InfosetPath, QName, UnqualifiedPathStepPolicy};

/// Lightweight [`InfosetNavBackend`] view over an `InfosetDocument` or in-flight `InfosetBuilder` stack.
struct TreeNavBackend<'a> {
    root: Option<&'a InfosetElement>,
    open_stack: Option<&'a [InfosetElement]>,
}

impl<'a> InfosetNavBackend<'a> for TreeNavBackend<'a> {
    type Node = &'a InfosetElement;

    #[inline]
    fn root(&self) -> Option<Self::Node> {
        self.root
    }

    #[inline]
    fn node_qname(&self, node: Self::Node) -> Option<&'a QName> {
        Some(&node.name)
    }

    #[inline]
    fn is_absent(&self, node: Self::Node) -> bool {
        matches!(node.state, ElementState::Absent)
    }

    #[inline]
    fn for_each_child<F>(&self, node: Self::Node, mut f: F)
    where
        F: FnMut(Self::Node) -> ControlFlow<()>,
    {
        for child_node in &node.children {
            let InfosetNode::Element(ref elem) = child_node;
            if f(elem).is_break() {
                return;
            }
        }
        // If traversing an in-progress `InfosetBuilder`, splice `open_stack[pos + 1]`
        // matched by pointer identity (`core::ptr::eq`) after committed children.
        if let Some(open) = self.open_stack {
            if let Some(active_child) = open
                .iter()
                .position(|e| core::ptr::eq(e, node))
                .and_then(|pos| open.get(pos.saturating_add(1)))
            {
                let _ = f(active_child);
            }
        }
    }
}

/// Extension trait attaching `InfosetPath` navigation helpers onto `dfdl_infoset::InfosetDocument`.
pub trait InfosetDocumentQueryExt {
    /// Finds an `InfosetElement` by path navigation from the document root.
    fn find_element<'a>(&'a self, path: &InfosetPath) -> Option<&'a InfosetElement>;
    /// Finds an `InfosetElement` by path navigation using `occurs_index` for array elements.
    fn find_element_with_context<'a>(
        &'a self,
        path: &InfosetPath,
        occurs_index: usize,
    ) -> Option<&'a InfosetElement>;
    /// Finds an `InfosetElement` by path navigation returning a `DFDLError` on ambiguity.
    fn find_element_with_context_checked<'a>(
        &'a self,
        path: &InfosetPath,
        occurs_index: usize,
        is_self_ref: bool,
    ) -> DFDLResult<Option<&'a InfosetElement>>;
    /// Resolves all matching elements along `path` in XPath node-sequence mode.
    fn find_elements_sequence<'a>(
        &'a self,
        path: &InfosetPath,
        policy: UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> DFDLResult<Vec<&'a InfosetElement>>;
    /// Finds an `InfosetElement` by path navigation matching namespaces and unqualified policy.
    fn find_element_with_policy_checked<'a>(
        &'a self,
        path: &InfosetPath,
        occurs_index: usize,
        is_self_ref: bool,
        policy: UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> DFDLResult<Option<&'a InfosetElement>>;
}

impl InfosetDocumentQueryExt for InfosetDocument {
    fn find_element<'a>(&'a self, path: &InfosetPath) -> Option<&'a InfosetElement> {
        self.find_element_with_context(path, 0)
    }

    fn find_element_with_context<'a>(
        &'a self,
        path: &InfosetPath,
        occurs_index: usize,
    ) -> Option<&'a InfosetElement> {
        self.find_element_with_context_checked(path, occurs_index, true)
            .ok()
            .flatten()
    }

    fn find_element_with_context_checked<'a>(
        &'a self,
        path: &InfosetPath,
        occurs_index: usize,
        is_self_ref: bool,
    ) -> DFDLResult<Option<&'a InfosetElement>> {
        self.find_element_with_policy_checked(
            path,
            occurs_index,
            is_self_ref,
            UnqualifiedPathStepPolicy::PreferDefaultNamespace,
            &[],
        )
    }

    fn find_elements_sequence<'a>(
        &'a self,
        path: &InfosetPath,
        policy: UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> DFDLResult<Vec<&'a InfosetElement>> {
        find_elements_in_tree_impl(
            self.root.as_ref(),
            None,
            path,
            TreeLookupMode::Sequence,
            policy,
            in_scope_namespaces,
        )
    }

    fn find_element_with_policy_checked<'a>(
        &'a self,
        path: &InfosetPath,
        occurs_index: usize,
        is_self_ref: bool,
        policy: UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> DFDLResult<Option<&'a InfosetElement>> {
        find_element_in_tree(
            self.root.as_ref(),
            None,
            path,
            occurs_index,
            is_self_ref,
            policy,
            in_scope_namespaces,
        )
    }
}

/// Traverses an element tree or in-progress builder stack to resolve an `InfosetPath` to a single element.
pub fn find_element_in_tree<'a>(
    root: Option<&'a InfosetElement>,
    open_stack: Option<&'a [InfosetElement]>,
    path: &InfosetPath,
    occurs_index: usize,
    is_self_ref: bool,
    policy: UnqualifiedPathStepPolicy,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
) -> DFDLResult<Option<&'a InfosetElement>> {
    find_elements_in_tree_impl(
        root,
        open_stack,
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

/// Core path-resolution engine over committed `InfosetElement` trees and optional `open_stack`s.
pub fn find_elements_in_tree_impl<'a>(
    root: Option<&'a InfosetElement>,
    open_stack: Option<&'a [InfosetElement]>,
    path: &InfosetPath,
    mode: TreeLookupMode,
    policy: UnqualifiedPathStepPolicy,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
) -> DFDLResult<Vec<&'a InfosetElement>> {
    let backend = TreeNavBackend { root, open_stack };
    find_nodes_impl(&backend, path, mode, policy, in_scope_namespaces)
}

/// Counts non-`Absent` direct children of the target ancestor resolved from a simple
/// relative `InfosetPath` (`local`, `./local`, or `../local`) with zero heap allocation.
pub fn count_simple_relative_siblings(
    doc: &InfosetDocument,
    current_path: &InfosetPath,
    rel_path: &InfosetPath,
    policy: UnqualifiedPathStepPolicy,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
) -> Option<usize> {
    let backend = TreeNavBackend {
        root: doc.root.as_ref(),
        open_stack: None,
    };
    count_simple_relative_siblings_impl(
        &backend,
        current_path,
        rel_path,
        policy,
        in_scope_namespaces,
    )
}
