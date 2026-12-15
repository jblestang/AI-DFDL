//! Traversal and hidden-element stripping helpers for [`InfosetDocument`].
//!
//! Normative reference: [DFDL 1.0 §4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570054), [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192), [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/).

use super::{InfosetDocument, InfosetElement, InfosetNode};

impl InfosetDocument {
    /// Counts all elements in an infoset subtree rooted at `elem`.
    pub(crate) fn count_nodes_in_elem(elem: &InfosetElement) -> usize {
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
