//! Recursive traversal, node-counting, and hidden-element stripping for `InfosetDocument`.
//!
//! # Architecture Role
//! Implements tree-wide structural operations on `InfosetDocument` within `infoset::tree`
//! (`no_std` + `alloc`). During parsing, elements instantiated via `dfdl:hiddenGroupRef` are
//! tagged with `is_hidden = true` and retained in the internal Infoset so DFDL/XPath
//! expressions can reference them. Before emitting the public DFDL Infoset, the stripping
//! helpers here remove hidden subtrees and keep `InfosetDocument::total_nodes` synchronized.
//!
//! # Key Invariants
//! - `count_nodes_in_elem` counts every reachable `InfosetElement` (visible or hidden) using
//!   saturating arithmetic so deep or huge trees cannot overflow `usize`.
//! - `has_hidden_elements` detects any `is_hidden == true` element in depth-first pre-order,
//!   enabling zero-work fast paths when no hidden groups are present.
//! - Stripping an element with `is_hidden == true` prunes its entire descendant subtree and
//!   preserves schema occurrence order among surviving siblings.
//!
//! # Normative References
//! - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (Element Information Item)
//! - [DFDL 1.0 §4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570054) (Document Information Item)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)

use super::{InfosetDocument, InfosetElement, InfosetNode};

impl InfosetDocument {
    /// Counts all `InfosetElement` nodes in the subtree rooted at `elem` (inclusive).
    ///
    /// Traverses all child nodes regardless of `is_hidden` status to maintain the
    /// `InfosetDocument::total_nodes` invariant during construction (`with_root`) and after
    /// hidden-group stripping. Uses `saturating_add` to avoid integer overflow on pathological
    /// trees.
    ///
    /// # Arguments
    /// - `elem`: Root `InfosetElement` of the subtree to count.
    ///
    /// # Returns
    /// Total number of element nodes in `elem`'s subtree (at least `1`, saturated at
    /// `usize::MAX`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
    /// - [DFDL 1.0 §4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570054)
    #[doc(hidden)]
    pub fn count_nodes_in_elem(elem: &InfosetElement) -> usize {
        // Count `elem` itself before accumulating descendant subtree counts.
        let mut count: usize = 1;
        for child in &elem.children {
            match child {
                InfosetNode::Element(ref sub) => {
                    // Saturate instead of wrapping/panicking if node counts approach `usize::MAX`.
                    count = count.saturating_add(Self::count_nodes_in_elem(sub));
                }
            }
        }
        count
    }

    /// Recursively checks whether `elem` or any of its descendants has `is_hidden == true`.
    ///
    /// Serves as a read-only preflight check for `strip_hidden_in_place` and `strip_hidden`
    /// so trees without hidden-group elements avoid in-place `retain_mut` traversal or node
    /// cloning. Short-circuits in depth-first pre-order on the first hidden element found.
    ///
    /// # Arguments
    /// - `elem`: Root `InfosetElement` of the subtree to inspect.
    ///
    /// # Returns
    /// `true` if `elem` or any descendant has `is_hidden == true`; `false` otherwise.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
    #[must_use]
    pub fn has_hidden_elements(elem: &InfosetElement) -> bool {
        // Short-circuit immediately when the current element itself is hidden.
        if elem.is_hidden {
            return true;
        }
        // Depth-first search over ordered children; stops at the first hidden descendant.
        elem.children.iter().any(|child| match child {
            InfosetNode::Element(ref sub) => Self::has_hidden_elements(sub),
        })
    }

    /// Strips all elements marked `is_hidden == true` from `self` in-place.
    ///
    /// Avoids allocation when the tree contains no hidden elements (via `has_hidden_elements`),
    /// and otherwise uses `Vec::retain_mut` via `strip_hidden_from_elem_in_place` to drop hidden
    /// subtrees without cloning retained elements. Recomputes `self.total_nodes` from the
    /// surviving tree (setting `root = None` and `total_nodes = 0` if the root itself is hidden).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570054)
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
    pub fn strip_hidden_in_place(&mut self) {
        // Fast path: if no node in the document is hidden, leave `self` untouched.
        if let Some(ref root) = self.root {
            if !Self::has_hidden_elements(root) {
                return;
            }
        }
        // Temporarily take `root` to inspect/mutate it and update `total_nodes` cleanly.
        if let Some(mut root) = self.root.take() {
            if root.is_hidden {
                // A hidden root removes the entire document subtree and resets `total_nodes`.
                self.root = None;
                self.total_nodes = 0;
            } else {
                // Prune hidden descendants in-place, then recount surviving nodes.
                Self::strip_hidden_from_elem_in_place(&mut root);
                let count = Self::count_nodes_in_elem(&root);
                self.root = Some(root);
                self.total_nodes = count;
            }
        }
    }

    /// Recursively prunes hidden child elements (`is_hidden == true`) from `elem` in-place.
    ///
    /// Uses `Vec::retain_mut` to discard hidden children—along with their entire descendant
    /// subtrees—while keeping surviving siblings in their original parse occurrence order.
    /// Assumes the caller has already verified `elem.is_hidden == false`.
    ///
    /// # Arguments
    /// - `elem`: Non-hidden parent `InfosetElement` whose `children` vector is mutated in-place.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
    fn strip_hidden_from_elem_in_place(elem: &mut InfosetElement) {
        // Retain non-hidden children in order, descending recursively into each kept child.
        elem.children.retain_mut(|child| match child {
            InfosetNode::Element(ref mut sub) => {
                if sub.is_hidden {
                    // Dropping the child also drops all of its descendants without traversal.
                    false
                } else {
                    Self::strip_hidden_from_elem_in_place(sub);
                    true
                }
            }
        });
    }

    /// Consumes `self`, strips all hidden elements in-place, and returns the public document.
    ///
    /// Convenience builder-style wrapper around `strip_hidden_in_place` for pipelines that own
    /// the `InfosetDocument` and want to project away `dfdl:hiddenGroupRef` elements without
    /// cloning.
    ///
    /// # Returns
    /// The updated `InfosetDocument` with all hidden subtrees removed and `total_nodes` updated.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570054)
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
    #[must_use]
    pub fn into_stripped_hidden(mut self) -> Self {
        // Mutate in-place to avoid allocating a separate document copy.
        self.strip_hidden_in_place();
        self
    }

    /// Produces a cloned public `InfosetDocument` by stripping all hidden elements.
    ///
    /// Non-mutating counterpart to `strip_hidden_in_place` that preserves `self` (for instance,
    /// when hidden-group elements remain needed for expression evaluation) while returning a
    /// clean public Infoset. Falls back to `self.clone()` when no hidden elements are present.
    ///
    /// # Returns
    /// A new `InfosetDocument` containing only non-hidden elements, with `total_nodes`
    /// synchronized to the surviving subtree count (`0` if empty or if `root` is hidden).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570054)
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
    #[must_use]
    pub fn strip_hidden(&self) -> Self {
        // Fast path: clone directly when the document contains no hidden-group nodes.
        if let Some(ref root) = self.root {
            if !Self::has_hidden_elements(root) {
                return self.clone();
            }
        }
        // Filter hidden subtrees into a fresh root and recount surviving nodes.
        let root = self.root.as_ref().and_then(Self::strip_hidden_from_elem);
        let count = root.as_ref().map_or(0, Self::count_nodes_in_elem);
        Self {
            root,
            total_nodes: count,
        }
    }

    /// Recursively clones `elem` while omitting any element with `is_hidden == true`.
    ///
    /// Helper for `strip_hidden` that preserves `elem`'s metadata (`name`, `state`,
    /// `is_hidden`, `nil_attribute`, `location`) and rebuilds `children` with only surviving
    /// public subtrees in occurrence order.
    ///
    /// # Arguments
    /// - `elem`: Source `InfosetElement` to project into a public subtree.
    ///
    /// # Returns
    /// `None` if `elem.is_hidden` is `true` (discarding `elem` and all descendants); otherwise
    /// `Some` containing a cloned `InfosetElement` with hidden descendants stripped.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
    fn strip_hidden_from_elem(elem: &InfosetElement) -> Option<InfosetElement> {
        // Prune the element and its entire subtree if it belongs to a hidden group.
        if elem.is_hidden {
            return None;
        }
        // Clone metadata fields first, then filter and project child elements recursively.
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
