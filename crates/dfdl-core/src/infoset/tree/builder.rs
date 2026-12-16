//! Event-driven [`InfosetBuilder`] and backtracking [`InfosetCheckpoint`] for constructing [`InfosetDocument`] trees.
//!
//! Normative reference: [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051), [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117), [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192), [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198).

extern crate alloc;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::events::{InfosetEvent, InfosetEventSink};
use crate::infoset::state::ElementState;
use crate::infoset::DfdlValue;
use crate::limits::ResourceLimits;
use crate::types::{InfosetPath, QName};
use crate::util::try_push;

use super::query::{bare_local_name, find_element_in_tree, find_elements_in_tree_impl, TreeLookupMode};
use super::{InfosetDocument, InfosetElement, InfosetNode};

#[inline]
fn local_part(name: &str) -> &str {
    bare_local_name(name)
}

/// Owned Infoset builder acting as an [`InfosetEventSink`].
#[derive(Debug, Clone)]
pub struct InfosetBuilder {
    limits: ResourceLimits,
    doc: InfosetDocument,
    pub(super) stack: Vec<InfosetElement>,
}

impl Default for InfosetBuilder {
    fn default() -> Self {
        Self::new()
    }
}

/// Lightweight, allocation-free checkpoint marker of [`InfosetBuilder`] state for backtracking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InfosetCheckpoint {
    stack_depth: usize,
    parent_child_count: usize,
    has_root: bool,
    total_nodes: usize,
}

impl InfosetBuilder {
    /// Creates a new [`InfosetBuilder`] with default resource limits.
    #[inline]
    #[must_use]
    pub fn new() -> Self {
        Self::with_limits(ResourceLimits::default())
    }

    /// Creates a new [`InfosetBuilder`] with configured resource limits.
    #[inline]
    #[must_use]
    pub const fn with_limits(limits: ResourceLimits) -> Self {
        Self {
            limits,
            doc: InfosetDocument::new(),
            stack: Vec::new(),
        }
    }

    /// Creates a checkpoint marker of current builder state for backtracking.
    #[inline]
    #[must_use]
    pub fn checkpoint(&self) -> InfosetCheckpoint {
        InfosetCheckpoint {
            stack_depth: self.stack.len(),
            parent_child_count: self.stack.last().map_or(0, |p| p.children.len()),
            has_root: self.doc.root.is_some(),
            total_nodes: self.doc.total_nodes,
        }
    }

    /// Restores builder state to a previous checkpoint.
    #[inline]
    pub fn rollback(&mut self, cp: InfosetCheckpoint) {
        self.stack.truncate(cp.stack_depth);
        if let Some(parent) = self.stack.last_mut() {
            parent.children.truncate(cp.parent_child_count);
        }
        if !cp.has_root {
            self.doc.root = None;
        }
        self.doc.total_nodes = cp.total_nodes;
    }

    /// Returns a reference to the constructed [`InfosetDocument`].
    #[inline]
    #[must_use]
    pub const fn document(&self) -> &InfosetDocument {
        &self.doc
    }

    /// Looks up an already-parsed sibling element directly in the immediate parent container.
    ///
    /// This enables O(1) zero-allocation lookup for relative path expressions like `../fieldName`.
    #[must_use]
    pub fn find_sibling_in_parent(&self, name: &str) -> Option<&InfosetElement> {
        let clean_target = local_part(name);
        let parent = self.stack.last()?;
        for child in parent.children.iter().rev() {
            let InfosetNode::Element(ref elem) = child;
            if elem.name.local_name == clean_target
                || elem.name.local_name == name
                || local_part(&elem.name.local_name) == clean_target
            {
                return Some(elem);
            }
        }
        None
    }

    /// Resolves all matching elements along `path` in the in-progress builder tree
    /// without failing on multi-match arrays or out-of-range final indices.
    pub fn find_elements_sequence<'a>(
        &'a self,
        path: &InfosetPath,
        policy: crate::types::UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> DFDLResult<Vec<&'a InfosetElement>> {
        find_elements_in_tree_impl(
            self.doc.root.as_ref().or_else(|| self.stack.first()),
            Some(&self.stack),
            path,
            TreeLookupMode::Sequence,
            policy,
            in_scope_namespaces,
        )
    }

    /// Resolves an element in the builder's in-progress Infoset respecting policy and namespaces.
    ///
    /// This performs zero allocations and zero copies, directly navigating the builder's
    /// element stack and parsed children.
    pub fn find_element_with_policy_checked<'a>(
        &'a self,
        path: &InfosetPath,
        occurs_index: usize,
        is_self_ref: bool,
        policy: crate::types::UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> DFDLResult<Option<&'a InfosetElement>> {
        find_element_in_tree(
            self.doc.root.as_ref().or_else(|| self.stack.first()),
            Some(&self.stack),
            path,
            occurs_index,
            is_self_ref,
            policy,
            in_scope_namespaces,
        )
    }

    /// Resolves an element in the builder's in-progress Infoset.
    #[inline]
    #[must_use]
    pub fn find_element<'a>(&'a self, path: &InfosetPath) -> Option<&'a InfosetElement> {
        self.find_element_with_policy_checked(
            path,
            0,
            false,
            crate::types::UnqualifiedPathStepPolicy::default(),
            &[],
        )
        .ok()
        .flatten()
    }

    /// Resolves an element with array index context.
    #[inline]
    #[must_use]
    pub fn find_element_with_context<'a>(
        &'a self,
        path: &InfosetPath,
        occurs_index: usize,
    ) -> Option<&'a InfosetElement> {
        self.find_element_with_policy_checked(
            path,
            occurs_index,
            false,
            crate::types::UnqualifiedPathStepPolicy::default(),
            &[],
        )
        .ok()
        .flatten()
    }

    /// Fallibly materializes the active [`InfosetDocument`], incorporating the open element stack.
    pub fn try_active_doc(&self) -> DFDLResult<InfosetDocument> {
        if let Some(ref _root) = self.doc.root {
            return Ok(self.doc.clone());
        }
        let Some(last) = self.stack.last() else {
            return Ok(InfosetDocument::new());
        };
        let mut curr = last.clone();
        for elem in self.stack.iter().rev().skip(1) {
            let mut parent = elem.clone();
            parent.try_add_child(InfosetNode::Element(curr))?;
            curr = parent;
        }
        let count = InfosetDocument::count_nodes_in_elem(&curr);
        Ok(InfosetDocument {
            root: Some(curr),
            total_nodes: count,
        })
    }

    /// Computes the path step corresponding to an infoset element on demand.
    fn path_step_for_elem(
        elem: &InfosetElement,
        index_predicate: Option<usize>,
    ) -> crate::types::PathStep {
        let clean_local = local_part(&elem.name.local_name);
        crate::types::PathStep {
            axis: crate::types::PathAxis::Child,
            target: if let Some(ref ns) = elem.name.namespace {
                crate::types::StepTarget::Clark {
                    raw: alloc::format!("{{{}}}{}", ns.as_str(), clean_local),
                    uri: alloc::string::String::from(ns.as_str()),
                    local: alloc::string::String::from(clean_local),
                }
            } else {
                crate::types::StepTarget::Unprefixed(alloc::string::String::from(clean_local))
            },
            index_predicate,
            predicate_expr: None,
            predicate_ast: None,
        }
    }

    /// Fallibly computes the [`InfosetPath`] to the currently open element on `stack`.
    pub fn try_current_path(&self) -> DFDLResult<InfosetPath> {
        let mut path = InfosetPath::root();
        if self.stack.is_empty() {
            if let Some(ref root) = self.doc.root {
                path.try_push_step(Self::path_step_for_elem(root, None))?;
            }
            return Ok(path);
        }
        for (i, elem) in self.stack.iter().enumerate() {
            let prev_count = if i > 0 {
                if let Some(parent) = self.stack.get(i.saturating_sub(1)) {
                    parent
                        .children
                        .iter()
                        .filter(|child| match child {
                            InfosetNode::Element(c) => {
                                c.name.local_name == elem.name.local_name
                                    && c.name.namespace == elem.name.namespace
                            }
                        })
                        .count()
                } else {
                    0
                }
            } else {
                0
            };
            path.try_push_step(Self::path_step_for_elem(
                elem,
                if prev_count > 0 {
                    Some(prev_count.saturating_add(1))
                } else {
                    None
                },
            ))?;
        }
        Ok(path)
    }

    /// Returns `true` when a root element has been populated and closed (`stack` is empty).
    #[inline]
    #[must_use]
    pub const fn is_root_closed(&self) -> bool {
        self.doc.root.is_some() && self.stack.is_empty()
    }

    /// Fallibly returns the current [`InfosetPath`] for an element context, appending `elem_name`
    /// when the element is not yet on `stack` and the root has not already closed.
    pub fn try_current_path_for_element(&self, elem_name: Option<&str>) -> DFDLResult<InfosetPath> {
        let mut path = self.try_current_path()?;
        if !self.is_root_closed() {
            if let Some(name) = elem_name {
                let clean_name = local_part(name);
                let matched_last = self
                    .last_child_element()
                    .filter(|e| local_part(&e.name.local_name) == clean_name);
                let step = if let Some(last_elem) = matched_last {
                    let last_clean = local_part(&last_elem.name.local_name);
                    let occ_count = self.stack.last().map_or(1, |parent| {
                        parent
                            .children
                            .iter()
                            .filter(|child| match child {
                                InfosetNode::Element(c) => {
                                    local_part(&c.name.local_name) == last_clean
                                        && c.name.namespace == last_elem.name.namespace
                                }
                            })
                            .count()
                    });
                    Self::path_step_for_elem(
                        last_elem,
                        if occ_count > 1 { Some(occ_count) } else { None },
                    )
                } else {
                    crate::types::PathStep {
                        axis: crate::types::PathAxis::Child,
                        target: crate::types::StepTarget::Unprefixed(alloc::string::String::from(
                            clean_name,
                        )),
                        index_predicate: None,
                        predicate_expr: None,
                        predicate_ast: None,
                    }
                };
                path.try_push_step(step)?;
            }
        }
        Ok(path)
    }

    #[inline]
    fn check_next_node_count(&self) -> DFDLResult<()> {
        if !self
            .limits
            .check_infoset_nodes(self.doc.total_nodes.saturating_add(1))
        {
            return Err(DFDLError::new(
                DFDLErrorKind::ImplementationLimit,
                "Infoset node count limit exceeded",
            ));
        }
        Ok(())
    }

    #[inline]
    fn append_leaf_element(&mut self, elem: InfosetElement) -> DFDLResult<()> {
        if let Some(parent) = self.stack.last_mut() {
            parent.try_add_child(InfosetNode::Element(elem))?;
            self.doc.total_nodes = self.doc.total_nodes.saturating_add(1);
        } else {
            self.doc.total_nodes = 1;
            self.doc.root = Some(elem);
        }
        Ok(())
    }

    /// Returns the number of occurrences of a child element with `local_name` added to current active parent.
    #[must_use]
    pub fn count_child_occurrences(&self, local_name: &str) -> usize {
        let clean_target = local_part(local_name);
        if let Some(parent) = self.stack.last() {
            parent
                .children
                .iter()
                .filter(|child| match child {
                    InfosetNode::Element(elem) => local_part(&elem.name.local_name) == clean_target,
                })
                .count()
        } else if let Some(ref root) = self.doc.root {
            usize::from(local_part(&root.name.local_name) == clean_target)
        } else {
            0
        }
    }

    /// Returns the number of child elements matching `name` (by QName namespace + local name)
    /// and hidden-group visibility `is_hidden` in the active parent (§14.5, §16, §18.5.2).
    #[must_use]
    pub fn count_child_occurrences_qname(&self, name: &QName, is_hidden: bool) -> usize {
        let target_local = local_part(&name.local_name);
        let matches_elem = |elem: &InfosetElement| -> bool {
            elem.is_hidden == is_hidden
                && elem.name.namespace == name.namespace
                && local_part(&elem.name.local_name) == target_local
        };
        if let Some(parent) = self.stack.last() {
            parent
                .children
                .iter()
                .filter(|child| match child {
                    InfosetNode::Element(elem) => matches_elem(elem),
                })
                .count()
        } else if let Some(ref root) = self.doc.root {
            usize::from(matches_elem(root))
        } else {
            0
        }
    }

    /// Returns the number of children in the currently active parent element.
    #[must_use]
    pub fn current_child_count(&self) -> usize {
        if let Some(parent) = self.stack.last() {
            parent.children.len()
        } else if let Some(ref root) = self.doc.root {
            root.children.len()
        } else {
            0
        }
    }

    /// Stably reorders children in the currently active parent added from `start_index`
    /// onwards according to the given schema element names (§14.3).
    pub fn reorder_children_from(&mut self, start_index: usize, schema_names: &[&str]) {
        let qnames: Vec<(Option<&str>, &str)> = schema_names.iter().map(|&n| (None, n)).collect();
        self.reorder_children_with_ns(start_index, &qnames, false);
    }

    /// Stably reorders children in the currently active parent added from `start_index`
    /// onwards according to the given `(namespace, local_name)` schema member keys (§14.3).
    pub fn reorder_children_qname_from(
        &mut self,
        start_index: usize,
        schema_names: &[(Option<&str>, &str)],
    ) {
        self.reorder_children_with_ns(start_index, schema_names, true);
    }

    fn reorder_children_with_ns(
        &mut self,
        start_index: usize,
        schema_names: &[(Option<&str>, &str)],
        match_namespace: bool,
    ) {
        let children = if let Some(parent) = self.stack.last_mut() {
            &mut parent.children
        } else if let Some(ref mut root) = self.doc.root {
            &mut root.children
        } else {
            return;
        };

        let Some(slice) = children.get_mut(start_index..) else {
            return;
        };
        slice.sort_by_key(|child| {
            let InfosetNode::Element(elem) = child;
            let local = local_part(&elem.name.local_name);
            let c_ns = elem.name.namespace.as_deref();
            schema_names
                .iter()
                .position(|&(s_ns, s_local)| {
                    local_part(s_local) == local
                        && (!match_namespace
                            || match (s_ns, c_ns) {
                                (Some(a), Some(b)) => a == b,
                                (None, None) => true,
                                _ => false,
                            })
                })
                .unwrap_or(usize::MAX)
        });
    }

    /// Returns the currently allocated nesting stack capacity on this builder.
    #[inline]
    #[must_use]
    pub const fn stack_capacity(&self) -> usize {
        self.stack.capacity()
    }

    /// Clears document and stack state so this builder can be reused across parses without
    /// releasing its stack allocation.
    #[inline]
    pub fn reset(&mut self) {
        self.doc.root = None;
        self.doc.total_nodes = 0;
        self.stack.clear();
    }

    /// Extracts the completed [`InfosetDocument`] and resets this builder while retaining
    /// its internal stack allocation for subsequent parses.
    pub fn take_document(&mut self) -> DFDLResult<InfosetDocument> {
        let doc = if self.doc.root.is_some() {
            InfosetDocument {
                root: self.doc.root.take(),
                total_nodes: core::mem::replace(&mut self.doc.total_nodes, 0),
            }
        } else if let Some(first) = self.stack.first() {
            self.doc.total_nodes = 0;
            InfosetDocument {
                root: Some(first.clone()),
                total_nodes: InfosetDocument::count_nodes_in_elem(first),
            }
        } else {
            self.doc.total_nodes = 0;
            InfosetDocument::new()
        };
        self.stack.clear();
        Ok(doc)
    }

    /// Consumes the builder and returns the completed [`InfosetDocument`].
    pub fn build(self) -> DFDLResult<InfosetDocument> {
        if self.doc.root.is_some() {
            Ok(self.doc)
        } else if let Some(first) = self.stack.first() {
            Ok(InfosetDocument {
                root: Some(first.clone()),
                total_nodes: InfosetDocument::count_nodes_in_elem(first),
            })
        } else {
            Ok(InfosetDocument::new())
        }
    }

    /// Receives a streaming [`InfosetEvent`] with explicit visibility status (§14.2).
    pub fn push_event_with_hidden(
        &mut self,
        event: InfosetEvent,
        is_hidden: bool,
    ) -> DFDLResult<()> {
        match event {
            InfosetEvent::StartDocument | InfosetEvent::EndDocument => Ok(()),
            InfosetEvent::StartElement { name, is_nil } => {
                let current_depth = self.stack.len().saturating_add(1);
                if !self.limits.check_nesting(current_depth) {
                    return Err(DFDLError::new(
                        DFDLErrorKind::ImplementationLimit,
                        "Infoset nesting depth limit exceeded",
                    ));
                }
                self.check_next_node_count()?;

                let state = if is_nil {
                    ElementState::Nil
                } else {
                    ElementState::NoValue
                };

                if self.stack.capacity() == 0 {
                    let _ = self.stack.try_reserve(4);
                }
                let elem = InfosetElement::simple(name, state).with_hidden(is_hidden);
                try_push(&mut self.stack, elem)?;
                self.doc.total_nodes = self.doc.total_nodes.saturating_add(1);
                Ok(())
            }
            InfosetEvent::EndElement { name } => self.end_element(&name),
            InfosetEvent::SimpleValue { name, value } => {
                self.check_next_node_count()?;
                let elem =
                    InfosetElement::simple(name, ElementState::Value(value)).with_hidden(is_hidden);
                self.append_leaf_element(elem)
            }
            InfosetEvent::EmptyValue { name } => {
                self.check_next_node_count()?;
                let elem = InfosetElement::simple(name, ElementState::Empty).with_hidden(is_hidden);
                self.append_leaf_element(elem)
            }
            InfosetEvent::NilValue { name } => {
                self.check_next_node_count()?;
                let elem = InfosetElement::simple(name, ElementState::Nil).with_hidden(is_hidden);
                self.append_leaf_element(elem)
            }
        }
    }

    /// Closes the currently active element matching `expected_name` without allocating an event or cloning the QName.
    pub fn end_element(&mut self, expected_name: &QName) -> DFDLResult<()> {
        let elem = self.stack.pop().ok_or_else(|| {
            DFDLError::new(DFDLErrorKind::Parse, "Unexpected EndElement event")
        })?;

        if &elem.name != expected_name {
            return Err(DFDLError::new(
                DFDLErrorKind::Parse,
                "Mismatched EndElement event QName",
            ));
        }

        if let Some(parent) = self.stack.last_mut() {
            parent.try_add_child(InfosetNode::Element(elem))?;
        } else {
            self.doc.total_nodes = InfosetDocument::count_nodes_in_elem(&elem);
            self.doc.root = Some(elem);
        }
        Ok(())
    }

    /// Sets the bit location `(start_bit, bit_length)` of the most recently inserted child element.
    pub fn set_last_element_location(&mut self, start_bit: usize, bit_length: usize) {
        if let Some(parent) = self.stack.last_mut() {
            if let Some(InfosetNode::Element(ref mut elem)) = parent.children.last_mut() {
                elem.location = Some((start_bit, bit_length));
            }
        } else if let Some(ref mut root) = self.doc.root {
            root.location = Some((start_bit, bit_length));
        }
    }

    /// Directly appends a simple value element with its bit location, avoiding event wrapping and secondary lookups.
    #[inline]
    pub fn push_simple_value_with_location(
        &mut self,
        name: QName,
        value: DfdlValue,
        is_hidden: bool,
        location: Option<(usize, usize)>,
    ) -> DFDLResult<()> {
        self.check_next_node_count()?;
        let mut elem =
            InfosetElement::simple(name, ElementState::Value(value)).with_hidden(is_hidden);
        elem.location = location;
        self.append_leaf_element(elem)
    }

    /// Pre-reserves child capacity on the active parent element to avoid incremental reallocations.
    #[inline]
    pub fn reserve_current_children(&mut self, additional: usize) {
        if let Some(parent) = self.stack.last_mut() {
            let cap = additional.min(self.limits.max_infoset_nodes).min(4096);
            if parent.children.capacity().saturating_sub(parent.children.len()) < cap {
                let _ = parent.children.try_reserve(cap);
            }
        }
    }

    /// Returns the most recently parsed child element of the active parent (or root if stack is empty).
    pub fn last_child_element(&self) -> Option<&InfosetElement> {
        if let Some(parent) = self.stack.last() {
            parent
                .children
                .last()
                .map(|InfosetNode::Element(ref elem)| elem)
        } else {
            self.doc.root.as_ref()
        }
    }
}

impl InfosetEventSink for InfosetBuilder {
    fn push_event(&mut self, event: InfosetEvent) -> DFDLResult<()> {
        self.push_event_with_hidden(event, false)
    }
}
