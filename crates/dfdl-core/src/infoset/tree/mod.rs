//! Owned in-memory DFDL Infoset tree representation (`alloc`).
//!
//! Provides [`InfosetDocument`], [`InfosetElement`], and [`InfosetNode`] structures for owned DOM traversal and verification.

extern crate alloc;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::events::{InfosetEvent, InfosetEventSink};
use crate::infoset::state::ElementState;
use crate::infoset::DfdlValue;
use crate::limits::ResourceLimits;
use crate::types::{InfosetPath, QName};
use crate::util::try_push;

/// Individual node in an owned DFDL Infoset tree.
#[derive(Debug, Clone, PartialEq)]
pub enum InfosetNode {
    /// Element Information Item node.
    Element(InfosetElement),
}

/// Element Information Item in an owned Infoset tree.
#[derive(Debug, Clone)]
pub struct InfosetElement {
    /// Qualified Name of the element item.
    pub name: QName,
    /// Value state (Value, Empty, Nil, NoValue, Absent).
    pub state: ElementState,
    /// Children nodes if complex element container.
    pub children: Vec<InfosetNode>,
    /// Indicates if element is inside a hidden group (§14.2).
    pub is_hidden: bool,
    /// Explicit xsi:nil attribute value if present in infoset.
    pub nil_attribute: Option<bool>,
    /// Optional bit offset and length `(start_bit, bit_length)` in the binary input stream.
    pub location: Option<(usize, usize)>,
}

impl PartialEq for InfosetElement {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.state == other.state
            && self.children == other.children
            && self.is_hidden == other.is_hidden
            && self.nil_attribute == other.nil_attribute
    }
}

impl InfosetElement {
    /// Constructs a new simple element with a scalar value state.
    #[inline]
    #[must_use]
    pub const fn simple(name: QName, state: ElementState) -> Self {
        Self {
            name,
            state,
            children: Vec::new(),
            is_hidden: false,
            nil_attribute: None,
            location: None,
        }
    }

    /// Constructs a new complex element container.
    #[inline]
    #[must_use]
    pub const fn complex(name: QName) -> Self {
        Self {
            name,
            state: ElementState::NoValue,
            children: Vec::new(),
            is_hidden: false,
            nil_attribute: None,
            location: None,
        }
    }

    /// Sets the visibility flag for this element.
    #[inline]
    #[must_use]
    pub const fn with_hidden(mut self, is_hidden: bool) -> Self {
        self.is_hidden = is_hidden;
        self
    }

    /// Sets the explicit xsi:nil attribute state for this element.
    #[inline]
    #[must_use]
    pub const fn with_nil_attribute(mut self, nil: Option<bool>) -> Self {
        self.nil_attribute = nil;
        self
    }

    /// Adds a child node to a complex element using fallible allocation.
    pub fn try_add_child(&mut self, child: InfosetNode) -> DFDLResult<()> {
        if self.children.capacity() == 0 {
            let _ = self.children.try_reserve(24);
        }
        try_push(&mut self.children, child)
    }
}

/// Root Document Information Item containing the top-level Infoset element.
#[derive(Debug, Clone, PartialEq)]
pub struct InfosetDocument {
    /// Distinguished root element of the document.
    pub root: Option<InfosetElement>,
    /// Total node count tracking.
    pub total_nodes: usize,
}

impl Default for InfosetDocument {
    fn default() -> Self {
        Self::new()
    }
}

impl InfosetDocument {
    /// Constructs a new empty [`InfosetDocument`].
    #[inline]
    #[must_use]
    pub const fn new() -> Self {
        Self {
            root: None,
            total_nodes: 0,
        }
    }

    /// Builds an [`InfosetDocument`] from an owned root element.
    #[inline]
    pub fn with_root(root: InfosetElement) -> Self {
        let count = Self::count_nodes_in_elem(&root);
        Self {
            root: Some(root),
            total_nodes: count,
        }
    }

    fn count_nodes_in_elem(elem: &InfosetElement) -> usize {
        let mut count: usize = 1;
        for child in &elem.children {
            match child {
                InfosetNode::Element(ref sub) => {
                    count = count.saturating_add(Self::count_nodes_in_elem(sub));
                }
            }
        }
        count
    }

    /// Checks recursively whether this element or any of its descendants has `is_hidden == true`.
    #[must_use]
    pub fn has_hidden_elements(elem: &InfosetElement) -> bool {
        if elem.is_hidden {
            return true;
        }
        elem.children.iter().any(|child| match child {
            InfosetNode::Element(ref sub) => Self::has_hidden_elements(sub),
        })
    }

    /// Strips all elements marked as hidden in-place, without allocating a new tree when none are hidden,
    /// or using `retain_mut` to avoid cloning unmodified subtrees.
    pub fn strip_hidden_in_place(&mut self) {
        if let Some(ref root) = self.root {
            if !Self::has_hidden_elements(root) {
                return;
            }
        }
        if let Some(mut root) = self.root.take() {
            if root.is_hidden {
                self.root = None;
                self.total_nodes = 0;
            } else {
                Self::strip_hidden_from_elem_in_place(&mut root);
                let count = Self::count_nodes_in_elem(&root);
                self.root = Some(root);
                self.total_nodes = count;
            }
        }
    }

    fn strip_hidden_from_elem_in_place(elem: &mut InfosetElement) {
        elem.children.retain_mut(|child| match child {
            InfosetNode::Element(ref mut sub) => {
                if sub.is_hidden {
                    false
                } else {
                    Self::strip_hidden_from_elem_in_place(sub);
                    true
                }
            }
        });
    }

    /// Consumes `self` and strips all hidden elements in-place (§14.2).
    #[must_use]
    pub fn into_stripped_hidden(mut self) -> Self {
        self.strip_hidden_in_place();
        self
    }

    /// Produces a public [`InfosetDocument`] by stripping all elements marked as hidden (§14.2).
    #[must_use]
    pub fn strip_hidden(&self) -> Self {
        if let Some(ref root) = self.root {
            if !Self::has_hidden_elements(root) {
                return self.clone();
            }
        }
        let root = self.root.as_ref().and_then(Self::strip_hidden_from_elem);
        let count = root.as_ref().map_or(0, Self::count_nodes_in_elem);
        Self {
            root,
            total_nodes: count,
        }
    }

    fn strip_hidden_from_elem(elem: &InfosetElement) -> Option<InfosetElement> {
        if elem.is_hidden {
            return None;
        }
        let mut new_elem = elem.clone();
        new_elem.children = elem
            .children
            .iter()
            .filter_map(|child| match child {
                InfosetNode::Element(ref sub) => {
                    Self::strip_hidden_from_elem(sub).map(InfosetNode::Element)
                }
            })
            .collect();
        Some(new_elem)
    }
}

/// Owned Infoset builder acting as an [`InfosetEventSink`].
#[derive(Debug, Clone)]
pub struct InfosetBuilder {
    limits: ResourceLimits,
    doc: InfosetDocument,
    stack: Vec<InfosetElement>,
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
        let clean_target = if let Some(idx) = name.rfind(':') {
            &name[idx.saturating_add(1)..]
        } else {
            name
        };
        let parent = self.stack.last()?;
        for child in parent.children.iter().rev() {
            let InfosetNode::Element(ref elem) = child;
            if elem.name.local_name == clean_target || elem.name.local_name == name {
                return Some(elem);
            }
            if let Some(idx) = elem.name.local_name.rfind(':') {
                if &elem.name.local_name[idx.saturating_add(1)..] == clean_target {
                    return Some(elem);
                }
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
            query::TreeLookupMode::Sequence,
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

    /// Returns active [`InfosetDocument`] representation, incorporating active element stack.
    #[must_use]
    pub fn active_doc(&self) -> InfosetDocument {
        if let Some(ref _root) = self.doc.root {
            return self.doc.clone();
        }
        let Some(last) = self.stack.last() else {
            return InfosetDocument::new();
        };
        let mut curr = last.clone();
        for elem in self.stack.iter().rev().skip(1) {
            let mut parent = elem.clone();
            let _ = parent.try_add_child(InfosetNode::Element(curr));
            curr = parent;
        }
        let count = InfosetDocument::count_nodes_in_elem(&curr);
        InfosetDocument {
            root: Some(curr),
            total_nodes: count,
        }
    }

    /// Returns current Infoset path corresponding to active element stack on demand.
    ///
    /// Computing the path on demand eliminates per-element path step string allocations and pops
    /// during ordinary parsing when relative expressions are not evaluated.
    #[must_use]
    pub fn current_path(&self) -> InfosetPath {
        let mut path = InfosetPath::root();
        if self.stack.is_empty() {
            if let Some(ref root) = self.doc.root {
                let _ = path.try_push(&root.name.local_name);
            }
            return path;
        }
        for (i, elem) in self.stack.iter().enumerate() {
            let prev_count = if i > 0 {
                if let Some(parent) = self.stack.get(i.saturating_sub(1)) {
                    parent
                        .children
                        .iter()
                        .filter(|child| match child {
                            InfosetNode::Element(c) => c.name.local_name == elem.name.local_name,
                        })
                        .count()
                } else {
                    0
                }
            } else {
                0
            };
            let step = crate::types::PathStep {
                axis: crate::types::PathAxis::Child,
                target: crate::types::StepTarget::Unprefixed(elem.name.local_name.clone()),
                index_predicate: if prev_count > 0 {
                    Some(prev_count.saturating_add(1))
                } else {
                    None
                },
                predicate_expr: None,
            };
            let _ = path.try_push_step(step);
        }
        path
    }

    /// Returns the number of occurrences of a child element with `local_name` added to current active parent.
    #[must_use]
    pub fn count_child_occurrences(&self, local_name: &str) -> usize {
        let clean_target = if let Some(idx) = local_name.rfind(':') {
            &local_name[idx.saturating_add(1)..]
        } else {
            local_name
        };
        if let Some(parent) = self.stack.last() {
            parent
                .children
                .iter()
                .filter(|child| match child {
                    InfosetNode::Element(elem) => {
                        if elem.name.local_name == clean_target {
                            true
                        } else if let Some(idx) = elem.name.local_name.rfind(':') {
                            &elem.name.local_name[idx.saturating_add(1)..] == clean_target
                        } else {
                            false
                        }
                    }
                })
                .count()
        } else if let Some(ref root) = self.doc.root {
            if root.name.local_name == clean_target
                || (root.name.local_name.contains(':')
                    && root.name.local_name.split(':').next_back().unwrap_or(&root.name.local_name) == clean_target)
            {
                1
            } else {
                0
            }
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
            let name = match child {
                InfosetNode::Element(elem) => elem
                    .name
                    .local_name
                    .split(':')
                    .next_back()
                    .unwrap_or(&elem.name.local_name),
            };
            schema_names
                .iter()
                .position(|&sn| {
                    let clean_sn = sn.split(':').next_back().unwrap_or(sn);
                    clean_sn == name
                })
                .unwrap_or(usize::MAX)
        });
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
            InfosetEvent::StartDocument => Ok(()),
            InfosetEvent::EndDocument => Ok(()),
            InfosetEvent::StartElement { name, is_nil } => {
                let current_depth = self.stack.len().saturating_add(1);
                if !self.limits.check_nesting(current_depth) {
                    return Err(DFDLError::new(
                        DFDLErrorKind::ImplementationLimit,
                        "Infoset nesting depth limit exceeded",
                    ));
                }

                let state = if is_nil {
                    ElementState::Nil
                } else {
                    ElementState::NoValue
                };

                let elem = InfosetElement::simple(name, state).with_hidden(is_hidden);
                try_push(&mut self.stack, elem)
            }
            InfosetEvent::EndElement { name } => self.end_element(&name),
            InfosetEvent::SimpleValue { name, value } => {
                let elem =
                    InfosetElement::simple(name, ElementState::Value(value)).with_hidden(is_hidden);
                if let Some(parent) = self.stack.last_mut() {
                    parent.try_add_child(InfosetNode::Element(elem))
                } else {
                    self.doc.total_nodes = 1;
                    self.doc.root = Some(elem);
                    Ok(())
                }
            }
            InfosetEvent::EmptyValue { name } => {
                let elem = InfosetElement::simple(name, ElementState::Empty).with_hidden(is_hidden);
                if let Some(parent) = self.stack.last_mut() {
                    parent.try_add_child(InfosetNode::Element(elem))
                } else {
                    self.doc.total_nodes = 1;
                    self.doc.root = Some(elem);
                    Ok(())
                }
            }
            InfosetEvent::NilValue { name } => {
                let elem = InfosetElement::simple(name, ElementState::Nil).with_hidden(is_hidden);
                if let Some(parent) = self.stack.last_mut() {
                    parent.try_add_child(InfosetNode::Element(elem))
                } else {
                    self.doc.total_nodes = 1;
                    self.doc.root = Some(elem);
                    Ok(())
                }
            }
        }
    }

    /// Closes the currently active element matching `expected_name` without allocating an event or cloning the QName.
    pub fn end_element(&mut self, expected_name: &crate::types::QName) -> DFDLResult<()> {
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
        name: crate::types::QName,
        value: DfdlValue,
        is_hidden: bool,
        location: Option<(usize, usize)>,
    ) -> DFDLResult<()> {
        let mut elem =
            InfosetElement::simple(name, ElementState::Value(value)).with_hidden(is_hidden);
        elem.location = location;
        if let Some(parent) = self.stack.last_mut() {
            parent.try_add_child(InfosetNode::Element(elem))
        } else {
            self.doc.total_nodes = 1;
            self.doc.root = Some(elem);
            Ok(())
        }
    }

    /// Looks up a sibling element by local name in the current active parent's children.
    ///
    /// If exactly one child matches `target_name`, returns `Some(&InfosetElement)`.
    /// If zero or multiple children match (e.g. array occurrences), returns `None`
    /// to fall back to general path navigation.
    pub fn find_sibling_element<'a>(&'a self, target_name: &str) -> Option<&'a InfosetElement> {
        let clean_target = target_name.split(':').next_back().unwrap_or(target_name);
        if let Some(parent) = self.stack.last() {
            let mut found: Option<&'a InfosetElement> = None;
            let mut count: usize = 0;
            for node in &parent.children {
                let InfosetNode::Element(ref elem) = node;
                let clean_elem = elem
                    .name
                    .local_name
                    .split(':')
                    .next_back()
                    .unwrap_or(&elem.name.local_name);
                if clean_elem == clean_target {
                    if found.is_none() {
                        found = Some(elem);
                    }
                    count = count.saturating_add(1);
                }
            }
            if count == 1 {
                return found;
            }
        } else if let Some(ref root) = self.doc.root {
            let clean_root = root
                .name
                .local_name
                .split(':')
                .next_back()
                .unwrap_or(&root.name.local_name);
            if clean_root == clean_target {
                return Some(root);
            }
        }
        None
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


mod query;
mod serializer;

pub(crate) use query::{find_element_in_tree, find_elements_in_tree_impl};
pub use serializer::InfosetTreeSource;

#[cfg(test)]
mod tests;
