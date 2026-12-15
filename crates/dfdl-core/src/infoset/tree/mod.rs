//! Owned in-memory DFDL Infoset tree representation (`alloc`).
//!
//! Provides [`InfosetDocument`], [`InfosetElement`], and [`InfosetNode`] structures for owned DOM traversal and verification.
//!
//! Normative reference: [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049), [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051), [DFDL 1.0 §4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570054).

extern crate alloc;
use alloc::vec::Vec;

use crate::error::DFDLResult;
use crate::infoset::state::ElementState;
use crate::types::QName;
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
}

mod builder;
mod query;
mod serializer;
mod walk;

pub use builder::{InfosetBuilder, InfosetCheckpoint};
pub use serializer::InfosetTreeSource;

#[cfg(test)]
mod tests;
