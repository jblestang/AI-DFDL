//! Owned in-memory DFDL Infoset tree representation (`#![no_std]` + `alloc`).
//!
//! This module defines the core owned DOM types—[`InfosetDocument`], [`InfosetElement`],
//! and [`InfosetNode`]—together with [`DFDL_INFOSET_VERSION`] and two submodules:
//! - `serializer`: [`InfosetTreeSource`] emission back to event consumers or XML/JSON writers.
//! - `walk`: iterative node counting and hidden-group (`dfdl:hiddenGroupRef`) stripping.
//!
//! # Key Invariants
//! - `InfosetDocument::total_nodes` equals the recursive element count under `root` (including
//!   elements marked `is_hidden` until stripped).
//! - Child order in `InfosetElement::children` preserves parse/schema occurrence order.
//! - Per GFD-R-P.240 §4.2 (p. 21), when `[nilled]` is `true` (`nil_attribute == Some(true)` or
//!   `ElementState::Nil`), `[dataValue]` and `[children]` have no value.
//! - PSVI / schema-bound §4.2 members (`[array]`, `[valid]`, `[schema]`, `[unionMemberSchema]`)
//!   are intentionally externalized from standalone `InfosetElement` storage.
//! - `PartialEq` for `InfosetElement` compares Infoset semantics (`name`, `state`, `children`,
//!   `is_hidden`, `nil_attribute`) and ignores physical stream `location` offsets.
//! - Tree growth uses fallible allocation (`try_push`) to avoid panics under tight memory limits.
//!
//! # Normative References (GFD-R-P.240)
//! - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (The DFDL Information Set)
//! - [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050) ("No Value")
//! - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (Information Items: Document & Element)
//! - [DFDL 1.0 §4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570054) (DFDL Information Item Order)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)

/// Canonical GFD-R-P.240 §4.2 `[dfdlVersion]` value for DFDL v1.0 Infosets.
pub const DFDL_INFOSET_VERSION: &str = "dfdl-1.0";

extern crate alloc;
use alloc::vec::Vec;

use crate::state::ElementState;
use dfdl_types::error::DFDLResult;
use dfdl_types::util::try_push;
use dfdl_types::QName;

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
#[derive(Debug)]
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

impl InfosetElement {
    /// Returns `true` when this element carries `xsi:nil="true"` or `ElementState::Nil` (`AUD-M09`).
    #[inline]
    #[must_use]
    pub const fn is_nil(&self) -> bool {
        matches!(self.nil_attribute, Some(true)) || matches!(self.state, ElementState::Nil)
    }

    /// Iteratively compares two [`InfosetElement`] subtrees using bit-exact scalar equality
    /// (`NaN == NaN`, `-0.0 != +0.0`), ignoring physical stream `location` offsets (`R2-M02`).
    ///
    /// Distinguishes all five [`ElementState`] variants (`Value`, `Empty`, `Nil`, `NoValue`,
    /// `Absent`) and uses an explicit stack with fallible push so deep trees cannot overflow.
    #[must_use]
    pub fn bitwise_eq(&self, other: &Self) -> bool {
        if self.children.is_empty() && other.children.is_empty() {
            return self.name == other.name
                && self.state.bitwise_eq(&other.state)
                && self.is_hidden == other.is_hidden
                && self.nil_attribute == other.nil_attribute;
        }
        let mut stack: Vec<(&InfosetElement, &InfosetElement)> = Vec::new();
        if try_push(&mut stack, (self, other)).is_err() {
            return false;
        }
        while let Some((a, b)) = stack.pop() {
            if a.name != b.name
                || !a.state.bitwise_eq(&b.state)
                || a.is_hidden != b.is_hidden
                || a.nil_attribute != b.nil_attribute
                || a.children.len() != b.children.len()
            {
                return false;
            }
            for (ca, cb) in a.children.iter().zip(b.children.iter()).rev() {
                let (InfosetNode::Element(ref ea), InfosetNode::Element(ref eb)) = (ca, cb);
                if try_push(&mut stack, (ea, eb)).is_err() {
                    return false;
                }
            }
        }
        true
    }

    /// Clones only this element's metadata and scalar state with an empty `children` vector.
    #[inline]
    fn clone_shallow(&self) -> Self {
        Self {
            name: self.name.clone(),
            state: self.state.clone(),
            children: Vec::new(),
            is_hidden: self.is_hidden,
            nil_attribute: self.nil_attribute,
            location: self.location,
        }
    }
}

impl Clone for InfosetElement {
    /// Iteratively clones an `InfosetElement` subtree without call-stack recursion.
    fn clone(&self) -> Self {
        if self.children.is_empty() {
            return self.clone_shallow();
        }
        enum CloneFrame<'a> {
            Enter(&'a InfosetElement),
            Exit,
        }
        let mut work: Vec<CloneFrame<'_>> = Vec::new();
        let mut built: Vec<InfosetElement> = Vec::new();
        if try_push(&mut work, CloneFrame::Enter(self)).is_err() {
            return self.clone_shallow();
        }
        while let Some(frame) = work.pop() {
            match frame {
                CloneFrame::Enter(elem) => {
                    let shallow = elem.clone_shallow();
                    if try_push(&mut built, shallow).is_err()
                        || try_push(&mut work, CloneFrame::Exit).is_err()
                    {
                        return self.clone_shallow();
                    }
                    for child in elem.children.iter().rev() {
                        let InfosetNode::Element(ref sub) = child;
                        if try_push(&mut work, CloneFrame::Enter(sub)).is_err() {
                            return self.clone_shallow();
                        }
                    }
                }
                CloneFrame::Exit => {
                    let Some(finished) = built.pop() else {
                        return self.clone_shallow();
                    };
                    if let Some(parent) = built.last_mut() {
                        if try_push(&mut parent.children, InfosetNode::Element(finished)).is_err() {
                            return self.clone_shallow();
                        }
                    } else {
                        return finished;
                    }
                }
            }
        }
        self.clone_shallow()
    }
}

impl InfosetElement {
    /// Iteratively drops descendant `InfosetElement` nodes without merging child vectors.
    ///
    /// Marked `#[cold] #[inline(never)]` so leaf element drops stay an inline emptiness check
    /// without paying for the `480 B` stack frame or callee-saved register spills.
    #[cold]
    #[inline(never)]
    fn drop_children_iterative(&mut self) {
        // Inline stack of pending child vectors avoids heap allocation and realloc on wide trees.
        let mut inline: [Option<Vec<InfosetNode>>; 8] = [const { None }; 8];
        let mut inline_len: usize = 1;
        if let Some(slot) = inline.first_mut() {
            *slot = Some(core::mem::take(&mut self.children));
        }
        let mut heap_stack: Vec<Vec<InfosetNode>> = Vec::new();
        loop {
            // Pop the next pending child vector (preferring heap overflow first for LIFO order).
            let mut batch = if let Some(v) = heap_stack.pop() {
                v
            } else if inline_len > 0 {
                let next_len = inline_len.saturating_sub(1);
                let Some(v) = inline.get_mut(next_len).and_then(Option::take) else {
                    break;
                };
                inline_len = next_len;
                v
            } else {
                break;
            };
            while let Some(node) = batch.pop() {
                let InfosetNode::Element(mut elem) = node;
                if !elem.children.is_empty() {
                    let children = core::mem::take(&mut elem.children);
                    if let Some(slot) = inline.get_mut(inline_len) {
                        *slot = Some(children);
                        inline_len = inline_len.saturating_add(1);
                    } else if heap_stack.try_reserve(1).is_ok() {
                        heap_stack.push(children);
                    }
                }
            }
        }
    }
}

impl Drop for InfosetElement {
    /// Fast-path inline drop checking `self.children.is_empty()` before calling the cold
    /// iterative descendant dropper.
    #[inline]
    fn drop(&mut self) {
        if !self.children.is_empty() {
            self.drop_children_iterative();
        }
    }
}

impl PartialEq for InfosetElement {
    /// Iteratively compares two [`InfosetElement`] subtrees by Infoset semantics, ignoring `location`.
    ///
    /// Two elements are equal when their qualified name, value state, ordered children,
    /// hidden-group flag, and `xsi:nil` attribute all match, even if parsed from different
    /// bit offsets.
    fn eq(&self, other: &Self) -> bool {
        // Fast path for leaf elements (zero heap allocation).
        if self.children.is_empty() && other.children.is_empty() {
            return self.name == other.name
                && self.state == other.state
                && self.is_hidden == other.is_hidden
                && self.nil_attribute == other.nil_attribute;
        }
        let mut stack: Vec<(&InfosetElement, &InfosetElement)> = Vec::new();
        if try_push(&mut stack, (self, other)).is_err() {
            return false;
        }
        while let Some((a, b)) = stack.pop() {
            // Intentionally exclude `location` so binary offset metadata does not affect
            // structural Infoset equality across parse/unparse or programmatic fixtures.
            if a.name != b.name
                || a.state != b.state
                || a.is_hidden != b.is_hidden
                || a.nil_attribute != b.nil_attribute
                || a.children.len() != b.children.len()
            {
                return false;
            }
            for (ca, cb) in a.children.iter().zip(b.children.iter()).rev() {
                let (InfosetNode::Element(ref ea), InfosetNode::Element(ref eb)) = (ca, cb);
                if try_push(&mut stack, (ea, eb)).is_err() {
                    return false;
                }
            }
        }
        true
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
    /// Returns a [`dfdl_types::error::DFDLError`] if memory allocation fails when growing `children`.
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
/// # Normative References (GFD-R-P.240)
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (Document Information Item)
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
    /// # Normative References (GFD-R-P.240)
    /// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (Document Information Item)
    #[inline]
    pub fn with_root(root: InfosetElement) -> Self {
        // Compute exact initial subtree cardinality once so `total_nodes` stays consistent.
        let count = Self::count_nodes_in_elem(&root);
        Self {
            root: Some(root),
            total_nodes: count,
        }
    }

    /// Compares two [`InfosetDocument`] trees using bit-exact scalar equality (`NaN == NaN`,
    /// `-0.0 != +0.0`), ignoring physical stream `location` offsets (`R2-M02`).
    #[must_use]
    pub fn bitwise_eq(&self, other: &Self) -> bool {
        self.total_nodes == other.total_nodes
            && match (&self.root, &other.root) {
                (Some(a), Some(b)) => a.bitwise_eq(b),
                (None, None) => true,
                _ => false,
            }
    }
}

// Streaming Infoset builder and checkpoint/rollback support for speculative parsing.
mod builder;
// Event-source adapter for serializing an owned InfosetDocument.
mod serializer;
// Subtree node counting and hidden-group stripping traversals.
mod walk;

pub use builder::{bare_local_name, InfosetBuilder, InfosetCheckpoint};
pub use serializer::InfosetTreeSource;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::events::{InfosetEvent, InfosetSource};
    use crate::value::DfdlValue;

    /// Builds a linear chain of depth `depth` with a hidden leaf at the bottom.
    fn build_deep_chain_with_hidden_leaf(depth: usize) -> InfosetDocument {
        let mut curr =
            InfosetElement::simple(QName::local("leaf"), ElementState::Value(DfdlValue::Int(1)))
                .with_hidden(true);
        for _ in 0..depth {
            let mut parent = InfosetElement::complex(QName::local("n"));
            parent.try_add_child(InfosetNode::Element(curr)).unwrap();
            curr = parent;
        }
        InfosetDocument::with_root(curr)
    }

    /// Verifies O(N) iterative `strip_hidden`, `strip_hidden_in_place`, `count_nodes_in_elem`,
    /// `has_hidden_elements`, hidden-root stripping, and `DFDL_INFOSET_VERSION`.
    #[test]
    fn test_strip_hidden_deep_tree_linear_and_hidden_root() {
        assert_eq!(DFDL_INFOSET_VERSION, "dfdl-1.0");

        // Depth 250 would perform 2^250 clones under the old recursive clone() bug.
        let mut doc = build_deep_chain_with_hidden_leaf(250);
        assert_eq!(doc.total_nodes, 251);
        assert!(InfosetDocument::has_hidden_elements(
            doc.root.as_ref().unwrap()
        ));

        let stripped = doc.strip_hidden();
        assert_eq!(stripped.total_nodes, 250);
        assert!(!InfosetDocument::has_hidden_elements(
            stripped.root.as_ref().unwrap()
        ));

        doc.strip_hidden_in_place();
        assert_eq!(doc, stripped);
        assert_eq!(doc.total_nodes, 250);

        // Hidden root strips the entire document cleanly.
        let hidden_root = InfosetDocument::with_root(
            InfosetElement::simple(QName::local("h"), ElementState::Empty).with_hidden(true),
        );
        let empty = hidden_root.try_strip_hidden().unwrap();
        assert!(empty.root.is_none());
        assert_eq!(empty.total_nodes, 0);
        let empty_owned = hidden_root.into_stripped_hidden();
        assert!(empty_owned.root.is_none());
        assert_eq!(empty_owned.total_nodes, 0);

        // Deep hidden-free chain (depth 3,000) must not stack-overflow in Clone/PartialEq/Drop/strip_hidden.
        let mut deep_curr = InfosetElement::simple(
            QName::local("deep_leaf"),
            ElementState::Value(DfdlValue::Int(42)),
        );
        for _ in 0..3_000 {
            let mut parent = InfosetElement::complex(QName::local("n"));
            parent
                .try_add_child(InfosetNode::Element(deep_curr))
                .unwrap();
            deep_curr = parent;
        }
        let mut deep_doc = InfosetDocument::with_root(deep_curr);
        assert_eq!(deep_doc.total_nodes, 3_001);
        let deep_stripped = deep_doc.try_strip_hidden().unwrap();
        assert_eq!(deep_stripped.total_nodes, 3_001);
        assert_eq!(deep_doc.strip_hidden(), deep_stripped);
        let deep_cloned = deep_doc.clone();
        assert_eq!(deep_cloned, deep_doc);
        deep_doc.try_strip_hidden_in_place().unwrap();
        assert_eq!(deep_doc, deep_stripped);
    }

    /// Verifies `InfosetTreeSource` for empty documents, `Absent` omission, `NilValue`,
    /// and nilled complex elements (`NoValue` + `nil_attribute: Some(true)`).
    #[test]
    fn test_infoset_tree_source_empty_absent_and_nilled_complex() {
        let mut empty_src = InfosetTreeSource::from_document(&InfosetDocument::new()).unwrap();
        assert_eq!(
            empty_src.next_event().unwrap(),
            Some(InfosetEvent::StartDocument)
        );
        assert_eq!(
            empty_src.next_event().unwrap(),
            Some(InfosetEvent::EndDocument)
        );
        assert_eq!(empty_src.next_event().unwrap(), None);

        let mut root = InfosetElement::complex(QName::local("r"));
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("absent"),
            ElementState::Absent,
        )))
        .unwrap();
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("nil_simple"),
            ElementState::Nil,
        )))
        .unwrap();
        let mut nil_cx =
            InfosetElement::complex(QName::local("nil_cx")).with_nil_attribute(Some(true));
        nil_cx
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                QName::local("suppressed_child"),
                ElementState::Value(DfdlValue::Int(7)),
            )))
            .unwrap();
        root.try_add_child(InfosetNode::Element(nil_cx)).unwrap();

        let mut src = InfosetTreeSource::from_document(&InfosetDocument::with_root(root)).unwrap();
        let mut evs = Vec::new();
        while let Some(ev) = src.next_event().unwrap() {
            evs.push(ev);
        }
        assert_eq!(
            evs,
            alloc::vec![
                InfosetEvent::StartDocument,
                InfosetEvent::StartElement {
                    name: QName::local("r"),
                    is_nil: false
                },
                InfosetEvent::NilValue {
                    name: QName::local("nil_simple")
                },
                InfosetEvent::StartElement {
                    name: QName::local("nil_cx"),
                    is_nil: true
                },
                InfosetEvent::EndElement {
                    name: QName::local("nil_cx")
                },
                InfosetEvent::EndElement {
                    name: QName::local("r")
                },
                InfosetEvent::EndDocument,
            ]
        );
    }

    #[test]
    fn test_infoset_element_drop_wide_and_deep() {
        // Wide tree: root -> mid -> 64 leaf children (exercises zero-realloc inline drop path).
        let mut mid = InfosetElement::complex(QName::local("mid"));
        for i in 0..64i32 {
            mid.try_add_child(InfosetNode::Element(InfosetElement::simple(
                QName::local("leaf"),
                ElementState::Value(DfdlValue::Int(i)),
            )))
            .unwrap();
        }
        let mut wide_root = InfosetElement::complex(QName::local("root"));
        wide_root.try_add_child(InfosetNode::Element(mid)).unwrap();
        drop(wide_root);

        // Deep tree: 64 nested levels (exercises inline stack spill to `heap_stack`).
        let mut cur =
            InfosetElement::simple(QName::local("leaf"), ElementState::Value(DfdlValue::Int(1)));
        for _ in 0..64 {
            let mut parent = InfosetElement::complex(QName::local("wrap"));
            parent.try_add_child(InfosetNode::Element(cur)).unwrap();
            cur = parent;
        }
        drop(cur);
    }

    /// Verifies `ElementState`, `InfosetElement`, and `InfosetDocument` `bitwise_eq` handle
    /// IEEE-754 bit identity and all five `ElementState` variants (`R2-M02`).
    #[test]
    fn test_infoset_bitwise_eq_variants_and_floats() {
        let mk_doc = |st: ElementState| {
            InfosetDocument::with_root(InfosetElement::simple(QName::local("v"), st))
        };
        assert!(mk_doc(ElementState::Value(DfdlValue::Double(f64::NAN)))
            .bitwise_eq(&mk_doc(ElementState::Value(DfdlValue::Double(f64::NAN)))));
        assert!(!mk_doc(ElementState::Value(DfdlValue::Double(-0.0)))
            .bitwise_eq(&mk_doc(ElementState::Value(DfdlValue::Double(0.0)))));
        assert!(mk_doc(ElementState::Empty).bitwise_eq(&mk_doc(ElementState::Empty)));
        assert!(!mk_doc(ElementState::Empty).bitwise_eq(&mk_doc(ElementState::NoValue)));
        assert!(
            !mk_doc(ElementState::Empty).bitwise_eq(&mk_doc(ElementState::Value(
                DfdlValue::String(alloc::string::String::new()),
            )))
        );
        assert!(!mk_doc(ElementState::Absent).bitwise_eq(&mk_doc(ElementState::Nil)));

        let mut p1 = InfosetElement::complex(QName::local("root"));
        p1.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("f"),
            ElementState::Value(DfdlValue::Float(f32::NAN)),
        )))
        .unwrap();
        let mut p2 = InfosetElement::complex(QName::local("root"));
        p2.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("f"),
            ElementState::Value(DfdlValue::Float(f32::NAN)),
        )))
        .unwrap();
        assert!(InfosetDocument::with_root(p1).bitwise_eq(&InfosetDocument::with_root(p2)));
    }
}
