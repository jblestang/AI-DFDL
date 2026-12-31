//! Unified zero-copy borrowed handle (`InfosetNodeRef<'a>`) spanning both
//! [`InfosetElement`] trees and flat [`InfosetArena`] pools.

extern crate alloc;
use alloc::borrow::Cow;

use super::arena::{ArenaElementState, ArenaNode, ArenaNodeId, InfosetArena, ARENA_NONE};
use super::state::ElementState;
use super::tree::{InfosetElement, InfosetNode};
use super::value::DfdlValue;
use crate::error::DFDLResult;
use crate::types::QName;

/// Zero-allocation iterator over the direct children of an [`InfosetNodeRef`].
pub enum InfosetChildrenIter<'a> {
    /// Iterates slice entries of a tree-backed [`InfosetElement`].
    Tree(core::slice::Iter<'a, InfosetNode>),
    /// Walks linked sibling IDs inside a flat [`InfosetArena`].
    Arena {
        /// Owning arena containing the linked nodes.
        arena: &'a InfosetArena,
        /// Next sibling raw node ID (`ARENA_NONE` when exhausted).
        cur: u32,
    },
}

impl<'a> Iterator for InfosetChildrenIter<'a> {
    type Item = InfosetNodeRef<'a>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Tree(it) => it
                .next()
                .map(|InfosetNode::Element(el)| InfosetNodeRef::Tree(el)),
            Self::Arena { arena, cur } => {
                if *cur == ARENA_NONE {
                    return None;
                }
                let id = ArenaNodeId(*cur);
                let node = arena.node(id)?;
                *cur = node.next_sibling;
                Some(InfosetNodeRef::Arena { arena, id })
            }
        }
    }
}

/// Zero-copy borrowed reference to an infoset element living either in a tree
/// ([`InfosetDocument`](crate::infoset::tree::InfosetDocument) / [`InfosetBuilder`](crate::infoset::tree::InfosetBuilder))
/// or inside a flat [`InfosetArena`].
#[derive(Debug, Clone, Copy)]
pub enum InfosetNodeRef<'a> {
    /// Element backed by an owned tree node.
    Tree(&'a InfosetElement),
    /// Element backed by an index inside a flat [`InfosetArena`].
    Arena {
        /// Owning arena containing `id`.
        arena: &'a InfosetArena,
        /// Node handle inside `arena`.
        id: ArenaNodeId,
    },
}

/// Arena-specific escape-hatch accessors retained for zero-copy fast paths in callers that
/// already know the backing pool is an [`InfosetArena`].
impl<'a> InfosetNodeRef<'a> {
    /// Returns the raw [`ArenaNode`] when backed by an arena and `id` is valid.
    #[inline]
    #[must_use]
    pub fn arena_node(self) -> Option<&'a ArenaNode> {
        match self {
            Self::Tree(_) => None,
            Self::Arena { arena, id } => arena.node(id),
        }
    }

    /// Returns the raw `u32` [`ArenaNodeId`] index when backed by an arena.
    #[inline]
    #[must_use]
    pub const fn id_raw(self) -> Option<u32> {
        match self {
            Self::Tree(_) => None,
            Self::Arena { id, .. } => Some(id.0),
        }
    }

    /// Returns the interned [`ArenaNameId`](super::arena::ArenaNameId) when backed by an arena.
    #[inline]
    #[must_use]
    pub fn name_id(self) -> Option<super::arena::ArenaNameId> {
        match self {
            Self::Tree(_) => None,
            Self::Arena { arena, id } => arena.node(id).map(|n| n.name_id),
        }
    }
}

/// Backend-agnostic accessors over both tree-backed and arena-backed infoset elements.
impl<'a> InfosetNodeRef<'a> {
    /// Returns the element's qualified name, if valid.
    #[inline]
    #[must_use]
    pub fn name(self) -> Option<&'a QName> {
        match self {
            Self::Tree(el) => Some(&el.name),
            Self::Arena { arena, id } => arena.node(id).and_then(|n| arena.node_name(n)),
        }
    }

    /// Returns `true` if this element is in `Absent` state.
    #[inline]
    #[must_use]
    pub fn is_absent(self) -> bool {
        match self {
            Self::Tree(el) => matches!(el.state, ElementState::Absent),
            Self::Arena { arena, id } => arena
                .node(id)
                .is_some_and(|n| matches!(n.state, ArenaElementState::Absent)),
        }
    }

    /// Returns `true` if this element is in `Nil` state.
    #[inline]
    #[must_use]
    pub fn is_nil(self) -> bool {
        match self {
            Self::Tree(el) => matches!(el.state, ElementState::Nil),
            Self::Arena { arena, id } => arena
                .node(id)
                .is_some_and(|n| matches!(n.state, ArenaElementState::Nil)),
        }
    }

    /// Returns `true` if this element is in `Empty` state.
    #[inline]
    #[must_use]
    pub fn is_empty_state(self) -> bool {
        match self {
            Self::Tree(el) => matches!(el.state, ElementState::Empty),
            Self::Arena { arena, id } => arena
                .node(id)
                .is_some_and(|n| matches!(n.state, ArenaElementState::Empty)),
        }
    }

    /// Returns `true` if this element is in `NoValue` state.
    #[inline]
    #[must_use]
    pub fn is_no_value(self) -> bool {
        match self {
            Self::Tree(el) => matches!(el.state, ElementState::NoValue),
            Self::Arena { arena, id } => arena
                .node(id)
                .is_some_and(|n| matches!(n.state, ArenaElementState::NoValue)),
        }
    }

    /// Returns `true` if this element holds a materialized simple value.
    #[inline]
    #[must_use]
    pub fn has_value(self) -> bool {
        match self {
            Self::Tree(el) => matches!(el.state, ElementState::Value(_)),
            Self::Arena { arena, id } => arena
                .node(id)
                .is_some_and(|n| matches!(n.state, ArenaElementState::Value(_))),
        }
    }

    /// Returns the element's optional explicit `xsi:nil` attribute.
    #[inline]
    #[must_use]
    pub fn nil_attribute(self) -> Option<bool> {
        match self {
            Self::Tree(el) => el.nil_attribute,
            Self::Arena { arena, id } => arena.node(id).and_then(ArenaNode::nil_attribute),
        }
    }

    /// Returns the element's optional `(start_bit, bit_length)` span.
    #[inline]
    #[must_use]
    pub fn location(self) -> Option<(usize, usize)> {
        match self {
            Self::Tree(el) => el.location,
            Self::Arena { arena, id } => arena.node(id).and_then(ArenaNode::location),
        }
    }

    /// Returns `true` if this element belongs to a hidden group (DFDL 1.0 §14.5).
    #[inline]
    #[must_use]
    pub fn is_hidden(self) -> bool {
        match self {
            Self::Tree(el) => el.is_hidden,
            Self::Arena { arena, id } => arena.node(id).is_some_and(ArenaNode::is_hidden),
        }
    }

    /// Returns `true` if this element has at least one direct child.
    #[inline]
    #[must_use]
    pub fn has_children(self) -> bool {
        match self {
            Self::Tree(el) => !el.children.is_empty(),
            Self::Arena { arena, id } => arena.node(id).is_some_and(|n| n.child_count > 0),
        }
    }

    /// Returns the number of direct children attached to this element.
    #[inline]
    #[must_use]
    pub fn child_count(self) -> usize {
        match self {
            Self::Tree(el) => el.children.len(),
            Self::Arena { arena, id } => arena.node(id).map_or(0, |n| n.child_count as usize),
        }
    }

    /// Returns a zero-allocation iterator over direct children starting at `start_idx`.
    #[inline]
    #[must_use]
    pub fn children_from(self, start_idx: usize) -> InfosetChildrenIter<'a> {
        match self {
            Self::Tree(el) => {
                InfosetChildrenIter::Tree(el.children.get(start_idx..).unwrap_or(&[]).iter())
            }
            Self::Arena { arena, id } => {
                let mut cur = arena.node(id).map_or(ARENA_NONE, |n| n.first_child);
                let mut remaining = start_idx;
                while remaining > 0 && cur != ARENA_NONE {
                    let Some(node) = arena.node(ArenaNodeId(cur)) else {
                        cur = ARENA_NONE;
                        break;
                    };
                    cur = node.next_sibling;
                    remaining = remaining.saturating_sub(1);
                }
                InfosetChildrenIter::Arena { arena, cur }
            }
        }
    }

    /// Returns a zero-allocation iterator over direct children starting at `start_idx`,
    /// consulting `cache` `(parent_raw, cached_idx, cached_child_raw)` so forward sequential
    /// traversal across flat [`InfosetArena`] sibling lists stays O(1).
    #[inline]
    #[must_use]
    pub fn children_from_cached(
        self,
        start_idx: usize,
        cache: &core::cell::Cell<(u32, usize, u32)>,
    ) -> InfosetChildrenIter<'a> {
        match self {
            Self::Tree(el) => {
                InfosetChildrenIter::Tree(el.children.get(start_idx..).unwrap_or(&[]).iter())
            }
            Self::Arena { arena, id } => {
                let (c_parent, c_idx, c_child) = cache.get();
                let (mut cur, mut remaining) =
                    if c_parent == id.0 && c_child != ARENA_NONE && start_idx >= c_idx {
                        (c_child, start_idx.saturating_sub(c_idx))
                    } else {
                        (
                            arena.node(id).map_or(ARENA_NONE, |n| n.first_child),
                            start_idx,
                        )
                    };
                while remaining > 0 && cur != ARENA_NONE {
                    let Some(node) = arena.node(ArenaNodeId(cur)) else {
                        cur = ARENA_NONE;
                        break;
                    };
                    cur = node.next_sibling;
                    remaining = remaining.saturating_sub(1);
                }
                if cur != ARENA_NONE {
                    cache.set((id.0, start_idx, cur));
                }
                InfosetChildrenIter::Arena { arena, cur }
            }
        }
    }

    /// Returns the direct child at `idx`, using `cache` `(parent_raw, cached_idx, cached_child_raw)`
    /// to keep sequential `InfosetArena` child access O(1).
    #[inline]
    #[must_use]
    pub fn child_at_cached(
        self,
        idx: usize,
        cache: &core::cell::Cell<(u32, usize, u32)>,
    ) -> Option<InfosetNodeRef<'a>> {
        match self {
            Self::Tree(el) => el
                .children
                .get(idx)
                .map(|InfosetNode::Element(c)| InfosetNodeRef::Tree(c)),
            Self::Arena { arena, id } => {
                let (c_parent, c_idx, c_child) = cache.get();
                if c_parent == id.0 && c_child != ARENA_NONE {
                    if idx == c_idx {
                        return Some(InfosetNodeRef::Arena {
                            arena,
                            id: ArenaNodeId(c_child),
                        });
                    }
                    if idx == c_idx.saturating_add(1) {
                        let next_raw = arena.node(ArenaNodeId(c_child))?.next_sibling;
                        if next_raw == ARENA_NONE {
                            return None;
                        }
                        cache.set((id.0, idx, next_raw));
                        return Some(InfosetNodeRef::Arena {
                            arena,
                            id: ArenaNodeId(next_raw),
                        });
                    }
                }
                let mut cur = arena.node(id)?.first_child;
                let mut pos = 0usize;
                while pos < idx && cur != ARENA_NONE {
                    cur = arena.node(ArenaNodeId(cur))?.next_sibling;
                    pos = pos.saturating_add(1);
                }
                if cur == ARENA_NONE {
                    return None;
                }
                cache.set((id.0, idx, cur));
                Some(InfosetNodeRef::Arena {
                    arena,
                    id: ArenaNodeId(cur),
                })
            }
        }
    }

    /// Returns the element's simple value as a `Cow<'a, DfdlValue>`, borrowing zero-copy for
    /// tree nodes and converting on demand for arena nodes.
    pub fn value_cow(self) -> DFDLResult<Option<Cow<'a, DfdlValue>>> {
        match self {
            Self::Tree(el) => match &el.state {
                ElementState::Value(v) => Ok(Some(Cow::Borrowed(v))),
                _ => Ok(None),
            },
            Self::Arena { arena, id } => match arena.node(id).map(|n| n.state) {
                Some(ArenaElementState::Value(av)) => {
                    Ok(Some(Cow::Owned(arena.try_to_dfdl_value(&av)?)))
                }
                _ => Ok(None),
            },
        }
    }

    /// Returns the underlying `&'a InfosetElement` when backed by a tree node.
    #[inline]
    #[must_use]
    pub const fn as_tree(self) -> Option<&'a InfosetElement> {
        match self {
            Self::Tree(el) => Some(el),
            Self::Arena { .. } => None,
        }
    }

    /// Computes the maximum `start_bit + bit_length` across all descendants with recorded locations.
    #[must_use]
    pub fn max_child_end_bit(self) -> Option<usize> {
        match self {
            Self::Tree(el) => max_tree_child_end_bit(&el.children),
            Self::Arena { arena, id } => max_arena_child_end_bit(arena, id),
        }
    }

    /// Materializes an owned [`InfosetElement`] subtree.
    ///
    /// Intended strictly for cold paths (unparser suspension capture or length measurement).
    pub fn to_owned_element(self) -> DFDLResult<InfosetElement> {
        match self {
            Self::Tree(el) => Ok(el.clone()),
            Self::Arena { arena, id } => arena.materialize_element_at(id),
        }
    }
}

/// Recursive max descendant end-bit scan for tree-backed infoset children.
fn max_tree_child_end_bit(children: &[InfosetNode]) -> Option<usize> {
    let mut max_end: Option<usize> = None;
    for InfosetNode::Element(c) in children {
        if let Some((s, l)) = c.location {
            let end = s.saturating_add(l);
            max_end = Some(max_end.map_or(end, |m| m.max(end)));
        }
        if let Some(sub) = max_tree_child_end_bit(&c.children) {
            max_end = Some(max_end.map_or(sub, |m| m.max(sub)));
        }
    }
    max_end
}

/// Recursive max descendant end-bit scan for arena-backed infoset children.
fn max_arena_child_end_bit(arena: &InfosetArena, parent_id: ArenaNodeId) -> Option<usize> {
    let mut max_end: Option<usize> = None;
    for (cid, node) in arena.children(parent_id) {
        if let Some((s, l)) = node.location() {
            let end = s.saturating_add(l);
            max_end = Some(max_end.map_or(end, |m| m.max(end)));
        }
        if node.child_count > 0 {
            if let Some(sub) = max_arena_child_end_bit(arena, cid) {
                max_end = Some(max_end.map_or(sub, |m| m.max(sub)));
            }
        }
    }
    max_end
}
