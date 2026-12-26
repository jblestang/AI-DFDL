//! Event-driven [`InfosetBuilder`] and backtracking [`InfosetCheckpoint`] for constructing [`InfosetDocument`] trees.
//!
//! # Architecture Role
//! `InfosetBuilder` implements `InfosetEventSink` to bridge streaming DFDL parse events
//! (and zero-overhead direct scalar fast paths) with the owned `InfosetDocument` tree
//! representation. During parsing, it also serves as the live query target for XPath 2.0
//! path expressions (`find_element_*`, `find_elements_sequence`, `find_sibling_in_parent`)
//! without cloning or materializing unfinished parent containers.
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
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Relative/absolute path steps and node-sequence queries)

extern crate alloc;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLResult};
use crate::infoset::events::{InfosetEvent, InfosetEventSink};
use crate::infoset::state::ElementState;
use crate::infoset::DfdlValue;
use crate::limits::ResourceLimits;
use crate::types::{InfosetPath, QName};
use dfdl_types::util::try_push;

use super::query::{
    bare_local_name, find_element_in_tree, find_elements_in_tree_impl, TreeLookupMode,
};
use super::{InfosetDocument, InfosetElement, InfosetNode};

/// Extracts the bare local name from a raw, prefixed (`prefix:local`), or Clark-notation
/// (`{uri}local`) element name string.
///
/// # Arguments
/// * `name` - Element name slice in bare, prefixed, or Clark-notation form.
///
/// # Returns
/// Subslice of `name` containing only the local name portion, avoiding allocation.
#[inline]
fn local_part(name: &str) -> &str {
    // Delegate to the ASCII fast-path / QNameRef parser in `query.rs`.
    bare_local_name(name)
}

/// Owned Infoset builder acting as an [`InfosetEventSink`].
///
/// Incrementally constructs an `InfosetDocument` from streaming `InfosetEvent` calls or direct
/// leaf insertions while maintaining an active-element `stack` for O(1) parent appends,
/// speculative `checkpoint`/`rollback`, and zero-copy in-progress XPath queries.
#[derive(Debug, Clone)]
pub struct InfosetBuilder {
    /// Configured resource bounds (maximum infoset nodes and maximum element nesting depth).
    limits: ResourceLimits,
    /// Completed document container; `root` stays `None` until the root element is closed.
    doc: InfosetDocument,
    /// Stack of currently open elements ordered from the root at index `0` to the active parent.
    pub(super) stack: Vec<InfosetElement>,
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
    ///
    /// # Returns
    /// An empty `InfosetBuilder` configured with `ResourceLimits::default()`.
    #[inline]
    #[must_use]
    pub fn new() -> Self {
        Self::with_limits(ResourceLimits::default())
    }

    /// Creates a new [`InfosetBuilder`] with configured resource limits.
    ///
    /// # Arguments
    /// * `limits` - Resource bounds governing maximum nesting depth and total infoset nodes.
    ///
    /// # Returns
    /// An empty `InfosetBuilder` with `doc.root == None` and an empty element stack.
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
    ///
    /// # Returns
    /// A `Copy` `InfosetCheckpoint` recording stack depth, active parent's child count,
    /// root completion status, and cumulative node count.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117)
    #[inline]
    #[must_use]
    pub fn checkpoint(&self) -> InfosetCheckpoint {
        InfosetCheckpoint {
            stack_depth: self.stack.len(),
            // Only the innermost open element can receive speculative direct children after `cp`.
            parent_child_count: self.stack.last().map_or(0, |p| p.children.len()),
            has_root: self.doc.root.is_some(),
            total_nodes: self.doc.total_nodes,
        }
    }

    /// Restores builder state to a previous checkpoint.
    ///
    /// Truncates any elements opened or appended since `cp` was captured while retaining
    /// existing heap allocations on `stack` and parent `children` vectors for reuse.
    ///
    /// # Arguments
    /// * `cp` - Checkpoint previously obtained from `InfosetBuilder::checkpoint` on this builder.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117)
    #[inline]
    pub fn rollback(&mut self, cp: InfosetCheckpoint) {
        // Discard any deeper open elements pushed after the checkpoint.
        self.stack.truncate(cp.stack_depth);
        // Discard speculative children appended to the active parent after the checkpoint.
        if let Some(parent) = self.stack.last_mut() {
            parent.children.truncate(cp.parent_child_count);
        }
        // Clear `doc.root` if the speculative branch created and closed a root element.
        if !cp.has_root {
            self.doc.root = None;
        }
        // Restore exact node-count accounting for ResourceLimits checks.
        self.doc.total_nodes = cp.total_nodes;
    }

    /// Returns a reference to the constructed [`InfosetDocument`].
    ///
    /// Note that `root` is `None` while the root element is still open on `stack`; callers that
    /// need a snapshot mid-parse should use `try_active_doc`.
    ///
    /// # Returns
    /// Immutable reference to the internal `InfosetDocument`.
    #[inline]
    #[must_use]
    pub const fn document(&self) -> &InfosetDocument {
        &self.doc
    }

    /// Looks up an already-parsed sibling element directly in the immediate parent container.
    ///
    /// This enables O(1) zero-allocation lookup for relative path expressions like `../fieldName`.
    /// Scans children in reverse insertion order so the most recently parsed matching sibling
    /// is returned first.
    ///
    /// # Arguments
    /// * `name` - Target element name (bare local, `prefix:local`, or Clark `{uri}local`).
    ///
    /// # Returns
    /// `Some(&InfosetElement)` for the latest matching child in the active parent, or `None` if
    /// `stack` is empty or no child matches.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[must_use]
    pub fn find_sibling_in_parent(&self, name: &str) -> Option<&InfosetElement> {
        let clean_target = local_part(name);
        // If no complex parent is open on the stack, there are no sibling children to inspect.
        let parent = self.stack.last()?;
        // Reverse scan hits the most recent sibling/array occurrence first.
        for child in parent.children.iter().rev() {
            let InfosetNode::Element(ref elem) = child;
            // Compare normalized local names while also accepting exact raw matches.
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
    ///
    /// Used by XPath node-sequence functions (such as `fn:count` and `fn:exists`). Passes
    /// `Some(&self.stack)` so open ancestors and their current active child are visible
    /// without cloning or folding the tree.
    ///
    /// # Arguments
    /// * `path` - Parsed `InfosetPath` expression to evaluate against the active root.
    /// * `policy` - Schema `UnqualifiedPathStepPolicy` controlling unprefixed step matching.
    /// * `in_scope_namespaces` - `(prefix, uri)` bindings active at the expression call site.
    ///
    /// # Returns
    /// `Ok(Vec<&InfosetElement>)` containing every matched element in document order (empty
    /// if the tree has no root yet or no nodes match).
    ///
    /// # Errors
    /// Propagates `DFDLError` from intermediate-step ambiguity, invalid path predicates, or
    /// allocation failure.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    pub fn find_elements_sequence<'a>(
        &'a self,
        path: &InfosetPath,
        policy: crate::types::UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> DFDLResult<Vec<&'a InfosetElement>> {
        // Use the finalized root if closed; otherwise start from the open root at `stack[0]`.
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
    ///
    /// # Arguments
    /// * `path` - Target `InfosetPath` to resolve.
    /// * `occurs_index` - 1-based array occurrence index for self/array disambiguation (`0` if unspecified).
    /// * `is_self_ref` - When `true` and `occurs_index >= 1`, allows selecting the active instance
    ///   of a multi-occurrence path without raising an ambiguity Schema Definition Error.
    /// * `policy` - `UnqualifiedPathStepPolicy` governing namespace matching on unprefixed steps.
    /// * `in_scope_namespaces` - `(prefix, uri)` bindings active on the evaluating schema component.
    ///
    /// # Returns
    /// `Ok(Some(&InfosetElement))` if uniquely resolved, or `Ok(None)` if absent.
    ///
    /// # Errors
    /// Returns `Err(DFDLError)` on ambiguous multi-element matches without an index predicate,
    /// non-integer predicates, or out-of-range array indices.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
    pub fn find_element_with_policy_checked<'a>(
        &'a self,
        path: &InfosetPath,
        occurs_index: usize,
        is_self_ref: bool,
        policy: crate::types::UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> DFDLResult<Option<&'a InfosetElement>> {
        // Virtualize open stack links via `open_stack = Some(&self.stack)` without cloning.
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
    ///
    /// Convenience wrapper over `find_element_with_policy_checked` using `occurs_index = 0`,
    /// `is_self_ref = false`, default `UnqualifiedPathStepPolicy`, and no namespace bindings.
    ///
    /// # Arguments
    /// * `path` - Target `InfosetPath` to navigate from the active root.
    ///
    /// # Returns
    /// `Some(&InfosetElement)` if resolved without error, or `None` if absent or errored.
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
    ///
    /// Convenience wrapper over `find_element_with_policy_checked` forwarding a 1-based
    /// `occurs_index` (`0` for unspecified) with default policy and empty namespace map.
    ///
    /// # Arguments
    /// * `path` - Target `InfosetPath` to navigate from the active root.
    /// * `occurs_index` - 1-based occurrence index used on the final step (`0` if unindexed).
    ///
    /// # Returns
    /// `Some(&InfosetElement)` if resolved without error, or `None` if absent or errored.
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
    ///
    /// Unlike `document()`, this clones open elements from `stack` and folds them bottom-up
    /// into a complete tree snapshot suitable for inspection or diagnostics mid-parse.
    ///
    /// # Returns
    /// Cloned `InfosetDocument` with `total_nodes` recomputed across folded stack elements, or
    /// an empty `InfosetDocument` if nothing has been parsed yet.
    ///
    /// # Errors
    /// Returns `Err(DFDLError)` if `try_add_child` fails due to allocation exhaustion.
    pub fn try_active_doc(&self) -> DFDLResult<InfosetDocument> {
        // Fast path: root has already closed, so `self.doc` holds the complete tree.
        if let Some(ref _root) = self.doc.root {
            return Ok(self.doc.clone());
        }
        // Empty builder (neither root nor open stack elements).
        let Some(last) = self.stack.last() else {
            return Ok(InfosetDocument::new());
        };
        // Fold open elements from innermost container outward up to `stack[0]`.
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
    ///
    /// Uses `StepTarget::QName(elem.name.clone())` (0 heap allocations) whenever `elem.name.local_name`
    /// is already normalized without a prefix, falling back to `Clark`/`Unprefixed` only when a
    /// raw prefix sits inside `local_name`.
    fn path_step_for_elem(
        elem: &InfosetElement,
        index_predicate: Option<usize>,
    ) -> crate::types::PathStep {
        let clean_local = local_part(&elem.name.local_name);
        let target = if clean_local.len() == elem.name.local_name.len() {
            crate::types::StepTarget::QName(elem.name.clone())
        } else if let Some(ref ns) = elem.name.namespace {
            // Encode namespace URI in Clark notation when `local_name` still holds a prefix.
            crate::types::StepTarget::Clark {
                raw: alloc::format!("{{{}}}{}", ns.as_str(), clean_local),
                uri: alloc::string::String::from(ns.as_str()),
                local: alloc::string::String::from(clean_local),
            }
        } else {
            crate::types::StepTarget::Unprefixed(alloc::string::String::from(clean_local))
        };
        crate::types::PathStep {
            axis: crate::types::PathAxis::Child,
            target,
            index_predicate,
            predicate_expr: None,
            predicate_ast: None,
        }
    }

    /// Fallibly computes the [`InfosetPath`] to the currently open element on `stack`.
    ///
    /// For each open element at depth `i >= 1`, counts prior closed siblings in `stack[i - 1]`
    /// with the same `(local_name, namespace)` and attaches a 1-based `index_predicate` of
    /// `prev_count + 1` whenever prior occurrences exist (`prev_count > 0`).
    ///
    /// # Returns
    /// Absolute `InfosetPath` from the root to the innermost open element (or just the closed
    /// root if `stack` is empty and `doc.root` is `Some`, or root-only path `/` if empty).
    ///
    /// # Errors
    /// Returns `Err(DFDLError)` if pushing path steps exceeds allocation capacity.
    pub fn try_current_path(&self) -> DFDLResult<InfosetPath> {
        let mut path = InfosetPath::with_capacity(self.stack.len().saturating_add(1), true);
        // When no elements are open, emit the closed root step (if present) and return.
        if self.stack.is_empty() {
            if let Some(ref root) = self.doc.root {
                path.try_push_step(Self::path_step_for_elem(root, None))?;
            }
            return Ok(path);
        }
        // Walk open stack from root (`i == 0`) down to the currently open container.
        for (i, elem) in self.stack.iter().enumerate() {
            // Count already-closed siblings in the immediate parent to compute 1-based index.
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
                    // Closed siblings are `[1..=prev_count]`, so this open element is `prev_count + 1`.
                    Some(prev_count.saturating_add(1))
                } else {
                    None
                },
            ))?;
        }
        Ok(path)
    }

    /// Returns `true` when a root element has been populated and closed (`stack` is empty).
    ///
    /// Distinguishes a finished document from both an empty builder (`doc.root == None`) and
    /// an active mid-parse state (`!stack.is_empty()`).
    #[inline]
    #[must_use]
    pub const fn is_root_closed(&self) -> bool {
        self.doc.root.is_some() && self.stack.is_empty()
    }

    /// Fallibly returns the current [`InfosetPath`] for an element context, appending `elem_name`
    /// when the element is not yet on `stack` and the root has not already closed.
    ///
    /// Used primarily for diagnostic context paths during parsing or validation: if the last
    /// child of the active parent matches `elem_name`, uses its actual `QName` and 1-based
    /// occurrence index (when `occ_count > 1`); otherwise appends an unprefixed step for
    /// `local_part(elem_name)`.
    ///
    /// # Arguments
    /// * `elem_name` - Optional element name (bare, prefixed, or Clark) of the leaf/pending element.
    ///
    /// # Returns
    /// Absolute `InfosetPath` reflecting the active container and optional child element step.
    ///
    /// # Errors
    /// Returns `Err(DFDLError)` if building or pushing a `PathStep` fails allocation limits.
    pub fn try_current_path_for_element(&self, elem_name: Option<&str>) -> DFDLResult<InfosetPath> {
        let mut path = self.try_current_path()?;
        // Never append a phantom child after the root element has already closed.
        if !self.is_root_closed() {
            if let Some(name) = elem_name {
                let clean_name = local_part(name);
                // Check if `elem_name` refers to the most recently inserted child in this container.
                let matched_last = self
                    .last_child_element()
                    .filter(|e| local_part(&e.name.local_name) == clean_name);
                let step = if let Some(last_elem) = matched_last {
                    let last_clean = local_part(&last_elem.name.local_name);
                    // Count total matching occurrences in the active parent to get its 1-based index.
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
                    // Element is not yet materialized on the parent; construct a provisional unprefixed step.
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

    /// Enforces `ResourceLimits::max_infoset_nodes` before inserting one more element node.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` when `doc.total_nodes + 1` exceeds the limit.
    #[inline]
    fn check_next_node_count(&self) -> DFDLResult<()> {
        // Use saturating_add so usize::MAX cannot wrap around past the limit check.
        if !self
            .limits
            .check_infoset_nodes(self.doc.total_nodes.saturating_add(1))
        {
            return Err(DFDLError::limit(
                crate::LimitKind::InfosetNodes,
                "Infoset node count limit exceeded",
            ));
        }
        Ok(())
    }

    /// Appends a leaf element (`SimpleValue`, `EmptyValue`, or `NilValue`) to the active parent
    /// on `stack`, or sets it as `doc.root` when `stack` is empty.
    ///
    /// # Arguments
    /// * `elem` - Constructed leaf `InfosetElement` to attach.
    ///
    /// # Errors
    /// Returns `Err(DFDLError)` if `try_add_child` fails due to allocation failure.
    #[inline]
    fn append_leaf_element(&mut self, elem: InfosetElement) -> DFDLResult<()> {
        if let Some(parent) = self.stack.last_mut() {
            // Normal case: attach leaf to the innermost open complex element and bump node count.
            parent.try_add_child(InfosetNode::Element(elem))?;
            self.doc.total_nodes = self.doc.total_nodes.saturating_add(1);
        } else {
            // Scalar-root document: set `doc.root` directly with a node count of 1.
            self.doc.total_nodes = 1;
            self.doc.root = Some(elem);
        }
        Ok(())
    }

    /// Returns the number of occurrences of a child element with `local_name` added to current active parent.
    ///
    /// Strips prefixes/Clark URIs from both `local_name` and child names before comparing. If
    /// `stack` is empty and `doc.root` is populated, returns `1` when the root's local name
    /// matches or `0` otherwise.
    ///
    /// # Arguments
    /// * `local_name` - Element name (bare, prefixed, or Clark) to count.
    ///
    /// # Returns
    /// Occurrence count (`usize`) within the active container.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198)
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
            // No parent is open on stack; check whether the root element itself matches.
            usize::from(local_part(&root.name.local_name) == clean_target)
        } else {
            0
        }
    }

    /// Returns the number of child elements matching `name` (by QName namespace + local name)
    /// and hidden-group visibility `is_hidden` in the active parent (§14.5, §16, §18.5.2).
    ///
    /// Prevents hidden-group elements or identically named elements in a different XML namespace
    /// from skewing `dfdl:occursCount` / array bounds checks.
    ///
    /// # Arguments
    /// * `name` - Target `QName` whose `namespace` and bare `local_name` must match.
    /// * `is_hidden` - Required hidden-group visibility flag (`true` inside `dfdl:hiddenGroupRef`).
    ///
    /// # Returns
    /// Number of matching direct children in `stack.last()` (or `1`/`0` against `doc.root` if
    /// `stack` is empty).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
    #[must_use]
    pub fn count_child_occurrences_qname(&self, name: &QName, is_hidden: bool) -> usize {
        let target_local = local_part(&name.local_name);
        // Require exact visibility, namespace URI, and normalized local name equality.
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
    ///
    /// Typically captured before parsing an unordered sequence or `xs:all` group so that
    /// `reorder_children_from` / `reorder_children_qname_from` only sorts the newly appended
    /// child slice.
    ///
    /// # Returns
    /// Child count of `stack.last()`, `doc.root` if `stack` is empty, or `0` if unpopulated.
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
    ///
    /// Matches children solely by bare local name (ignoring namespaces) and delegates to
    /// `reorder_children_with_ns`.
    ///
    /// # Arguments
    /// * `start_index` - 0-based index into the active parent's `children` slice where the
    ///   unordered group begins.
    /// * `schema_names` - Ordered schema declaration names defining the canonical Infoset order.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187)
    pub fn reorder_children_from(&mut self, start_index: usize, schema_names: &[&str]) {
        let qnames: Vec<(Option<&str>, &str)> = schema_names.iter().map(|&n| (None, n)).collect();
        self.reorder_children_with_ns(start_index, &qnames, false);
    }

    /// Stably reorders children in the currently active parent added from `start_index`
    /// onwards according to the given `(namespace, local_name)` schema member keys (§14.3).
    ///
    /// Preserves the relative order of multiple occurrences of the same schema member and keeps
    /// any unmatched elements at the end in their parsed order.
    ///
    /// # Arguments
    /// * `start_index` - 0-based index into the active parent's `children` slice where the
    ///   unordered group begins.
    /// * `schema_names` - Ordered `(Option<&str>, &str)` `(namespace_uri, local_name)` pairs
    ///   representing canonical schema declaration order.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187)
    pub fn reorder_children_qname_from(
        &mut self,
        start_index: usize,
        schema_names: &[(Option<&str>, &str)],
    ) {
        self.reorder_children_with_ns(start_index, schema_names, true);
    }

    /// Shared stable-sort implementation for `reorder_children_from` and
    /// `reorder_children_qname_from`.
    ///
    /// # Arguments
    /// * `start_index` - 0-based start offset in the active container's `children`.
    /// * `schema_names` - Target `(namespace_uri, local_name)` declaration order.
    /// * `match_namespace` - Whether namespace URIs must match in addition to bare local names.
    fn reorder_children_with_ns(
        &mut self,
        start_index: usize,
        schema_names: &[(Option<&str>, &str)],
        match_namespace: bool,
    ) {
        // Select the active container's child vector; no-op if the builder is empty.
        let children = if let Some(parent) = self.stack.last_mut() {
            &mut parent.children
        } else if let Some(ref mut root) = self.doc.root {
            &mut root.children
        } else {
            return;
        };

        // Ignore out-of-bounds `start_index` safely without panicking.
        let Some(slice) = children.get_mut(start_index..) else {
            return;
        };
        // `sort_by_key` is a stable sort in `alloc`, preserving array occurrence ordering.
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
                // Unrecognized elements trail after all declared schema members.
                .unwrap_or(usize::MAX)
        });
    }

    /// Returns the currently allocated nesting stack capacity on this builder.
    ///
    /// Useful for verifying heap buffer reuse across `reset` and `take_document` calls.
    ///
    /// # Returns
    /// Number of `InfosetElement` slots `stack` can hold without reallocating.
    #[inline]
    #[must_use]
    pub const fn stack_capacity(&self) -> usize {
        self.stack.capacity()
    }

    /// Strips all hidden (`dfdl:hiddenGroupRef`) element subtrees from the completed document
    /// in place so direct `parse_document_into` callers never observe hidden nodes (`AUD-18`).
    #[inline]
    pub fn strip_hidden_in_place(&mut self) {
        self.doc.strip_hidden_in_place();
    }

    /// Clears document and stack state so this builder can be reused across parses without
    /// releasing its stack allocation.
    ///
    /// Resets `doc.root` to `None`, `doc.total_nodes` to `0`, and empties `stack` while keeping
    /// `stack.capacity()` intact.
    #[inline]
    pub fn reset(&mut self) {
        self.doc.root = None;
        self.doc.total_nodes = 0;
        self.stack.clear();
    }

    /// Extracts the completed [`InfosetDocument`] and resets this builder while retaining
    /// its internal stack allocation for subsequent parses.
    ///
    /// If the root element is still open on `stack`, clones `stack[0]` as the root and
    /// computes `total_nodes` via `InfosetDocument::count_nodes_in_elem`; if empty, returns
    /// an empty `InfosetDocument`.
    ///
    /// # Returns
    /// Extracted `InfosetDocument` leaving this builder reset for reuse.
    ///
    /// # Errors
    /// Currently infallible, returning `DFDLResult` for API symmetry with fallible builders.
    pub fn take_document(&mut self) -> DFDLResult<InfosetDocument> {
        let doc = if self.doc.root.is_some() {
            // Fast path: move the finalized root and reset `total_nodes` in place.
            InfosetDocument {
                root: self.doc.root.take(),
                total_nodes: core::mem::replace(&mut self.doc.total_nodes, 0),
            }
        } else if let Some(first) = self.stack.first() {
            // Fallback for unclosed/partial parses: materialize from the bottom of `stack`.
            self.doc.total_nodes = 0;
            InfosetDocument {
                root: Some(first.clone()),
                total_nodes: InfosetDocument::count_nodes_in_elem(first),
            }
        } else {
            self.doc.total_nodes = 0;
            InfosetDocument::new()
        };
        // Clear elements while preserving `self.stack` heap capacity.
        self.stack.clear();
        Ok(doc)
    }

    /// Consumes the builder and returns the completed [`InfosetDocument`].
    ///
    /// If the root element was properly closed, returns `self.doc` directly without cloning.
    /// If `stack` still contains an unclosed root, returns a cloned snapshot of `stack[0]`
    /// with recomputed node count; otherwise returns an empty `InfosetDocument`.
    ///
    /// # Returns
    /// Final `InfosetDocument` constructed from the processed events.
    ///
    /// # Errors
    /// Currently infallible, returning `DFDLResult` for API symmetry.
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
    ///
    /// Dispatches document boundaries (no-ops), complex/nilled container open (`StartElement`),
    /// container close (`EndElement`), and scalar leaf events (`SimpleValue`, `EmptyValue`,
    /// `NilValue`) while enforcing nesting depth and total node `ResourceLimits`.
    ///
    /// # Arguments
    /// * `event` - Streaming `InfosetEvent` produced by the parser.
    /// * `is_hidden` - `true` when parsing inside a `dfdl:hiddenGroupRef` so the resulting
    ///   element is omitted from visible serialization while remaining queryable by XPath.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` when nesting depth or node limits are
    /// exceeded, `DFDLErrorKind::Parse` on unbalanced/mismatched `EndElement`, or allocation
    /// errors from `try_push` / `try_add_child`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
    pub fn push_event_with_hidden(
        &mut self,
        event: InfosetEvent,
        is_hidden: bool,
    ) -> DFDLResult<()> {
        match event {
            // Document-level markers are structural no-ops; root open/close manages `doc.root`.
            InfosetEvent::StartDocument | InfosetEvent::EndDocument => Ok(()),
            InfosetEvent::StartElement { name, is_nil } => {
                // Reject opening a second root element once a root has already been closed (`AUD-H15`).
                if self.stack.is_empty() && self.doc.root.is_some() {
                    return Err(DFDLError::parse_static(
                        crate::ParseKind::NilMismatch,
                        "Unexpected second root element in InfosetDocument",
                    ));
                }
                // Enforce 1-based nesting depth limit before pushing the new open container.
                let current_depth = self.stack.len().saturating_add(1);
                if !self.limits.check_nesting(current_depth) {
                    return Err(DFDLError::limit(
                        crate::LimitKind::NestingDepth,
                        "Infoset nesting depth limit exceeded",
                    ));
                }
                self.check_next_node_count()?;

                // Nilled complex elements carry `ElementState::Nil`; non-nil containers start `NoValue`.
                let state = if is_nil {
                    ElementState::Nil
                } else {
                    ElementState::NoValue
                };

                // Pre-reserve initial stack capacity on first push to minimize early reallocs.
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

    /// Closes the currently active element matching `expected_name` without allocating an event or cloning the QName.
    ///
    /// Checks the top element of `stack` against `expected_name` before popping so mismatched
    /// calls never leak `doc.total_nodes`, then attaches the closed element to its enclosing
    /// parent on `stack` (or stores it in `doc.root` when closing the root).
    ///
    /// # Arguments
    /// * `expected_name` - `QName` of the element being closed, checked for structural balance.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::Parse` if `stack` is empty or if the top element's `QName`
    /// does not match `expected_name`, or propagates `try_add_child` allocation errors.
    pub fn end_element(&mut self, expected_name: &QName) -> DFDLResult<()> {
        // Validate top element QName before popping so errors preserve `stack` and `total_nodes` (`AUD-H15`).
        let top = self.stack.last().ok_or_else(|| {
            DFDLError::parse(
                crate::ParseKind::InputSourceError,
                "Unexpected EndElement event",
            )
        })?;
        if &top.name != expected_name {
            return Err(DFDLError::parse(
                crate::ParseKind::InputSourceError,
                "Mismatched EndElement event QName",
            ));
        }

        let elem = self.stack.pop().ok_or_else(|| {
            DFDLError::parse(
                crate::ParseKind::InputSourceError,
                "Unexpected EndElement event",
            )
        })?;

        if let Some(parent) = self.stack.last_mut() {
            // Attach closed complex element to its enclosing parent container.
            parent.try_add_child(InfosetNode::Element(elem))?;
        } else {
            // Root element just closed: store `doc.root` without `debug_assert_eq!` (`AUD-H15`).
            self.doc.root = Some(elem);
        }
        Ok(())
    }

    /// Sets the bit location `(start_bit, bit_length)` of the most recently inserted child element.
    ///
    /// Both `start_bit` and `bit_length` are measured in **bits** (0-based bit offset from the
    /// start of the input stream). Updates the last child of `stack.last_mut()` if open, or
    /// `doc.root` if `stack` is empty; no-ops if no element has been inserted yet.
    ///
    /// # Arguments
    /// * `start_bit` - 0-based bit offset where the element's representation begins.
    /// * `bit_length` - Extent of the element's representation in bits.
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
    ///
    /// Hot-path equivalent of `push_event_with_hidden(InfosetEvent::SimpleValue { .. }, is_hidden)`
    /// followed by `set_last_element_location`.
    ///
    /// # Arguments
    /// * `name` - Element `QName`.
    /// * `value` - Typed scalar `DfdlValue` payload.
    /// * `is_hidden` - Whether the element belongs to a hidden group (`DFDL 1.0 §14.5`).
    /// * `location` - Optional `(start_bit, bit_length)` span in bits (`0`-based offset).
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if adding the node exceeds
    /// `ResourceLimits::max_infoset_nodes`, or allocation errors from `append_leaf_element`.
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
    ///
    /// Caps the reservation request at `min(additional, limits.max_infoset_nodes, 4096)` so
    /// untrusted parsed occurrence counts (e.g., `occursCountKind="expression"`) cannot trigger
    /// an oversized upfront allocation. Best-effort: ignores reservation failure and no-ops if
    /// `stack` is empty.
    ///
    /// # Arguments
    /// * `additional` - Estimated number of additional direct children about to be parsed.
    #[inline]
    pub fn reserve_current_children(&mut self, additional: usize) {
        if let Some(parent) = self.stack.last_mut() {
            // Clamp speculative pre-allocation to prevent DoS from huge untrusted `occursCount`.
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
    ///
    /// # Returns
    /// `Some(&InfosetElement)` for the last child of `stack.last()`, `doc.root.as_ref()` when
    /// `stack` is empty, or `None` if no children/root exist yet.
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
    ///
    /// # Arguments
    /// * `event` - Streaming `InfosetEvent` to apply to this builder.
    ///
    /// # Errors
    /// Propagates any error returned by `InfosetBuilder::push_event_with_hidden`.
    fn push_event(&mut self, event: InfosetEvent) -> DFDLResult<()> {
        self.push_event_with_hidden(event, false)
    }
}
