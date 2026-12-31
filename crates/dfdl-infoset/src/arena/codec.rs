//! Lossless [`InfosetDocument`] ingest/materialize codec and streaming event adapters for [`InfosetArena`].

extern crate alloc;
use alloc::vec::Vec;

use super::{ArenaElementState, ArenaNodeId, InfosetArena};
use crate::events::{InfosetEvent, InfosetEventSink, InfosetSource};
use crate::state::ElementState;
use crate::tree::{InfosetDocument, InfosetElement, InfosetNode};
use dfdl_types::error::{DFDLError, DFDLResult};
use dfdl_types::util::try_push;
use dfdl_types::QName;

impl InfosetArena {
    /// Resets and populates `self` from an existing owned `InfosetDocument`.
    ///
    /// Pre-reserves `doc.total_nodes` slots before recursively ingesting every element,
    /// preserving QNames, states, `is_hidden` flags, `xsi:nil` attributes, and bit locations.
    ///
    /// # Arguments
    /// - `&mut self`: The arena to reset and populate.
    /// - `doc`: Source `InfosetDocument` tree to copy into the arena.
    ///
    /// # Returns
    /// `Ok(())` on complete ingestion (including when `doc.root` is `None`).
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if `doc` exceeds `self.limits` or if
    /// arena capacity reservation fails.
    pub fn ingest_document(&mut self, doc: &InfosetDocument) -> DFDLResult<()> {
        self.reset();
        self.names.clear();
        self.schema_uid = 0;
        if let Some(ref root) = doc.root {
            // Reserve upfront based on `total_nodes` to avoid repeated reallocations.
            if doc.total_nodes > 0 {
                self.reserve_additional(doc.total_nodes, 0)?;
            }
            self.ingest_element(root)?;
        }
        Ok(())
    }

    /// Builds a new `InfosetArena` containing a copy of `doc`.
    ///
    /// # Arguments
    /// - `doc`: Source `InfosetDocument` tree to convert.
    ///
    /// # Returns
    /// A newly allocated `InfosetArena` with identical semantic content and default `ResourceLimits`.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if `doc` exceeds default limits or memory
    /// reservation fails.
    pub fn from_document(doc: &InfosetDocument) -> DFDLResult<Self> {
        // Delegate capacity reservation to `ingest_document`'s fallible `reserve_additional`.
        let mut arena = Self::new();
        arena.ingest_document(doc)?;
        Ok(arena)
    }

    /// Iteratively copies an `InfosetElement` subtree into `self` with zero call-stack recursion.
    fn ingest_element(&mut self, root: &InfosetElement) -> DFDLResult<ArenaNodeId> {
        enum IngestFrame<'a> {
            Enter(&'a InfosetElement),
            Exit(&'a QName),
        }
        let mut work: Vec<IngestFrame<'_>> = Vec::new();
        try_push(&mut work, IngestFrame::Enter(root))?;
        let mut root_id: Option<ArenaNodeId> = None;

        while let Some(frame) = work.pop() {
            match frame {
                IngestFrame::Exit(name) => {
                    self.end_element(name)?;
                }
                IngestFrame::Enter(elem) => {
                    if elem.children.is_empty() && !matches!(elem.state, ElementState::NoValue) {
                        let state = match &elem.state {
                            ElementState::Value(v) => {
                                ArenaElementState::Value(self.push_dfdl_value(v)?)
                            }
                            ElementState::Empty => ArenaElementState::Empty,
                            ElementState::Nil => ArenaElementState::Nil,
                            ElementState::NoValue => ArenaElementState::NoValue,
                            ElementState::Absent => ArenaElementState::Absent,
                        };
                        let id = self.push_leaf_state(
                            elem.name.clone(),
                            state,
                            elem.is_hidden,
                            elem.nil_attribute,
                            elem.location,
                        )?;
                        if root_id.is_none() {
                            root_id = Some(id);
                        }
                        continue;
                    }

                    let id =
                        self.start_element(elem.name.clone(), elem.is_hidden, elem.nil_attribute)?;
                    if root_id.is_none() {
                        root_id = Some(id);
                    }
                    if let Some((s, l)) = elem.location {
                        self.set_node_location(id, s, l);
                    }
                    // Preserve `elem.state` verbatim (including complex `NoValue` + `nil_attribute: Some(true)`).
                    let state = match &elem.state {
                        ElementState::Value(v) => {
                            ArenaElementState::Value(self.push_dfdl_value(v)?)
                        }
                        ElementState::Empty => ArenaElementState::Empty,
                        ElementState::Nil => ArenaElementState::Nil,
                        ElementState::NoValue => ArenaElementState::NoValue,
                        ElementState::Absent => ArenaElementState::Absent,
                    };
                    if let Some(n) = self.nodes.get_mut(id.0 as usize) {
                        n.state = state;
                    }
                    try_push(&mut work, IngestFrame::Exit(&elem.name))?;
                    for InfosetNode::Element(ref child) in elem.children.iter().rev() {
                        try_push(&mut work, IngestFrame::Enter(child))?;
                    }
                }
            }
        }
        root_id.ok_or_else(|| {
            DFDLError::internal_invariant_static("InfosetArena ingest produced no root node")
        })
    }

    /// Materializes an owned `InfosetDocument` equivalent to this arena's current tree.
    ///
    /// # Arguments
    /// - `&self`: The arena to convert into an owned tree.
    ///
    /// # Returns
    /// An `InfosetDocument` with `root: None` if empty, or the reconstructed tree and exact
    /// surviving `total_nodes` count.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::InternalInvariant` if a linked `ArenaNodeId` is out of bounds,
    /// or `DFDLErrorKind::ImplementationLimit` if child vector reservation fails.
    pub fn to_document(&self) -> DFDLResult<InfosetDocument> {
        let Some(root_id) = self.root else {
            return Ok(InfosetDocument::new());
        };
        let (root_elem, total_nodes) = self.materialize_element(root_id)?;
        Ok(InfosetDocument {
            root: Some(root_elem),
            total_nodes,
        })
    }

    /// Materializes a single subtree rooted at `id` into an owned `InfosetElement`.
    ///
    /// Used only on cold paths (such as unparser suspension capture or length measurement).
    pub fn materialize_element_at(&self, id: ArenaNodeId) -> DFDLResult<InfosetElement> {
        self.materialize_element(id).map(|(elem, _)| elem)
    }

    /// Iteratively materializes an `InfosetElement` and its subtree node count from `root_id`.
    fn materialize_element(&self, root_id: ArenaNodeId) -> DFDLResult<(InfosetElement, usize)> {
        enum MatFrame {
            Enter(ArenaNodeId),
            Exit,
        }
        let mut work: Vec<MatFrame> = Vec::new();
        let mut built: Vec<InfosetElement> = Vec::new();
        let mut total: usize = 0;
        let mut child_ids: Vec<ArenaNodeId> = Vec::new();
        try_push(&mut work, MatFrame::Enter(root_id))?;

        while let Some(frame) = work.pop() {
            match frame {
                MatFrame::Enter(id) => {
                    let node = self.node(id).ok_or_else(|| {
                        DFDLError::internal_invariant_static("InfosetArena node id out of bounds")
                    })?;
                    let state = match node.state {
                        ArenaElementState::Value(ref av) => {
                            ElementState::Value(self.try_to_dfdl_value(av)?)
                        }
                        ArenaElementState::Empty => ElementState::Empty,
                        ArenaElementState::Nil => ElementState::Nil,
                        ArenaElementState::NoValue => ElementState::NoValue,
                        ArenaElementState::Absent => ElementState::Absent,
                    };
                    let mut children = Vec::new();
                    if node.child_count > 0 {
                        children
                            .try_reserve(node.child_count as usize)
                            .map_err(|_| {
                                DFDLError::limit_static(dfdl_types::LimitKind::OutOfMemory,
                                    "InfosetElement child allocation failed during arena materialization",
                                )
                            })?;
                    }
                    let name = self.node_name(node).cloned().ok_or_else(|| {
                        DFDLError::internal_invariant_static("InfosetArena name_id out of bounds")
                    })?;
                    let elem = InfosetElement {
                        name,
                        state,
                        children,
                        is_hidden: node.is_hidden(),
                        nil_attribute: node.nil_attribute(),
                        location: node.location(),
                    };
                    try_push(&mut built, elem)?;
                    try_push(&mut work, MatFrame::Exit)?;
                    total = total.saturating_add(1);

                    // Collect child ids and push in reverse so LIFO traversal preserves order.
                    child_ids.clear();
                    for (cid, _) in self.children(id) {
                        try_push(&mut child_ids, cid)?;
                    }
                    for &cid in child_ids.iter().rev() {
                        try_push(&mut work, MatFrame::Enter(cid))?;
                    }
                }
                MatFrame::Exit => {
                    let finished = built.pop().ok_or_else(|| {
                        DFDLError::internal_invariant_static(
                            "InfosetArena materialization stack underflow",
                        )
                    })?;
                    if let Some(parent) = built.last_mut() {
                        try_push(&mut parent.children, InfosetNode::Element(finished))?;
                    } else {
                        return Ok((finished, total));
                    }
                }
            }
        }
        Err(DFDLError::internal_invariant_static(
            "InfosetArena materialization ended without root",
        ))
    }

}

impl InfosetEventSink for InfosetArena {
    #[inline]
    fn push_event(&mut self, event: InfosetEvent) -> DFDLResult<()> {
        self.push_event_with_hidden(event, false)
    }
}

/// Traversal frame for lazy pre-order [`InfosetArenaSource`] event emission.
#[derive(Debug, Clone, Copy)]
enum ArenaSourceFrame {
    Enter(ArenaNodeId),
    Exit(ArenaNodeId),
}

/// Lazy, O(depth)-memory streaming [`InfosetSource`] reading directly from an [`InfosetArena`].
///
/// Emits the exact same `InfosetEvent` sequence as [`InfosetTreeSource`](super::tree::InfosetTreeSource)
/// without pre-flattening the entire document into a `VecDeque<InfosetEvent>`.
#[derive(Debug)]
pub struct InfosetArenaSource<'a> {
    arena: &'a InfosetArena,
    stack: Vec<ArenaSourceFrame>,
    child_ids: Vec<ArenaNodeId>,
    phase: u8,
}

impl<'a> InfosetArenaSource<'a> {
    /// Creates a streaming [`InfosetArenaSource`] over `arena`.
    #[inline]
    #[must_use]
    pub fn from_arena(arena: &'a InfosetArena) -> Self {
        Self {
            arena,
            stack: Vec::new(),
            child_ids: Vec::new(),
            phase: 0,
        }
    }
}

impl InfosetSource for InfosetArenaSource<'_> {
    fn next_event(&mut self) -> DFDLResult<Option<InfosetEvent>> {
        loop {
            match self.phase {
                0 => {
                    self.phase = 1;
                    if let Some(root_id) = self.arena.root() {
                        try_push(&mut self.stack, ArenaSourceFrame::Enter(root_id))?;
                    }
                    return Ok(Some(InfosetEvent::StartDocument));
                }
                1 => {
                    let Some(frame) = self.stack.pop() else {
                        self.phase = 2;
                        continue;
                    };
                    match frame {
                        ArenaSourceFrame::Exit(id) => {
                            let node = self.arena.node(id).ok_or_else(|| {
                                DFDLError::internal_invariant_static(
                                    "InfosetArenaSource node id out of bounds",
                                )
                            })?;
                            let name = self.arena.node_name(node).cloned().ok_or_else(|| {
                                DFDLError::internal_invariant_static(
                                    "InfosetArenaSource name_id out of bounds",
                                )
                            })?;
                            return Ok(Some(InfosetEvent::EndElement { name }));
                        }
                        ArenaSourceFrame::Enter(id) => {
                            let node = self.arena.node(id).ok_or_else(|| {
                                DFDLError::internal_invariant_static(
                                    "InfosetArenaSource node id out of bounds",
                                )
                            })?;
                            // Hidden-group elements are excluded from the visible DFDL infoset (DFDL 1.0 §14.5).
                            if node.is_hidden() {
                                continue;
                            }
                            match node.state {
                                ArenaElementState::Absent => continue,
                                ArenaElementState::Value(av) => {
                                    let name =
                                        self.arena.node_name(node).cloned().ok_or_else(|| {
                                            DFDLError::internal_invariant_static(
                                                "InfosetArenaSource name_id out of bounds",
                                            )
                                        })?;
                                    let value = self.arena.try_to_dfdl_value(&av)?;
                                    return Ok(Some(InfosetEvent::SimpleValue { name, value }));
                                }
                                ArenaElementState::Empty => {
                                    let name =
                                        self.arena.node_name(node).cloned().ok_or_else(|| {
                                            DFDLError::internal_invariant_static(
                                                "InfosetArenaSource name_id out of bounds",
                                            )
                                        })?;
                                    return Ok(Some(InfosetEvent::EmptyValue { name }));
                                }
                                ArenaElementState::Nil => {
                                    let name =
                                        self.arena.node_name(node).cloned().ok_or_else(|| {
                                            DFDLError::internal_invariant_static(
                                                "InfosetArenaSource name_id out of bounds",
                                            )
                                        })?;
                                    return Ok(Some(InfosetEvent::NilValue { name }));
                                }
                                ArenaElementState::NoValue => {
                                    let name =
                                        self.arena.node_name(node).cloned().ok_or_else(|| {
                                            DFDLError::internal_invariant_static(
                                                "InfosetArenaSource name_id out of bounds",
                                            )
                                        })?;
                                    let is_nil = node.nil_attribute() == Some(true);
                                    try_push(&mut self.stack, ArenaSourceFrame::Exit(id))?;
                                    if !is_nil {
                                        self.child_ids.clear();
                                        for (cid, _) in self.arena.children(id) {
                                            try_push(&mut self.child_ids, cid)?;
                                        }
                                        for &cid in self.child_ids.iter().rev() {
                                            try_push(
                                                &mut self.stack,
                                                ArenaSourceFrame::Enter(cid),
                                            )?;
                                        }
                                    }
                                    return Ok(Some(InfosetEvent::StartElement { name, is_nil }));
                                }
                            }
                        }
                    }
                }
                2 => {
                    self.phase = 3;
                    return Ok(Some(InfosetEvent::EndDocument));
                }
                _ => return Ok(None),
            }
        }
    }
}
