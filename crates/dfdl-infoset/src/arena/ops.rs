//! Tree-building, hidden-stripping, lookup, mutation, reordering, and subtree-copy methods for [`InfosetArena`].

extern crate alloc;
use alloc::vec::Vec;

use super::{
    encode_flags, encode_location_and_flags, pack_loc_len_and_flags, ArenaChildBatch,
    ArenaElementState, ArenaNameId, ArenaNode, ArenaNodeId, ArenaValue, InfosetArena, ARENA_NONE,
    FLAG_HIDDEN, LOC_LEN_MASK,
};
use crate::events::InfosetEvent;
use crate::tree::bare_local_name;
use crate::value::DfdlValue;
use dfdl_types::error::{DFDLError, DFDLResult};
use dfdl_types::util::try_push;
use dfdl_types::QName;

impl InfosetArena {
    /// Opens a complex (or nilled) container node using a pre-interned [`ArenaNameId`] (zero `Arc` ops).
    #[inline]
    pub fn start_element_id(
        &mut self,
        name_id: ArenaNameId,
        is_hidden: bool,
        nil_attribute: Option<bool>,
    ) -> DFDLResult<ArenaNodeId> {
        // Enforce nesting depth before allocating the node or growing the open stack.
        let next_depth = self.stack.len().saturating_add(1);
        if !self.limits.check_nesting(next_depth) {
            return Err(DFDLError::limit(
                dfdl_types::LimitKind::NestingDepth,
                "Infoset nesting depth limit exceeded",
            ));
        }
        // Reserve stack slot BEFORE allocating/linking the node so OOM leaves arena state atomic.
        self.stack.try_reserve(1).map_err(|_| {
            DFDLError::limit_static(
                dfdl_types::LimitKind::OutOfMemory,
                "InfosetArena stack allocation failed",
            )
        })?;
        // A nilled complex container starts in `Nil` rather than `NoValue`.
        let state = if nil_attribute == Some(true) {
            ArenaElementState::Nil
        } else {
            ArenaElementState::NoValue
        };
        let id = self.alloc_and_link_node(name_id, state, is_hidden, nil_attribute, None)?;
        self.stack.push(id);
        Ok(id)
    }

    /// Opens a complex (or nilled) container node on the active stack and returns its `ArenaNodeId`.
    ///
    /// Checks `ResourceLimits::max_nesting_depth` before allocating and pushes the new node
    /// onto `self.stack` so subsequent insertions become its direct children until
    /// `Self::end_element` is called.
    pub fn start_element(
        &mut self,
        name: QName,
        is_hidden: bool,
        nil_attribute: Option<bool>,
    ) -> DFDLResult<ArenaNodeId> {
        let name_id = self.intern_qname(name)?;
        self.start_element_id(name_id, is_hidden, nil_attribute)
    }

    /// Closes the currently open container on the stack, validating `expected_id` in 1 integer compare.
    #[inline]
    pub fn end_element_id(&mut self, expected_id: ArenaNameId) -> DFDLResult<ArenaNodeId> {
        let id = self.stack.pop().ok_or_else(|| {
            DFDLError::parse_static(
                dfdl_types::ParseKind::InputSourceError,
                "Unexpected EndElement event",
            )
        })?;
        let matches = self.node(id).is_some_and(|n| n.name_id == expected_id);
        if !matches {
            return Err(DFDLError::parse_static(
                dfdl_types::ParseKind::InputSourceError,
                "Mismatched EndElement event QName",
            ));
        }
        Ok(id)
    }

    /// Closes the currently open container on the stack, validating `expected_name`.
    #[inline]
    pub fn end_element(&mut self, expected_name: &QName) -> DFDLResult<ArenaNodeId> {
        // Pop top of stack; an empty stack indicates unbalanced `StartElement`/`EndElement` calls.
        let id = self.stack.pop().ok_or_else(|| {
            DFDLError::parse_static(
                dfdl_types::ParseKind::InputSourceError,
                "Unexpected EndElement event",
            )
        })?;
        // Verify structural pairing against the expected `QName`.
        let matches = self
            .node(id)
            .and_then(|n| self.node_name(n))
            .is_some_and(|qn| qn == expected_name);
        if !matches {
            return Err(DFDLError::parse_static(
                dfdl_types::ParseKind::InputSourceError,
                "Mismatched EndElement event QName",
            ));
        }
        Ok(id)
    }

    /// Updates `(start_bit, bit_length)` on an already inserted `ArenaNodeId`.
    ///
    /// Typically called when closing a complex element once its total parsed bit span is known.
    /// Silently ignores invalid `id` values without panicking.
    ///
    /// # Arguments
    /// - `&mut self`: The arena containing `id`.
    /// - `id`: Handle of the node to annotate.
    /// - `start_bit`: 0-based starting bit position in the bitstream.
    /// - `bit_length`: Total representation length in bits.
    #[inline]
    pub fn set_node_location(&mut self, id: ArenaNodeId, start_bit: usize, bit_length: usize) {
        if let Some(node) = self.nodes.get_mut(id.0 as usize) {
            // Preserve the upper 8-bit `flags` byte while clamping `loc_len` below `LOC_LEN_NONE`.
            let (loc_start, loc_len_and_flags) =
                encode_location_and_flags(Some((start_bit, bit_length)), node.flags());
            node.loc_start = loc_start;
            node.loc_len_and_flags = loc_len_and_flags;
        }
    }

    /// Appends a leaf element with an already-encoded `ArenaElementState` (0 extra heap allocations).
    ///
    /// # Arguments
    /// - `&mut self`: The arena to append to.
    /// - `name`: Qualified element name (`QName`).
    /// - `state`: Pre-encoded `ArenaElementState` (`Value`, `Empty`, `Nil`, `NoValue`, or `Absent`).
    /// - `is_hidden`: `true` if inside a DFDL hidden group.
    /// - `nil_attribute`: Optional explicit `xsi:nil` boolean attribute.
    /// - `location`: Optional `(start_bit, bit_length)` span in 0-based bits.
    ///
    /// # Returns
    /// The `ArenaNodeId` of the appended leaf node.
    ///
    /// # Errors
    /// Propagates `DFDLErrorKind::ImplementationLimit` from `Self::alloc_and_link_node`.
    #[inline]
    pub fn push_leaf_state(
        &mut self,
        name: QName,
        state: ArenaElementState,
        is_hidden: bool,
        nil_attribute: Option<bool>,
        location: Option<(usize, usize)>,
    ) -> DFDLResult<ArenaNodeId> {
        let name_id = self.intern_qname(name)?;
        self.alloc_and_link_node(name_id, state, is_hidden, nil_attribute, location)
    }

    /// Opens a batched child-insertion guard under the currently active container element.
    ///
    /// Pre-checks `ResourceLimits::max_infoset_nodes` and `ARENA_NONE` bounds once, reserves
    /// `expected_count` node slots up front via `try_reserve`, and defers parent/tail link
    /// updates and `visible_nodes` accounting until [`ArenaChildBatch::finish`] or `Drop`.
    ///
    /// # Arguments
    /// - `&mut self`: Arena with an active container element on `self.stack`.
    /// - `expected_count`: Maximum number of leaf simple elements that may be pushed through
    ///   the returned batch.
    /// - `is_hidden`: `true` if every node pushed in this batch belongs to a DFDL hidden group.
    ///
    /// # Returns
    /// An [`ArenaChildBatch`] guard that commits all pushed siblings on `finish` or `Drop`.
    ///
    /// # Errors
    /// - `DFDLErrorKind::Parse` if no parent container element is currently open on `self.stack`.
    /// - `DFDLErrorKind::ImplementationLimit` if `nodes.len() + expected_count` overflows,
    ///   exceeds `max_infoset_nodes`, reaches `ARENA_NONE`, or `try_reserve` fails.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) (Implementation-Defined Limits)
    #[inline]
    pub fn begin_child_batch(
        &mut self,
        expected_count: usize,
        is_hidden: bool,
    ) -> DFDLResult<ArenaChildBatch<'_>> {
        // Require an open parent container so batch insertion never alters `self.root`.
        let parent_raw = self.stack.last().map(|id| id.0).ok_or_else(|| {
            DFDLError::parse_static(
                dfdl_types::ParseKind::InputSourceError,
                "Cannot open InfosetArena child batch without an active parent",
            )
        })?;
        // Validate total post-batch node count against limits and `ARENA_NONE` sentinel once.
        let end_len = self
            .nodes
            .len()
            .checked_add(expected_count)
            .ok_or_else(|| {
                DFDLError::limit_static(
                    dfdl_types::LimitKind::InfosetNodes,
                    "InfosetArena child batch size overflow",
                )
            })?;
        if !self.limits.check_infoset_nodes(end_len) {
            return Err(DFDLError::limit(
                dfdl_types::LimitKind::InfosetNodes,
                "Infoset node count limit exceeded",
            ));
        }
        if end_len > ARENA_NONE as usize {
            return Err(DFDLError::limit_static(
                dfdl_types::LimitKind::InfosetNodes,
                "InfosetArena node index exceeds ARENA_NONE sentinel bound",
            ));
        }
        let base_raw_id = u32::try_from(self.nodes.len()).map_err(|_| {
            DFDLError::limit_static(
                dfdl_types::LimitKind::InfosetNodes,
                "InfosetArena node index exceeds u32::MAX",
            )
        })?;
        // Fallibly reserve all node slots before modifying or returning the batch guard.
        self.nodes.try_reserve(expected_count).map_err(|_| {
            DFDLError::limit_static(
                dfdl_types::LimitKind::OutOfMemory,
                "InfosetArena node allocation failed",
            )
        })?;
        let prev_last = self
            .nodes
            .get(parent_raw as usize)
            .map_or(ARENA_NONE, |p| p.last_child);
        Ok(ArenaChildBatch {
            arena: self,
            parent_raw,
            prev_last,
            base_raw_id,
            next_raw_id: base_raw_id,
            pushed: 0,
            max_count: expected_count,
            flags: encode_flags(is_hidden, None),
            is_hidden,
            committed: false,
        })
    }

    /// Appends a leaf simple-value element from a pre-interned [`ArenaNameId`] and inline [`ArenaValue`]
    /// with zero heap allocations and zero `Arc` operations.
    #[inline]
    pub fn push_simple_arena_value_id(
        &mut self,
        name_id: ArenaNameId,
        value: ArenaValue,
        is_hidden: bool,
        location: Option<(usize, usize)>,
    ) -> DFDLResult<ArenaNodeId> {
        self.alloc_and_link_node(
            name_id,
            ArenaElementState::Value(value),
            is_hidden,
            None,
            location,
        )
    }

    /// Appends a leaf simple-value element from an inline `ArenaValue` (0 extra heap allocations).
    #[inline]
    pub fn push_simple_arena_value(
        &mut self,
        name: QName,
        value: ArenaValue,
        is_hidden: bool,
        location: Option<(usize, usize)>,
    ) -> DFDLResult<ArenaNodeId> {
        let name_id = self.intern_qname(name)?;
        self.push_simple_arena_value_id(name_id, value, is_hidden, location)
    }

    /// Appends a leaf simple-value element from a borrowed `DfdlValue` using a pre-interned
    /// [`ArenaNameId`], preserving `schema_uid` binding and performing zero `QName` clones.
    #[inline]
    pub fn push_simple_value_id(
        &mut self,
        name_id: ArenaNameId,
        value: &DfdlValue,
        is_hidden: bool,
        location: Option<(usize, usize)>,
    ) -> DFDLResult<ArenaNodeId> {
        let av = self.push_dfdl_value(value)?;
        self.push_simple_arena_value_id(name_id, av, is_hidden, location)
    }

    /// Appends a leaf simple-value element from an owned `DfdlValue`, interning any string/byte slice.
    ///
    /// # Arguments
    /// - `&mut self`: The arena to append to.
    /// - `name`: Qualified element name (`QName`).
    /// - `value`: Borrowed `DfdlValue` whose variable-length data (if any) is copied into `self.bytes`.
    /// - `is_hidden`: `true` if inside a DFDL hidden group.
    /// - `location`: Optional `(start_bit, bit_length)` span in 0-based bits.
    ///
    /// # Returns
    /// The `ArenaNodeId` of the appended simple element node.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if slab interning or node allocation fails.
    #[inline]
    pub fn push_simple_value(
        &mut self,
        name: QName,
        value: &DfdlValue,
        is_hidden: bool,
        location: Option<(usize, usize)>,
    ) -> DFDLResult<ArenaNodeId> {
        let av = self.push_dfdl_value(value)?;
        self.push_simple_arena_value(name, av, is_hidden, location)
    }

    /// Fallibly strips all hidden-group elements (`is_hidden() == true`) in place.
    ///
    /// Short-circuits in O(1) when `Self::any_hidden` is `false`. On OOM while traversing a
    /// container's children, returns `Err(DFDLErrorKind::ImplementationLimit)` without mutating
    /// that container's child links or clearing `Self::any_hidden`, so retries never leak hidden
    /// nodes or silently drop visible siblings.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if the explicit traversal stack fails to grow.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
    pub fn try_strip_hidden_in_place(&mut self) -> DFDLResult<()> {
        // O(1) fast path when no hidden-group element was ever inserted.
        if !self.any_hidden {
            return Ok(());
        }
        let Some(root_id) = self.root else {
            self.visible_nodes = 0;
            self.any_hidden = false;
            return Ok(());
        };
        // If the root itself is hidden, the entire Infoset becomes empty.
        if self.node(root_id).is_some_and(ArenaNode::is_hidden) {
            self.root = None;
            self.visible_nodes = 0;
            self.any_hidden = false;
            return Ok(());
        }
        // Only clear `any_hidden` and update `visible_nodes` once the full walk succeeds.
        let surviving = self.try_strip_hidden_subtree(root_id)?;
        self.visible_nodes = surviving;
        self.any_hidden = false;
        Ok(())
    }

    /// Strips all hidden-group elements (`is_hidden() == true`) in place.
    ///
    /// Best-effort wrapper around [`Self::try_strip_hidden_in_place`]. On OOM, `Self::any_hidden`
    /// remains `true` so subsequent retries still detect hidden subtrees.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
    pub fn strip_hidden_in_place(&mut self) {
        let _ = self.try_strip_hidden_in_place();
    }

    /// Fallibly and iteratively unlinks hidden children under `root_id` and returns surviving count.
    ///
    /// For each popped parent, pushes all non-hidden child IDs onto `stack` before mutating any
    /// `next_sibling`/`first_child`/`last_child` links so an OOM leaves the parent intact.
    fn try_strip_hidden_subtree(&mut self, root_id: ArenaNodeId) -> DFDLResult<usize> {
        let mut stack: Vec<ArenaNodeId> = Vec::new();
        try_push(&mut stack, root_id)?;
        let mut surviving: usize = 0;

        while let Some(parent_id) = stack.pop() {
            surviving = surviving.saturating_add(1);
            // Phase 1 (read-only): push every non-hidden child onto `stack` before mutating links.
            let stack_mark = stack.len();
            let mut scan = self.node(parent_id).map_or(ARENA_NONE, |n| n.first_child);
            while scan != ARENA_NONE {
                let Some(n) = self.nodes.get(scan as usize) else {
                    break;
                };
                let next = n.next_sibling;
                if !n.is_hidden() {
                    if let Err(e) = try_push(&mut stack, ArenaNodeId(scan)) {
                        stack.truncate(stack_mark);
                        return Err(e);
                    }
                }
                scan = next;
            }

            // Phase 2 (infallible rewrite): unlink hidden children and stitch surviving siblings.
            let mut curr = self.node(parent_id).map_or(ARENA_NONE, |n| n.first_child);
            let mut new_first = ARENA_NONE;
            let mut new_last = ARENA_NONE;
            let mut new_count: u32 = 0;
            while curr != ARENA_NONE {
                let (next, hidden) = match self.nodes.get(curr as usize) {
                    Some(n) => (n.next_sibling, n.is_hidden()),
                    None => break,
                };
                if let Some(n) = self.nodes.get_mut(curr as usize) {
                    n.next_sibling = ARENA_NONE;
                }
                if !hidden {
                    if new_first == ARENA_NONE {
                        new_first = curr;
                    } else if let Some(prev) = self.nodes.get_mut(new_last as usize) {
                        prev.next_sibling = curr;
                    }
                    new_last = curr;
                    new_count = new_count.saturating_add(1);
                }
                curr = next;
            }

            if let Some(p) = self.nodes.get_mut(parent_id.0 as usize) {
                p.first_child = new_first;
                p.last_child = new_last;
                p.child_count = new_count;
            }
        }
        Ok(surviving)
    }

    /// Finds the first direct child of `parent` whose interned `QName` equals `name`.
    ///
    /// Performs a zero-allocation linear scan along `parent`'s intrusive sibling chain.
    ///
    /// # Arguments
    /// - `&self`: The arena to query.
    /// - `parent`: Parent container handle whose direct children are inspected.
    /// - `name`: Target qualified element name.
    ///
    /// # Returns
    /// `Some((child_id, child_node))` for the first matching direct child, or `None` if absent.
    #[inline]
    #[must_use]
    pub fn find_child_by_name(
        &self,
        parent: ArenaNodeId,
        name: &QName,
    ) -> Option<(ArenaNodeId, &ArenaNode)> {
        self.children(parent)
            .find(|(_, node)| self.node_name(node) == Some(name))
    }

    /// Finds the first direct child of `parent` whose interned name slot equals `name_id`.
    ///
    /// Compares compact `u32` handles directly without touching `QName` strings or `Arc`s.
    ///
    /// # Arguments
    /// - `&self`: The arena to query.
    /// - `parent`: Parent container handle whose direct children are inspected.
    /// - `name_id`: Pre-interned [`ArenaNameId`] handle to match.
    ///
    /// # Returns
    /// `Some((child_id, child_node))` for the first matching direct child, or `None` if absent.
    #[inline]
    #[must_use]
    pub fn find_child_by_name_id(
        &self,
        parent: ArenaNodeId,
        name_id: ArenaNameId,
    ) -> Option<(ArenaNodeId, &ArenaNode)> {
        self.children(parent)
            .find(|(_, node)| node.name_id == name_id)
    }

    /// Validates that `id` addresses an existing leaf element suitable for scalar mutation.
    #[inline]
    fn validate_leaf_mut_target(&self, id: ArenaNodeId) -> DFDLResult<()> {
        let node = self.node(id).ok_or_else(|| {
            DFDLError::internal_invariant_static("InfosetArena node id out of bounds")
        })?;
        if node.child_count > 0 || node.first_child != ARENA_NONE {
            return Err(DFDLError::internal_invariant_static(
                "Cannot assign scalar value to complex InfosetArena node with children",
            ));
        }
        Ok(())
    }

    /// Replaces the scalar value of an existing leaf node in place.
    ///
    /// Preserves `name_id`, links, `location`, and `is_hidden`, while clearing any prior
    /// `xsi:nil` attribute flags so the node reflects a normal `Value` state.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::InternalInvariant` if `id` is out of bounds or has children.
    #[inline]
    pub fn set_scalar_value(&mut self, id: ArenaNodeId, value: ArenaValue) -> DFDLResult<()> {
        self.validate_leaf_mut_target(id)?;
        let node = self.nodes.get_mut(id.0 as usize).ok_or_else(|| {
            DFDLError::internal_invariant_static("InfosetArena node id out of bounds")
        })?;
        let hidden_flag = node.flags() & FLAG_HIDDEN;
        let loc_len = node.loc_len_and_flags & LOC_LEN_MASK;
        node.state = ArenaElementState::Value(value);
        node.loc_len_and_flags = pack_loc_len_and_flags(loc_len, hidden_flag);
        Ok(())
    }

    /// Interns `s` into the byte slab and assigns it as `ArenaValue::String` on leaf node `id`.
    ///
    /// Validates `id` before appending to the slab so rejected calls do not waste slab space.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::InternalInvariant` if `id` is invalid or has children, or
    /// `DFDLErrorKind::ImplementationLimit` if slab interning fails.
    #[inline]
    pub fn set_str_value(&mut self, id: ArenaNodeId, s: &str) -> DFDLResult<()> {
        self.validate_leaf_mut_target(id)?;
        let span = self.push_str(s)?;
        self.set_scalar_value(id, ArenaValue::String(span))
    }

    /// Interns `bytes` into the byte slab and assigns it as `ArenaValue::HexBinary` on leaf `id`.
    ///
    /// Validates `id` before appending to the slab so rejected calls do not waste slab space.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::InternalInvariant` if `id` is invalid or has children, or
    /// `DFDLErrorKind::ImplementationLimit` if slab interning fails.
    #[inline]
    pub fn set_bytes_value(&mut self, id: ArenaNodeId, bytes: &[u8]) -> DFDLResult<()> {
        self.validate_leaf_mut_target(id)?;
        let span = self.push_bytes(bytes)?;
        self.set_scalar_value(id, ArenaValue::HexBinary(span))
    }

    /// Unlinks direct child `child` from `parent` and subtracts its subtree from `node_count()`.
    ///
    /// Leaf nodes unlink in O(siblings) with zero allocation; complex subtrees count their
    /// removed descendants iteratively using a fallible stack before mutating links so an OOM
    /// leaves the arena completely unchanged.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::InternalInvariant` if `parent` is invalid or `child` is not a
    /// direct child of `parent`, or `DFDLErrorKind::ImplementationLimit` if counting a complex
    /// subtree fails to allocate its traversal stack.
    pub fn unlink_child(&mut self, parent: ArenaNodeId, child: ArenaNodeId) -> DFDLResult<()> {
        let mut curr = self
            .node(parent)
            .ok_or_else(|| {
                DFDLError::internal_invariant_static("InfosetArena parent node id out of bounds")
            })?
            .first_child;
        // Locate `child` and its immediate predecessor along `parent`'s sibling chain.
        let mut prev_raw = ARENA_NONE;
        let mut found_next = ARENA_NONE;
        let mut found = false;
        while curr != ARENA_NONE {
            let Some(n) = self.nodes.get(curr as usize) else {
                break;
            };
            if curr == child.0 {
                found_next = n.next_sibling;
                found = true;
                break;
            }
            prev_raw = curr;
            curr = n.next_sibling;
        }
        if !found {
            return Err(DFDLError::internal_invariant_static(
                "InfosetArena node is not a direct child of the given parent",
            ));
        }

        // Compute removed subtree size before mutating links so OOM stays atomic.
        let removed_count = self.count_subtree_nodes(child)?;

        // Stitch predecessor (or parent head) past `child` and update `last_child` / `child_count`.
        if prev_raw == ARENA_NONE {
            if let Some(p) = self.nodes.get_mut(parent.0 as usize) {
                p.first_child = found_next;
            }
        } else if let Some(prev) = self.nodes.get_mut(prev_raw as usize) {
            prev.next_sibling = found_next;
        }
        if let Some(p) = self.nodes.get_mut(parent.0 as usize) {
            if p.last_child == child.0 {
                p.last_child = prev_raw;
            }
            p.child_count = p.child_count.saturating_sub(1);
        }
        if let Some(c) = self.nodes.get_mut(child.0 as usize) {
            c.parent = ARENA_NONE;
            c.next_sibling = ARENA_NONE;
        }
        self.visible_nodes = self.visible_nodes.saturating_sub(removed_count);
        Ok(())
    }

    /// Counts all nodes in the subtree rooted at `root_id` iteratively (zero alloc for leaves).
    fn count_subtree_nodes(&self, root_id: ArenaNodeId) -> DFDLResult<usize> {
        let root_node = self.node(root_id).ok_or_else(|| {
            DFDLError::internal_invariant_static("InfosetArena node id out of bounds")
        })?;
        if root_node.first_child == ARENA_NONE {
            return Ok(1);
        }
        let mut stack = Vec::new();
        try_push(&mut stack, root_id)?;
        let mut count: usize = 0;
        while let Some(id) = stack.pop() {
            count = count.saturating_add(1);
            for (cid, _) in self.children(id) {
                try_push(&mut stack, cid)?;
            }
        }
        Ok(count)
    }

    /// Re-interns any slab-backed bytes of `value` from `self` into `dst`.
    #[inline]
    fn clone_value_into(
        &self,
        value: ArenaValue,
        dst: &mut InfosetArena,
    ) -> DFDLResult<ArenaValue> {
        match value {
            ArenaValue::String(sp) => Ok(ArenaValue::String(dst.push_bytes(self.bytes_span(sp))?)),
            ArenaValue::HexBinary(sp) => {
                Ok(ArenaValue::HexBinary(dst.push_bytes(self.bytes_span(sp))?))
            }
            ArenaValue::DateTimeRaw(sp) => Ok(ArenaValue::DateTimeRaw(
                dst.push_bytes(self.bytes_span(sp))?,
            )),
            ArenaValue::DateRaw(sp) => {
                Ok(ArenaValue::DateRaw(dst.push_bytes(self.bytes_span(sp))?))
            }
            ArenaValue::TimeRaw(sp) => {
                Ok(ArenaValue::TimeRaw(dst.push_bytes(self.bytes_span(sp))?))
            }
            ArenaValue::Decimal(sp) => {
                Ok(ArenaValue::Decimal(dst.push_bytes(self.bytes_span(sp))?))
            }
            inline => Ok(inline),
        }
    }

    /// Resolves `name_id` from `self` into `dst`, reusing the slot directly when both arenas
    /// share the same non-zero `schema_uid`.
    #[inline]
    fn map_name_id_into(
        &self,
        name_id: ArenaNameId,
        dst: &mut InfosetArena,
    ) -> DFDLResult<ArenaNameId> {
        if self.schema_uid != 0
            && self.schema_uid == dst.schema_uid
            && (name_id.0 as usize) < dst.names.len()
        {
            return Ok(name_id);
        }
        let qn = self.name(name_id).cloned().ok_or_else(|| {
            DFDLError::internal_invariant_static("InfosetArena name_id out of bounds")
        })?;
        dst.intern_qname(qn)
    }

    /// Iteratively copies the subtree rooted at `src_id` into `dst` (at `dst`'s open parent or root).
    ///
    /// Re-interns slab-backed bytes into `dst`, preserves `state` (including complex `NoValue`
    /// with `xsi:nil="true"`), `is_hidden`, `nil_attribute`, and `location`, and enforces
    /// `dst.limits()`. On error, `dst` is rolled back to its entry checkpoint.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::InternalInvariant` if `src_id` or linked children are invalid,
    /// or `DFDLErrorKind::ImplementationLimit` / `Parse` from `dst`'s limits and slab insertion.
    pub fn copy_subtree_into(
        &self,
        src_id: ArenaNodeId,
        dst: &mut InfosetArena,
    ) -> DFDLResult<ArenaNodeId> {
        let cp = dst.checkpoint();
        let res = self.copy_subtree_into_inner(src_id, dst);
        if res.is_err() {
            dst.rollback(cp);
        }
        res
    }

    /// Inner iterative implementation of [`Self::copy_subtree_into`].
    fn copy_subtree_into_inner(
        &self,
        src_id: ArenaNodeId,
        dst: &mut InfosetArena,
    ) -> DFDLResult<ArenaNodeId> {
        enum CopyFrame {
            Enter(ArenaNodeId),
            Exit(ArenaNameId),
        }
        let mut work: Vec<CopyFrame> = Vec::new();
        let mut child_ids: Vec<ArenaNodeId> = Vec::new();
        try_push(&mut work, CopyFrame::Enter(src_id))?;
        let mut copied_root: Option<ArenaNodeId> = None;

        while let Some(frame) = work.pop() {
            match frame {
                CopyFrame::Exit(dst_name_id) => {
                    dst.end_element_id(dst_name_id)?;
                }
                CopyFrame::Enter(src_cur) => {
                    let src_node = self.node(src_cur).ok_or_else(|| {
                        DFDLError::internal_invariant_static("InfosetArena node id out of bounds")
                    })?;
                    let dst_name_id = self.map_name_id_into(src_node.name_id, dst)?;
                    let dst_state = match src_node.state {
                        ArenaElementState::Value(v) => {
                            ArenaElementState::Value(self.clone_value_into(v, dst)?)
                        }
                        other => other,
                    };
                    let is_hidden = src_node.is_hidden();
                    let nil_attr = src_node.nil_attribute();
                    let location = src_node.location();
                    let is_leaf = src_node.first_child == ARENA_NONE
                        && !matches!(dst_state, ArenaElementState::NoValue);

                    if is_leaf {
                        let new_id = dst.alloc_and_link_node(
                            dst_name_id,
                            dst_state,
                            is_hidden,
                            nil_attr,
                            location,
                        )?;
                        if copied_root.is_none() {
                            copied_root = Some(new_id);
                        }
                        continue;
                    }

                    let new_id = dst.start_element_id(dst_name_id, is_hidden, nil_attr)?;
                    if copied_root.is_none() {
                        copied_root = Some(new_id);
                    }
                    if let Some((s, l)) = location {
                        dst.set_node_location(new_id, s, l);
                    }
                    if let Some(n) = dst.nodes.get_mut(new_id.0 as usize) {
                        n.state = dst_state;
                    }
                    try_push(&mut work, CopyFrame::Exit(dst_name_id))?;
                    child_ids.clear();
                    for (cid, _) in self.children(src_cur) {
                        try_push(&mut child_ids, cid)?;
                    }
                    for &cid in child_ids.iter().rev() {
                        try_push(&mut work, CopyFrame::Enter(cid))?;
                    }
                }
            }
        }
        copied_root.ok_or_else(|| {
            DFDLError::internal_invariant_static("InfosetArena copy_subtree_into produced no root")
        })
    }

    /// Returns a read-only slice of currently open container node handles (root at index `0`).
    #[inline]
    #[must_use]
    pub fn open_stack(&self) -> &[ArenaNodeId] {
        self.stack.as_slice()
    }

    /// Returns the most recently inserted child under the open container, or the root when closed.
    #[inline]
    #[must_use]
    pub fn last_child_id(&self) -> Option<ArenaNodeId> {
        if let Some(&pid) = self.stack.last() {
            let last = self.node(pid)?.last_child;
            (last != ARENA_NONE).then_some(ArenaNodeId(last))
        } else {
            self.root
        }
    }

    /// Updates `(start_bit, bit_length)` on the most recently inserted element (no-op if empty).
    #[inline]
    pub fn set_last_element_location(&mut self, start_bit: usize, bit_length: usize) {
        if let Some(id) = self.last_child_id() {
            self.set_node_location(id, start_bit, bit_length);
        }
    }

    /// Returns the direct child count of the active parent container (or root when closed).
    ///
    /// Matches `InfosetBuilder::current_child_count` identically.
    #[inline]
    #[must_use]
    pub fn current_child_count(&self) -> usize {
        if let Some(&pid) = self.stack.last() {
            self.node(pid).map_or(0, |n| n.child_count as usize)
        } else if let Some(root_id) = self.root {
            self.node(root_id).map_or(0, |n| n.child_count as usize)
        } else {
            0
        }
    }

    /// Counts direct children matching `name` (namespace + bare local name) and `is_hidden`.
    ///
    /// Matches `InfosetBuilder::count_child_occurrences_qname` identically.
    #[must_use]
    pub fn count_child_occurrences_qname(&self, name: &QName, is_hidden: bool) -> usize {
        let target_local = bare_local_name(&name.local_name);
        let matches_node = |node: &ArenaNode| -> bool {
            node.is_hidden() == is_hidden
                && self.node_name(node).is_some_and(|qn| {
                    qn.namespace == name.namespace
                        && bare_local_name(&qn.local_name) == target_local
                })
        };
        if let Some(&pid) = self.stack.last() {
            self.children(pid).filter(|(_, n)| matches_node(n)).count()
        } else if let Some(root_id) = self.root {
            usize::from(self.node(root_id).is_some_and(matches_node))
        } else {
            0
        }
    }

    /// Stably reorders direct children from `start_index..` of the active container by
    /// `(namespace, bare_local_name)` order in `schema_names` (§14.3).
    pub fn reorder_children_qname_from(
        &mut self,
        start_index: usize,
        schema_names: &[(Option<&str>, &str)],
    ) -> DFDLResult<()> {
        let parent_id = match self.stack.last().copied().or(self.root) {
            Some(id) => id,
            None => return Ok(()),
        };
        let total = self.node(parent_id).map_or(0, |p| p.child_count as usize);
        if start_index >= total || total.saturating_sub(start_index) <= 1 {
            return Ok(());
        }
        let mut prefix_tail = ARENA_NONE;
        let mut curr = self.node(parent_id).map_or(ARENA_NONE, |p| p.first_child);
        let mut idx: usize = 0;
        let mut tail_ids: Vec<u32> = Vec::new();
        while curr != ARENA_NONE {
            let next = self
                .nodes
                .get(curr as usize)
                .map_or(ARENA_NONE, |n| n.next_sibling);
            if idx < start_index {
                prefix_tail = curr;
            } else {
                try_push(&mut tail_ids, curr)?;
            }
            curr = next;
            idx = idx.saturating_add(1);
        }
        if tail_ids.len() <= 1 {
            return Ok(());
        }
        tail_ids.sort_by_key(|&raw_id| {
            let Some(node) = self.nodes.get(raw_id as usize) else {
                return usize::MAX;
            };
            let Some(qn) = self.node_name(node) else {
                return usize::MAX;
            };
            let local = bare_local_name(&qn.local_name);
            let c_ns = qn.namespace.as_deref();
            schema_names
                .iter()
                .position(|&(s_ns, s_local)| {
                    bare_local_name(s_local) == local
                        && match (s_ns, c_ns) {
                            (Some(a), Some(b)) => a == b,
                            (None, None) => true,
                            _ => false,
                        }
                })
                .unwrap_or(usize::MAX)
        });
        // Re-stitch intrusive sibling links for the reordered suffix.
        let Some(&new_suffix_head) = tail_ids.first() else {
            return Ok(());
        };
        if prefix_tail == ARENA_NONE {
            if let Some(p) = self.nodes.get_mut(parent_id.0 as usize) {
                p.first_child = new_suffix_head;
            }
        } else if let Some(prev) = self.nodes.get_mut(prefix_tail as usize) {
            prev.next_sibling = new_suffix_head;
        }
        for pair in tail_ids.windows(2) {
            if let [a, b] = *pair {
                if let Some(na) = self.nodes.get_mut(a as usize) {
                    na.next_sibling = b;
                }
            }
        }
        if let Some(&new_last) = tail_ids.last() {
            if let Some(nl) = self.nodes.get_mut(new_last as usize) {
                nl.next_sibling = ARENA_NONE;
            }
            if let Some(p) = self.nodes.get_mut(parent_id.0 as usize) {
                p.last_child = new_last;
            }
        }
        Ok(())
    }

    /// Processes a streaming [`InfosetEvent`] with an explicit hidden-group origin flag (§14.5).
    pub fn push_event_with_hidden(
        &mut self,
        event: InfosetEvent,
        is_hidden: bool,
    ) -> DFDLResult<()> {
        match event {
            InfosetEvent::StartDocument | InfosetEvent::EndDocument => Ok(()),
            InfosetEvent::StartElement { name, is_nil } => {
                self.start_element(name, is_hidden, is_nil.then_some(true))?;
                Ok(())
            }
            InfosetEvent::EndElement { name } => {
                self.end_element(&name)?;
                Ok(())
            }
            InfosetEvent::SimpleValue { name, value } => {
                self.push_simple_value(name, &value, is_hidden, None)?;
                Ok(())
            }
            InfosetEvent::EmptyValue { name } => {
                self.push_leaf_state(name, ArenaElementState::Empty, is_hidden, None, None)?;
                Ok(())
            }
            InfosetEvent::NilValue { name } => {
                self.push_leaf_state(name, ArenaElementState::Nil, is_hidden, None, None)?;
                Ok(())
            }
        }
    }
}
