//! Event-driven [`InfosetBuilder`] and backtracking [`InfosetCheckpoint`] for constructing [`InfosetDocument`] trees.
//!
//! # Architecture Role
//! `InfosetBuilder` implements `InfosetEventSink` to bridge streaming DFDL parse events
//! (and zero-overhead direct scalar fast paths) with the owned `InfosetDocument` tree
//! representation. Path-aware XPath navigation lives in `dfdl_core::infoset::tree::query`
//! via `InfosetBuilderQueryExt`, keeping `dfdl-infoset` free of expression/path dependencies.
//!
//! # Key Invariants
//! - **Open stack vs. completed root**: `stack` holds currently open complex or nilled
//!   elements from the document root down to the active parent container. While the root
//!   element is open, `doc.root` remains `None`; once `end_element` closes the root (or a
//!   leaf event supplies a scalar root), `doc.root` becomes `Some(root)` and `stack` is empty.
//! - **Node & depth bounds**: Every open or leaf element checks `ResourceLimits` before
//!   insertion so untrusted inputs cannot cause unbounded stack depth or node allocation.
//! - **Speculative backtracking**: `checkpoint` and `rollback` record and restore stack
//!   depth, active parent child count, root presence, and `total_nodes` in O(1) without
//!   releasing vector capacity.
//!
//! # Normative References
//! - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (Infoset Element Information Items)
//! - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Points of Uncertainty and speculative rollback)
//! - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (Unordered sequences and child canonicalization)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden groups and infoset visibility)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and optional element occurrences)

extern crate alloc;
use alloc::vec::Vec;

use dfdl_types::error::{DFDLError, DFDLResult};
use dfdl_types::limits::ResourceLimits;
use dfdl_types::util::try_push;
use dfdl_types::{LimitKind, ParseKind, QName, QNameRef};

use crate::events::{InfosetEvent, InfosetEventSink};
use crate::state::ElementState;
use crate::value::DfdlValue;

use super::{InfosetDocument, InfosetElement, InfosetNode};

/// Extracts the bare local name from a raw, prefixed (`prefix:local`), or Clark-notation
/// (`{uri}local`) element name string without allocating.
#[inline]
#[must_use]
pub fn bare_local_name(s: &str) -> &str {
    if !s
        .as_bytes()
        .iter()
        .any(|&b| b == b':' || b == b'{' || b <= b' ' || b >= 0x80)
    {
        return s;
    }
    QNameRef::parse(s).local
}

/// Owned Infoset builder acting as an [`InfosetEventSink`].
///
/// Incrementally constructs an `InfosetDocument` from streaming `InfosetEvent` calls or direct
/// leaf insertions while maintaining an active-element `stack` for O(1) parent appends and
/// speculative `checkpoint`/`rollback`.
#[derive(Debug, Clone)]
pub struct InfosetBuilder {
    /// Configured resource bounds (maximum infoset nodes and maximum element nesting depth).
    limits: ResourceLimits,
    /// Completed document container; `root` stays `None` until the root element is closed.
    doc: InfosetDocument,
    /// Stack of currently open elements ordered from the root at index `0` to the active parent.
    stack: Vec<InfosetElement>,
}

impl Default for InfosetBuilder {
    /// Creates a new `InfosetBuilder` using `ResourceLimits::default()`.
    fn default() -> Self {
        Self::new()
    }
}

/// Lightweight, allocation-free checkpoint marker of [`InfosetBuilder`] state for backtracking.
///
/// Captures the builder's structural cursor prior to entering a DFDL point of uncertainty so
/// speculative branches can be cleanly discarded without cloning the partial tree.
///
/// # Normative References
/// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Points of Uncertainty)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InfosetCheckpoint {
    /// Number of open elements on `InfosetBuilder::stack` when the checkpoint was captured.
    stack_depth: usize,
    /// Number of children already attached to the innermost open parent (`0` if `stack` is empty).
    parent_child_count: usize,
    /// Whether `doc.root` was already populated (`Some`) at checkpoint creation time.
    has_root: bool,
    /// Cumulative `doc.total_nodes` count at checkpoint time for restoring limit accounting.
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

    /// Returns a read-only view of the currently open element stack (root at index `0`).
    #[inline]
    #[must_use]
    pub fn open_stack(&self) -> &[InfosetElement] {
        &self.stack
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

    /// Restores builder state to a previous checkpoint without releasing vector capacity.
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

    /// Returns `true` when a root element has been populated and closed (`stack` is empty).
    #[inline]
    #[must_use]
    pub const fn is_root_closed(&self) -> bool {
        self.doc.root.is_some() && self.stack.is_empty()
    }

    /// Looks up an already-parsed sibling element directly in the immediate parent container.
    ///
    /// Scans children in reverse insertion order so the most recently parsed matching sibling
    /// is returned first.
    #[must_use]
    pub fn find_sibling_in_parent(&self, name: &str) -> Option<&InfosetElement> {
        let clean_target = bare_local_name(name);
        let parent = self.stack.last()?;
        for child in parent.children.iter().rev() {
            let InfosetNode::Element(ref elem) = child;
            if elem.name.local_name == clean_target
                || elem.name.local_name == name
                || bare_local_name(&elem.name.local_name) == clean_target
            {
                return Some(elem);
            }
        }
        None
    }

    /// Fallibly materializes the active [`InfosetDocument`], incorporating the open element stack.
    pub fn try_active_doc(&self) -> DFDLResult<InfosetDocument> {
        if self.doc.root.is_some() {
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

    /// Enforces `ResourceLimits::max_infoset_nodes` before inserting one more element node.
    #[inline]
    fn check_next_node_count(&self) -> DFDLResult<()> {
        if !self
            .limits
            .check_infoset_nodes(self.doc.total_nodes.saturating_add(1))
        {
            return Err(DFDLError::limit(
                LimitKind::InfosetNodes,
                "Infoset node count limit exceeded",
            ));
        }
        Ok(())
    }

    /// Appends a leaf element to the active parent on `stack`, or sets it as `doc.root`.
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

    /// Returns the number of occurrences of a child element matching `local_name` in the active parent.
    #[must_use]
    pub fn count_child_occurrences(&self, local_name: &str) -> usize {
        let clean_target = bare_local_name(local_name);
        if let Some(parent) = self.stack.last() {
            parent
                .children
                .iter()
                .filter(|child| match child {
                    InfosetNode::Element(elem) => {
                        bare_local_name(&elem.name.local_name) == clean_target
                    }
                })
                .count()
        } else if let Some(ref root) = self.doc.root {
            usize::from(bare_local_name(&root.name.local_name) == clean_target)
        } else {
            0
        }
    }

    /// Returns the number of child elements matching `name` (namespace + local name) and `is_hidden`.
    #[must_use]
    pub fn count_child_occurrences_qname(&self, name: &QName, is_hidden: bool) -> usize {
        let target_local = bare_local_name(&name.local_name);
        let matches_elem = |elem: &InfosetElement| -> bool {
            elem.is_hidden == is_hidden
                && elem.name.namespace == name.namespace
                && bare_local_name(&elem.name.local_name) == target_local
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

    /// Stably reorders children added from `start_index` onwards by bare local name (§14.3).
    pub fn reorder_children_from(&mut self, start_index: usize, schema_names: &[&str]) {
        let qnames: Vec<(Option<&str>, &str)> = schema_names.iter().map(|&n| (None, n)).collect();
        self.reorder_children_with_ns(start_index, &qnames, false);
    }

    /// Stably reorders children added from `start_index` onwards by `(namespace, local_name)` (§14.3).
    pub fn reorder_children_qname_from(
        &mut self,
        start_index: usize,
        schema_names: &[(Option<&str>, &str)],
    ) {
        self.reorder_children_with_ns(start_index, schema_names, true);
    }

    /// Shared stable-sort implementation for unordered sequence canonicalization.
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
            let local = bare_local_name(&elem.name.local_name);
            let c_ns = elem.name.namespace.as_deref();
            schema_names
                .iter()
                .position(|&(s_ns, s_local)| {
                    bare_local_name(s_local) == local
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

    /// Strips all hidden (`dfdl:hiddenGroupRef`) element subtrees from the completed document,
    /// propagating allocation failures cleanly.
    #[inline]
    pub fn try_strip_hidden_in_place(&mut self) -> dfdl_types::error::DFDLResult<()> {
        self.doc.try_strip_hidden_in_place()
    }

    /// Strips all hidden (`dfdl:hiddenGroupRef`) element subtrees from the completed document.
    #[inline]
    pub fn strip_hidden_in_place(&mut self) {
        self.doc.strip_hidden_in_place();
    }

    /// Clears document and stack state while retaining stack heap allocation.
    #[inline]
    pub fn reset(&mut self) {
        self.doc.root = None;
        self.doc.total_nodes = 0;
        self.stack.clear();
    }

    /// Extracts the completed [`InfosetDocument`] and resets this builder retaining stack capacity.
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

    /// Receives a streaming [`InfosetEvent`] with explicit hidden-group visibility (§14.5).
    pub fn push_event_with_hidden(
        &mut self,
        event: InfosetEvent,
        is_hidden: bool,
    ) -> DFDLResult<()> {
        match event {
            InfosetEvent::StartDocument | InfosetEvent::EndDocument => Ok(()),
            InfosetEvent::StartElement { name, is_nil } => {
                if self.stack.is_empty() && self.doc.root.is_some() {
                    return Err(DFDLError::parse_static(
                        ParseKind::NilMismatch,
                        "Unexpected second root element in InfosetDocument",
                    ));
                }
                let current_depth = self.stack.len().saturating_add(1);
                if !self.limits.check_nesting(current_depth) {
                    return Err(DFDLError::limit(
                        LimitKind::NestingDepth,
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
                let mut elem = InfosetElement::simple(name, state).with_hidden(is_hidden);
                if is_nil {
                    elem.nil_attribute = Some(true);
                }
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

    /// Closes the currently active element matching `expected_name` without cloning its QName.
    pub fn end_element(&mut self, expected_name: &QName) -> DFDLResult<()> {
        let top = self.stack.last().ok_or_else(|| {
            DFDLError::parse(ParseKind::InputSourceError, "Unexpected EndElement event")
        })?;
        if &top.name != expected_name {
            return Err(DFDLError::parse(
                ParseKind::InputSourceError,
                "Mismatched EndElement event QName",
            ));
        }

        let elem = self.stack.pop().ok_or_else(|| {
            DFDLError::parse(ParseKind::InputSourceError, "Unexpected EndElement event")
        })?;

        if let Some(parent) = self.stack.last_mut() {
            parent.try_add_child(InfosetNode::Element(elem))?;
        } else {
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

    /// Directly appends a simple value element with its bit location, avoiding event wrapping.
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

    /// Best-effort bounded pre-reservation of child slots on the active parent element.
    #[inline]
    pub fn reserve_current_children(&mut self, additional: usize) {
        if let Some(parent) = self.stack.last_mut() {
            let cap = additional.min(self.limits.max_infoset_nodes).min(4096);
            if parent
                .children
                .capacity()
                .saturating_sub(parent.children.len())
                < cap
            {
                let _ = parent.children.try_reserve(cap);
            }
        }
    }

    /// Returns the most recently parsed child element of the active parent (or root if stack is empty).
    #[must_use]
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
    /// Processes a streaming `InfosetEvent` as a visible (`is_hidden = false`) Infoset item.
    fn push_event(&mut self, event: InfosetEvent) -> DFDLResult<()> {
        self.push_event_with_hidden(event, false)
    }
}
