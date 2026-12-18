//! Owned in-memory DFDL Infoset tree representation (`no_std` + `alloc`).
//!
//! This module defines the core owned DOM types—[`InfosetDocument`], [`InfosetElement`],
//! and [`InfosetNode`]—and wires together the tree subsystem:
//! - `builder`: streaming [`InfosetBuilder`] (`InfosetEventSink`) and [`InfosetCheckpoint`] backtracking.
//! - `query`: DFDL/XPath path navigation over committed documents and in-progress parser stacks.
//! - `serializer`: [`InfosetTreeSource`] emission back to event consumers or XML/JSON writers.
//! - `walk`: recursive node counting and hidden-group (`dfdl:hiddenGroupRef`) stripping.
//!
//! # Key Invariants
//! - `InfosetDocument::total_nodes` equals the recursive element count under `root` (including
//!   elements marked `is_hidden` until stripped).
//! - Child order in `InfosetElement::children` preserves parse/schema occurrence order.
//! - `PartialEq` for `InfosetElement` compares Infoset semantics (`name`, `state`, `children`,
//!   `is_hidden`, `nil_attribute`) and ignores physical stream `location` offsets.
//! - Tree growth uses fallible allocation (`try_push`) to avoid panics under tight memory limits.
//!
//! # Normative References
//! - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (The DFDL Infoset)
//! - [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050) (Information Items)
//! - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (Element Information Item)
//! - [DFDL 1.0 §4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570054) (Document Information Item)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)

extern crate alloc;
use alloc::vec::Vec;

use crate::error::DFDLResult;
use crate::infoset::state::ElementState;
use crate::types::QName;
use crate::util::try_push;

/// Individual child node inside an owned DFDL Infoset tree.
///
/// Wraps [`InfosetElement`] in a homogeneous tree node enum stored by parent complex elements
/// (`Vec<InfosetNode>`), preserving schema-defined occurrence order.
///
/// # Normative References
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
#[derive(Debug, Clone, PartialEq)]
pub enum InfosetNode {
    /// Element Information Item node (either simple scalar or complex container).
    Element(InfosetElement),
}

/// Element Information Item in an owned DFDL Infoset tree.
///
/// Represents either a simple element carrying a scalar [`ElementState`] (`Value`, `Empty`,
/// `Nil`, or `Absent`) or a complex element container (`ElementState::NoValue`) with ordered
/// child [`InfosetNode`] items.
///
/// Note that [`PartialEq`] intentionally omits `location` so structurally equivalent trees
/// compare equal regardless of input bit-stream positioning.
///
/// # Normative References
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
/// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
#[derive(Debug, Clone)]
pub struct InfosetElement {
    /// Qualified Name (local name, optional namespace URI, optional prefix) of the element.
    pub name: QName,
    /// Semantic value state (`Value`, `Empty`, `Nil`, `NoValue`, or `Absent`).
    pub state: ElementState,
    /// Ordered child nodes when this element is a complex container; empty for simple elements.
    pub children: Vec<InfosetNode>,
    /// `true` if this element originated inside a DFDL hidden group (`dfdl:hiddenGroupRef`).
    ///
    /// Hidden elements are retained during parsing for expression evaluation and stripped prior
    /// to external Infoset output. See [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192).
    pub is_hidden: bool,
    /// Explicit `xsi:nil` attribute state (`Some(true)` for nilled, `Some(false)`, or `None` if absent).
    ///
    /// See [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179).
    pub nil_attribute: Option<bool>,
    /// Optional 0-based bit-stream span `(start_bit, bit_length)` in the binary input stream.
    ///
    /// Stored as diagnostic/provenance metadata (`Option<(usize, usize)>`) and excluded from
    /// semantic [`PartialEq`] comparisons.
    pub location: Option<(usize, usize)>,
}

impl PartialEq for InfosetElement {
    /// Compares two [`InfosetElement`] instances by Infoset semantics, ignoring `location`.
    ///
    /// Two elements are equal when their qualified name, value state, ordered children,
    /// hidden-group flag, and `xsi:nil` attribute all match, even if parsed from different
    /// bit offsets.
    fn eq(&self, other: &Self) -> bool {
        // Intentionally exclude `self.location` so binary offset metadata does not affect
        // structural Infoset equality across parse/unparse or programmatic fixtures.
        self.name == other.name
            && self.state == other.state
            && self.children == other.children
            && self.is_hidden == other.is_hidden
            && self.nil_attribute == other.nil_attribute
    }
}

impl InfosetElement {
    /// Constructs a new simple element with the given qualified name and scalar value state.
    ///
    /// Initializes `children` empty, `is_hidden` to `false`, `nil_attribute` to `None`,
    /// and `location` to `None`.
    ///
    /// # Arguments
    /// - `name`: Element [`QName`].
    /// - `state`: Scalar [`ElementState`] (typically `Value`, `Empty`, `Nil`, or `Absent`).
    ///
    /// # Returns
    /// A newly constructed [`InfosetElement`] with no children.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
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

    /// Constructs a new empty complex element container.
    ///
    /// Initializes `state` to [`ElementState::NoValue`] (complex elements carry child items
    /// rather than a scalar value) with an empty `children` vector and default metadata flags.
    ///
    /// # Arguments
    /// - `name`: Element [`QName`].
    ///
    /// # Returns
    /// A newly constructed complex [`InfosetElement`].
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

    /// Sets the hidden-group visibility flag on this element using a builder-style API.
    ///
    /// # Arguments
    /// - `is_hidden`: `true` if the element belongs to a hidden group (`dfdl:hiddenGroupRef`).
    ///
    /// # Returns
    /// The updated [`InfosetElement`].
    ///
    /// # Normative References
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
    #[inline]
    #[must_use]
    pub const fn with_hidden(mut self, is_hidden: bool) -> Self {
        self.is_hidden = is_hidden;
        self
    }

    /// Sets the explicit `xsi:nil` attribute state on this element using a builder-style API.
    ///
    /// # Arguments
    /// - `nil`: `Some(true)` if `xsi:nil="true"` is present, `Some(false)` if explicitly false,
    ///   or `None` if no `xsi:nil` attribute is attached.
    ///
    /// # Returns
    /// The updated [`InfosetElement`].
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179)
    #[inline]
    #[must_use]
    pub const fn with_nil_attribute(mut self, nil: Option<bool>) -> Self {
        self.nil_attribute = nil;
        self
    }

    /// Appends a child [`InfosetNode`] to this complex element using fallible allocation.
    ///
    /// Pre-reserves capacity for 4 children on the first insertion to avoid repeated
    /// 1 -> 2 -> 4 reallocations in common small complex containers.
    ///
    /// # Arguments
    /// - `child`: Child [`InfosetNode`] to append at the end of `self.children`.
    ///
    /// # Errors
    /// Returns a [`crate::error::DFDLError`] if memory allocation fails when growing `children`.
    pub fn try_add_child(&mut self, child: InfosetNode) -> DFDLResult<()> {
        // Optimistically reserve 4 slots on first push; ignore hint failure so `try_push`
        // still attempts a minimal single-element allocation before reporting OOM.
        if self.children.capacity() == 0 {
            let _ = self.children.try_reserve(4);
        }
        // Perform fallible append preserving `no_std` OOM safety.
        try_push(&mut self.children, child)
    }
}

/// Root Document Information Item owning the top-level DFDL Infoset tree.
///
/// Holds an optional root [`InfosetElement`] (`None` when unpopulated or after stripping a hidden
/// root) along with the total cached count of element nodes in the tree.
///
/// # Normative References
/// - [DFDL 1.0 §4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570054)
#[derive(Debug, Clone, PartialEq)]
pub struct InfosetDocument {
    /// Distinguished root Element Information Item of the document, or `None` if empty.
    pub root: Option<InfosetElement>,
    /// Total count of [`InfosetElement`] nodes reachable from `root` (0 when `root` is `None`).
    pub total_nodes: usize,
}

impl Default for InfosetDocument {
    /// Creates an empty [`InfosetDocument`] equivalent to [`InfosetDocument::new`].
    fn default() -> Self {
        Self::new()
    }
}

impl InfosetDocument {
    /// Constructs a new empty [`InfosetDocument`] with `root: None` and `total_nodes: 0`.
    ///
    /// # Returns
    /// An empty [`InfosetDocument`].
    #[inline]
    #[must_use]
    pub const fn new() -> Self {
        Self {
            root: None,
            total_nodes: 0,
        }
    }

    /// Wraps an owned root [`InfosetElement`] into an [`InfosetDocument`] and computes `total_nodes`.
    ///
    /// # Arguments
    /// - `root`: Top-level Element Information Item for the document.
    ///
    /// # Returns
    /// An [`InfosetDocument`] with `root: Some(root)` and `total_nodes` set to the recursive
    /// node count of `root`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570054)
    #[inline]
    pub fn with_root(root: InfosetElement) -> Self {
        // Compute exact initial subtree cardinality once so `total_nodes` stays consistent.
        let count = Self::count_nodes_in_elem(&root);
        Self {
            root: Some(root),
            total_nodes: count,
        }
    }
}

// Streaming Infoset builder and checkpoint/rollback support for speculative parsing.
mod builder;
// XPath/DFDL path evaluation against completed trees and active builder stacks.
pub(crate) mod query;
// Event-source adapter for serializing an owned InfosetDocument.
mod serializer;
// Subtree node counting and hidden-group stripping traversals.
mod walk;

pub use builder::{InfosetBuilder, InfosetCheckpoint};
pub use serializer::InfosetTreeSource;

#[cfg(test)]
// Unit tests for tree construction, queries, checkpoints, serialization, and hidden stripping.
mod tests;
