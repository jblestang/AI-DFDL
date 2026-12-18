//! Flat, reusable arena representation ([`InfosetArena`]) for zero-allocation DFDL Infoset parsing and unparsing.
//!
//! # Architecture Role
//! Provides a contiguous flat `Vec<ArenaNode>` + `Vec<u8>` slab alternative to heap-allocated
//! [`super::tree::InfosetDocument`] trees:
//! - Eliminates per-element `Vec<InfosetNode>` allocations, per-scalar `String` / `Vec<u8>`
//!   buffer allocations (`push_str`, `push_bytes`), and recursive `drop_glue` traversals.
//! - Uses `u32` intrusive child/sibling indices (`ARENA_NONE` sentinel) so `InfosetArena::reset`
//!   clears length in O(1) while retaining 100% of allocated node, byte-slab, and stack capacity
//!   across repeated parses.
//! - Preserves 100% semantic equivalence with [`super::tree::InfosetDocument`] via lossless
//!   `from_document` / `ingest_document` and `to_document` conversions.
//!
//! # Key Invariants
//! - `size_of::<ArenaValue>() <= 24`, `size_of::<ArenaElementState>() <= 24`, and
//!   `size_of::<ArenaNode>() <= 80` are enforced at compile time.
//! - Zero `unsafe`, zero panics (`try_reserve`, `.get()`, saturating/checked arithmetic) under
//!   `#![no_std]` + `alloc`.
//! - Every insertion validates `ResourceLimits::max_infoset_nodes` and `ResourceLimits::max_nesting_depth`.
//! - [`InfosetArena::any_hidden`] allows `strip_hidden_in_place` to short-circuit in O(1) when
//!   no hidden-group elements were inserted.
//!
//! # Normative References
//! - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (Infoset Element Information Items)
//! - [DFDL 1.0 §4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570054) (Document Information Item)
//! - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Points of Uncertainty)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)

extern crate alloc;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use super::calendar::{
    BinaryDate, BinaryDateTime, BinaryTime, CalendarDate, CalendarDateTime, CalendarTime,
};
use super::state::ElementState;
use super::tree::{InfosetDocument, InfosetElement, InfosetNode};
use super::value::DfdlValue;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::limits::ResourceLimits;
use crate::types::QName;
use crate::util::{try_extend_from_slice, try_push};

/// Sentinel index indicating an absent parent, child, or sibling link in [`ArenaNode`].
pub const ARENA_NONE: u32 = u32::MAX;

/// Sentinel location value encoding `location == None` in [`ArenaNode`].
const LOC_NONE: u64 = u64::MAX;

const FLAG_HIDDEN: u8 = 1 << 0;
const FLAG_HAS_NIL_ATTR: u8 = 1 << 1;
const FLAG_NIL_ATTR_VAL: u8 = 1 << 2;

/// Dense 32-bit node handle inside an [`InfosetArena`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ArenaNodeId(pub u32);

/// Byte slice span inside [`InfosetArena::bytes`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ArenaBytesSpan {
    /// 0-based byte offset within the arena's byte slab.
    pub offset: u32,
    /// Byte length of the slice.
    pub len: u32,
}

/// Compact `Copy` scalar value stored inline inside an [`ArenaNode`] or referencing the byte slab.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ArenaValue {
    /// Slab-backed UTF-8 string (`xs:string`).
    String(ArenaBytesSpan),
    /// 32-bit signed integer (`xs:int`).
    Int(i32),
    /// 64-bit signed integer (`xs:long`).
    Long(i64),
    /// 16-bit signed integer (`xs:short`).
    Short(i16),
    /// 8-bit signed integer (`xs:byte`).
    Byte(i8),
    /// 64-bit unsigned integer (`xs:unsignedLong`).
    UnsignedLong(u64),
    /// 32-bit unsigned integer (`xs:unsignedInt`).
    UnsignedInt(u32),
    /// 16-bit unsigned integer (`xs:unsignedShort`).
    UnsignedShort(u16),
    /// 8-bit unsigned integer (`xs:unsignedByte`).
    UnsignedByte(u8),
    /// Logical boolean (`xs:boolean`).
    Boolean(bool),
    /// 32-bit IEEE-754 float (`xs:float`).
    Float(f32),
    /// 64-bit IEEE-754 double (`xs:double`).
    Double(f64),
    /// Slab-backed raw octets (`xs:hexBinary`).
    HexBinary(ArenaBytesSpan),
    /// Compact 16-byte binary `xs:dateTime`.
    DateTime(BinaryDateTime),
    /// Compact 8-byte binary `xs:date`.
    Date(BinaryDate),
    /// Compact 12-byte binary `xs:time`.
    Time(BinaryTime),
    /// Slab-backed non-canonical `xs:dateTime` fallback string.
    DateTimeRaw(ArenaBytesSpan),
    /// Slab-backed non-canonical `xs:date` fallback string.
    DateRaw(ArenaBytesSpan),
    /// Slab-backed non-canonical `xs:time` fallback string.
    TimeRaw(ArenaBytesSpan),
    /// Slab-backed canonical decimal lexical string (`xs:decimal`, `xs:integer`).
    Decimal(ArenaBytesSpan),
}

/// Compact `Copy` element presence/value state stored inside [`ArenaNode`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ArenaElementState {
    /// Element carries a typed scalar value.
    Value(ArenaValue),
    /// Element has empty representation (`ElementState::Empty`).
    Empty,
    /// Element is nilled (`ElementState::Nil`).
    Nil,
    /// Complex element container (`ElementState::NoValue`).
    NoValue,
    /// Absent optional occurrence (`ElementState::Absent`).
    Absent,
}

/// Flat Infoset element node stored contiguously inside [`InfosetArena::nodes`].
#[derive(Debug, Clone, PartialEq)]
pub struct ArenaNode {
    /// Qualified element name (8-byte `Arc<QNameInner>` handle).
    pub name: QName,
    /// Semantic value or container state.
    pub state: ArenaElementState,
    /// Index of enclosing parent node, or [`ARENA_NONE`] at the root.
    pub parent: u32,
    /// Index of the first direct child node, or [`ARENA_NONE`] when childless.
    pub first_child: u32,
    /// Index of the last direct child node, or [`ARENA_NONE`] when childless.
    pub last_child: u32,
    /// Index of the next sibling sharing `parent`, or [`ARENA_NONE`] at the tail.
    pub next_sibling: u32,
    /// Number of direct children currently linked under this node.
    pub child_count: u32,
    /// 0-based start bit position, or `u64::MAX` when location metadata is absent.
    pub loc_start: u64,
    /// Bit length of this element's representation, or `u64::MAX` when absent.
    pub loc_len: u64,
    /// Packed `is_hidden` and `nil_attribute` flags.
    pub flags: u8,
}

const _: () = assert!(core::mem::size_of::<ArenaValue>() <= 24);
const _: () = assert!(core::mem::size_of::<ArenaElementState>() <= 24);
const _: () = assert!(core::mem::size_of::<ArenaNode>() <= 80);

#[inline]
const fn encode_flags(is_hidden: bool, nil_attribute: Option<bool>) -> u8 {
    let mut f = if is_hidden { FLAG_HIDDEN } else { 0 };
    if let Some(v) = nil_attribute {
        f |= FLAG_HAS_NIL_ATTR;
        if v {
            f |= FLAG_NIL_ATTR_VAL;
        }
    }
    f
}

impl ArenaNode {
    /// Returns `true` if this element originated in a DFDL hidden group.
    #[inline]
    #[must_use]
    pub const fn is_hidden(&self) -> bool {
        (self.flags & FLAG_HIDDEN) != 0
    }

    /// Returns explicit `xsi:nil` attribute state (`Some(bool)` or `None`).
    #[inline]
    #[must_use]
    pub const fn nil_attribute(&self) -> Option<bool> {
        if (self.flags & FLAG_HAS_NIL_ATTR) != 0 {
            Some((self.flags & FLAG_NIL_ATTR_VAL) != 0)
        } else {
            None
        }
    }

    /// Returns the optional `(start_bit, bit_length)` span when recorded.
    #[inline]
    #[must_use]
    pub fn location(&self) -> Option<(usize, usize)> {
        if self.loc_start == LOC_NONE || self.loc_len == LOC_NONE {
            None
        } else {
            Some((
                usize::try_from(self.loc_start).unwrap_or(usize::MAX),
                usize::try_from(self.loc_len).unwrap_or(usize::MAX),
            ))
        }
    }
}

/// O(1) snapshot marker for speculative [`InfosetArena`] rollback at Points of Uncertainty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArenaCheckpoint {
    nodes_len: usize,
    bytes_len: usize,
    stack_len: usize,
    root: Option<ArenaNodeId>,
    visible_nodes: usize,
    any_hidden: bool,
    top_parent_id: Option<ArenaNodeId>,
    top_first_child: u32,
    top_last_child: u32,
    top_child_count: u32,
    top_prev_last_next_sibling: u32,
}

/// Zero-allocation iterator over the direct children of an [`ArenaNode`].
pub struct ArenaChildIter<'a> {
    arena: &'a InfosetArena,
    curr: u32,
}

impl<'a> Iterator for ArenaChildIter<'a> {
    type Item = (ArenaNodeId, &'a ArenaNode);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.curr == ARENA_NONE {
            return None;
        }
        let id = ArenaNodeId(self.curr);
        let node = self.arena.nodes.get(self.curr as usize)?;
        self.curr = node.next_sibling;
        Some((id, node))
    }
}

/// Reusable contiguous arena holding a DFDL Infoset tree with zero steady-state heap churn.
#[derive(Debug, Clone)]
pub struct InfosetArena {
    limits: ResourceLimits,
    nodes: Vec<ArenaNode>,
    bytes: Vec<u8>,
    root: Option<ArenaNodeId>,
    stack: Vec<ArenaNodeId>,
    visible_nodes: usize,
    any_hidden: bool,
}

impl Default for InfosetArena {
    fn default() -> Self {
        Self::new()
    }
}

impl InfosetArena {
    /// Creates an empty [`InfosetArena`] with default [`ResourceLimits`].
    #[inline]
    #[must_use]
    pub fn new() -> Self {
        Self {
            limits: ResourceLimits::default(),
            nodes: Vec::new(),
            bytes: Vec::new(),
            root: None,
            stack: Vec::new(),
            visible_nodes: 0,
            any_hidden: false,
        }
    }

    /// Creates an empty [`InfosetArena`] governed by explicit [`ResourceLimits`].
    #[inline]
    #[must_use]
    pub fn with_limits(limits: ResourceLimits) -> Self {
        Self {
            limits,
            nodes: Vec::new(),
            bytes: Vec::new(),
            root: None,
            stack: Vec::new(),
            visible_nodes: 0,
            any_hidden: false,
        }
    }

    /// Pre-allocates backing capacity for `nodes_cap` nodes and `bytes_cap` slab bytes.
    #[must_use]
    pub fn with_capacity(nodes_cap: usize, bytes_cap: usize) -> Self {
        Self {
            limits: ResourceLimits::default(),
            nodes: Vec::with_capacity(nodes_cap),
            bytes: Vec::with_capacity(bytes_cap),
            root: None,
            stack: Vec::with_capacity(8),
            visible_nodes: 0,
            any_hidden: false,
        }
    }

    /// Clears all nodes and slab bytes in O(1) while retaining allocated vector capacities.
    #[inline]
    pub fn reset(&mut self) {
        self.nodes.clear();
        self.bytes.clear();
        self.stack.clear();
        self.root = None;
        self.visible_nodes = 0;
        self.any_hidden = false;
    }

    /// Returns configured resource bounds.
    #[inline]
    #[must_use]
    pub const fn limits(&self) -> ResourceLimits {
        self.limits
    }

    /// Updates configured resource bounds without releasing existing capacity.
    #[inline]
    pub fn set_limits(&mut self, limits: ResourceLimits) {
        self.limits = limits;
    }

    /// Ensures additional capacity for `extra_nodes` and `extra_bytes` fallibly.
    #[inline]
    pub fn reserve_additional(&mut self, extra_nodes: usize, extra_bytes: usize) -> DFDLResult<()> {
        if extra_nodes > 0 {
            self.nodes.try_reserve(extra_nodes).map_err(|_| {
                DFDLError::new_static(
                    DFDLErrorKind::ImplementationLimit,
                    "InfosetArena node capacity allocation failed",
                )
            })?;
        }
        if extra_bytes > 0 {
            self.bytes.try_reserve(extra_bytes).map_err(|_| {
                DFDLError::new_static(
                    DFDLErrorKind::ImplementationLimit,
                    "InfosetArena byte slab allocation failed",
                )
            })?;
        }
        Ok(())
    }

    /// Returns the root [`ArenaNodeId`], if populated.
    #[inline]
    #[must_use]
    pub const fn root(&self) -> Option<ArenaNodeId> {
        self.root
    }

    /// Returns the count of visible (surviving) element nodes in this arena.
    #[inline]
    #[must_use]
    pub const fn node_count(&self) -> usize {
        self.visible_nodes
    }

    /// Returns the current allocated node vector capacity (useful for allocation stability tests).
    #[inline]
    #[must_use]
    pub const fn nodes_capacity(&self) -> usize {
        self.nodes.capacity()
    }

    /// Returns the current allocated byte-slab capacity.
    #[inline]
    #[must_use]
    pub const fn bytes_capacity(&self) -> usize {
        self.bytes.capacity()
    }

    /// Returns the number of initialized bytes currently stored in [`Self::bytes`].
    #[inline]
    #[must_use]
    pub const fn bytes_len(&self) -> usize {
        self.bytes.len()
    }

    /// Borrows the entire backing byte slab slice for direct span decoding during arena unparsing.
    #[inline]
    #[must_use]
    pub fn bytes_slab(&self) -> &[u8] {
        self.bytes.as_slice()
    }

    /// Returns an immutable reference to `id`, if valid.
    #[inline]
    #[must_use]
    pub fn node(&self, id: ArenaNodeId) -> Option<&ArenaNode> {
        self.nodes.get(id.0 as usize)
    }

    /// Iterates directly over children of `id` without allocating.
    #[inline]
    #[must_use]
    pub fn children(&self, id: ArenaNodeId) -> ArenaChildIter<'_> {
        let first = self.node(id).map_or(ARENA_NONE, |n| n.first_child);
        ArenaChildIter {
            arena: self,
            curr: first,
        }
    }

    /// Borrows a byte slice stored inside [`Self::bytes`].
    #[inline]
    #[must_use]
    pub fn bytes_span(&self, span: ArenaBytesSpan) -> &[u8] {
        let start = span.offset as usize;
        let end = start.saturating_add(span.len as usize);
        self.bytes.get(start..end).unwrap_or(&[])
    }

    /// Borrows a UTF-8 string stored inside [`Self::bytes`].
    #[inline]
    #[must_use]
    pub fn str_span(&self, span: ArenaBytesSpan) -> &str {
        core::str::from_utf8(self.bytes_span(span)).unwrap_or("")
    }

    /// Appends raw bytes into the internal slab and returns their [`ArenaBytesSpan`].
    #[inline]
    pub fn push_bytes(&mut self, data: &[u8]) -> DFDLResult<ArenaBytesSpan> {
        let offset = u32::try_from(self.bytes.len()).map_err(|_| {
            DFDLError::new_static(
                DFDLErrorKind::ImplementationLimit,
                "InfosetArena byte slab offset exceeds u32::MAX",
            )
        })?;
        let len = u32::try_from(data.len()).map_err(|_| {
            DFDLError::new_static(
                DFDLErrorKind::ImplementationLimit,
                "InfosetArena value byte length exceeds u32::MAX",
            )
        })?;
        try_extend_from_slice(&mut self.bytes, data)?;
        Ok(ArenaBytesSpan { offset, len })
    }

    /// Appends a UTF-8 string into the internal slab and returns its [`ArenaBytesSpan`].
    #[inline]
    pub fn push_str(&mut self, s: &str) -> DFDLResult<ArenaBytesSpan> {
        self.push_bytes(s.as_bytes())
    }

    /// Converts an owned [`DfdlValue`] into an [`ArenaValue`], copying variable-length payloads
    /// into the internal byte slab.
    pub fn push_dfdl_value(&mut self, val: &DfdlValue) -> DFDLResult<ArenaValue> {
        match val {
            DfdlValue::String(s) => Ok(ArenaValue::String(self.push_str(s)?)),
            DfdlValue::Int(v) => Ok(ArenaValue::Int(*v)),
            DfdlValue::Long(v) => Ok(ArenaValue::Long(*v)),
            DfdlValue::Short(v) => Ok(ArenaValue::Short(*v)),
            DfdlValue::Byte(v) => Ok(ArenaValue::Byte(*v)),
            DfdlValue::UnsignedLong(v) => Ok(ArenaValue::UnsignedLong(*v)),
            DfdlValue::UnsignedInt(v) => Ok(ArenaValue::UnsignedInt(*v)),
            DfdlValue::UnsignedShort(v) => Ok(ArenaValue::UnsignedShort(*v)),
            DfdlValue::UnsignedByte(v) => Ok(ArenaValue::UnsignedByte(*v)),
            DfdlValue::Boolean(v) => Ok(ArenaValue::Boolean(*v)),
            DfdlValue::Float(v) => Ok(ArenaValue::Float(*v)),
            DfdlValue::Double(v) => Ok(ArenaValue::Double(*v)),
            DfdlValue::HexBinary(b) => Ok(ArenaValue::HexBinary(self.push_bytes(b)?)),
            DfdlValue::DateTime(dt) => match dt {
                CalendarDateTime::Binary(b) => Ok(ArenaValue::DateTime(*b)),
                CalendarDateTime::Raw(r) => Ok(ArenaValue::DateTimeRaw(self.push_str(r)?)),
            },
            DfdlValue::Date(d) => match d {
                CalendarDate::Binary(b) => Ok(ArenaValue::Date(*b)),
                CalendarDate::Raw(r) => Ok(ArenaValue::DateRaw(self.push_str(r)?)),
            },
            DfdlValue::Time(t) => match t {
                CalendarTime::Binary(b) => Ok(ArenaValue::Time(*b)),
                CalendarTime::Raw(r) => Ok(ArenaValue::TimeRaw(self.push_str(r)?)),
            },
            DfdlValue::Decimal(s) => Ok(ArenaValue::Decimal(self.push_str(s)?)),
        }
    }

    /// Reconstructs an owned [`DfdlValue`] from an [`ArenaValue`].
    #[must_use]
    pub fn to_dfdl_value(&self, val: &ArenaValue) -> DfdlValue {
        match *val {
            ArenaValue::String(sp) => DfdlValue::String(String::from(self.str_span(sp))),
            ArenaValue::Int(v) => DfdlValue::Int(v),
            ArenaValue::Long(v) => DfdlValue::Long(v),
            ArenaValue::Short(v) => DfdlValue::Short(v),
            ArenaValue::Byte(v) => DfdlValue::Byte(v),
            ArenaValue::UnsignedLong(v) => DfdlValue::UnsignedLong(v),
            ArenaValue::UnsignedInt(v) => DfdlValue::UnsignedInt(v),
            ArenaValue::UnsignedShort(v) => DfdlValue::UnsignedShort(v),
            ArenaValue::UnsignedByte(v) => DfdlValue::UnsignedByte(v),
            ArenaValue::Boolean(v) => DfdlValue::Boolean(v),
            ArenaValue::Float(v) => DfdlValue::Float(v),
            ArenaValue::Double(v) => DfdlValue::Double(v),
            ArenaValue::HexBinary(sp) => DfdlValue::HexBinary(self.bytes_span(sp).to_vec()),
            ArenaValue::DateTime(b) => DfdlValue::DateTime(CalendarDateTime::Binary(b)),
            ArenaValue::Date(b) => DfdlValue::Date(CalendarDate::Binary(b)),
            ArenaValue::Time(b) => DfdlValue::Time(CalendarTime::Binary(b)),
            ArenaValue::DateTimeRaw(sp) => {
                DfdlValue::DateTime(CalendarDateTime::Raw(Box::from(self.str_span(sp))))
            }
            ArenaValue::DateRaw(sp) => DfdlValue::Date(CalendarDate::Raw(Box::from(self.str_span(sp)))),
            ArenaValue::TimeRaw(sp) => DfdlValue::Time(CalendarTime::Raw(Box::from(self.str_span(sp)))),
            ArenaValue::Decimal(sp) => DfdlValue::Decimal(String::from(self.str_span(sp))),
        }
    }

    /// Captures an O(1) rollback checkpoint covering nodes, slab bytes, stack, and active parent links.
    #[inline]
    #[must_use]
    pub fn checkpoint(&self) -> ArenaCheckpoint {
        let top_parent_id = self.stack.last().copied();
        let (top_first_child, top_last_child, top_child_count, top_prev_last_next_sibling) =
            match top_parent_id.and_then(|pid| self.node(pid)) {
                Some(p) => {
                    let prev_next = if p.last_child != ARENA_NONE {
                        self.nodes
                            .get(p.last_child as usize)
                            .map_or(ARENA_NONE, |last| last.next_sibling)
                    } else {
                        ARENA_NONE
                    };
                    (p.first_child, p.last_child, p.child_count, prev_next)
                }
                None => (ARENA_NONE, ARENA_NONE, 0, ARENA_NONE),
            };
        ArenaCheckpoint {
            nodes_len: self.nodes.len(),
            bytes_len: self.bytes.len(),
            stack_len: self.stack.len(),
            root: self.root,
            visible_nodes: self.visible_nodes,
            any_hidden: self.any_hidden,
            top_parent_id,
            top_first_child,
            top_last_child,
            top_child_count,
            top_prev_last_next_sibling,
        }
    }

    /// Restores the arena to `cp` in O(1), preserving allocated backing capacities.
    #[inline]
    pub fn rollback(&mut self, cp: ArenaCheckpoint) {
        self.nodes.truncate(cp.nodes_len);
        self.bytes.truncate(cp.bytes_len);
        self.stack.truncate(cp.stack_len);
        self.root = cp.root;
        self.visible_nodes = cp.visible_nodes;
        self.any_hidden = cp.any_hidden;
        if let Some(pid) = cp.top_parent_id {
            if let Some(p) = self.nodes.get_mut(pid.0 as usize) {
                p.first_child = cp.top_first_child;
                p.last_child = cp.top_last_child;
                p.child_count = cp.top_child_count;
            }
            if cp.top_last_child != ARENA_NONE {
                if let Some(last) = self.nodes.get_mut(cp.top_last_child as usize) {
                    last.next_sibling = cp.top_prev_last_next_sibling;
                }
            }
        }
    }

    #[inline]
    fn check_next_node(&self) -> DFDLResult<u32> {
        let next_count = self.nodes.len().saturating_add(1);
        if !self.limits.check_infoset_nodes(next_count) {
            return Err(DFDLError::new(
                DFDLErrorKind::ImplementationLimit,
                "Infoset node count limit exceeded",
            ));
        }
        u32::try_from(self.nodes.len()).map_err(|_| {
            DFDLError::new_static(
                DFDLErrorKind::ImplementationLimit,
                "InfosetArena node index exceeds u32::MAX",
            )
        })
    }

    #[inline]
    fn alloc_and_link_node(
        &mut self,
        name: QName,
        state: ArenaElementState,
        is_hidden: bool,
        nil_attribute: Option<bool>,
        location: Option<(usize, usize)>,
    ) -> DFDLResult<ArenaNodeId> {
        let raw_id = self.check_next_node()?;
        let parent_raw = self.stack.last().map_or(ARENA_NONE, |id| id.0);
        let (loc_start, loc_len) = match location {
            Some((s, l)) => (s as u64, l as u64),
            None => (LOC_NONE, LOC_NONE),
        };
        let node = ArenaNode {
            name,
            state,
            parent: parent_raw,
            first_child: ARENA_NONE,
            last_child: ARENA_NONE,
            next_sibling: ARENA_NONE,
            child_count: 0,
            loc_start,
            loc_len,
            flags: encode_flags(is_hidden, nil_attribute),
        };
        try_push(&mut self.nodes, node)?;
        let id = ArenaNodeId(raw_id);
        if parent_raw != ARENA_NONE {
            let prev_last = if let Some(p) = self.nodes.get_mut(parent_raw as usize) {
                let prev = p.last_child;
                if p.first_child == ARENA_NONE {
                    p.first_child = raw_id;
                }
                p.last_child = raw_id;
                p.child_count = p.child_count.saturating_add(1);
                prev
            } else {
                ARENA_NONE
            };
            if prev_last != ARENA_NONE {
                if let Some(prev_node) = self.nodes.get_mut(prev_last as usize) {
                    prev_node.next_sibling = raw_id;
                }
            }
        } else if self.root.is_none() {
            self.root = Some(id);
        }
        self.visible_nodes = self.visible_nodes.saturating_add(1);
        if is_hidden {
            self.any_hidden = true;
        }
        Ok(id)
    }

    /// Opens a complex (or nilled) container node on the active stack and returns its [`ArenaNodeId`].
    pub fn start_element(
        &mut self,
        name: QName,
        is_hidden: bool,
        nil_attribute: Option<bool>,
    ) -> DFDLResult<ArenaNodeId> {
        let next_depth = self.stack.len().saturating_add(1);
        if !self.limits.check_nesting(next_depth) {
            return Err(DFDLError::new(
                DFDLErrorKind::ImplementationLimit,
                "Infoset nesting depth limit exceeded",
            ));
        }
        let state = if nil_attribute == Some(true) {
            ArenaElementState::Nil
        } else {
            ArenaElementState::NoValue
        };
        let id = self.alloc_and_link_node(name, state, is_hidden, nil_attribute, None)?;
        try_push(&mut self.stack, id)?;
        Ok(id)
    }

    /// Closes the currently open container on the stack, validating `expected_name`.
    #[inline]
    pub fn end_element(&mut self, expected_name: &QName) -> DFDLResult<ArenaNodeId> {
        let id = self.stack.pop().ok_or_else(|| {
            DFDLError::new_static(DFDLErrorKind::Parse, "Unexpected EndElement event")
        })?;
        let matches = self.node(id).is_some_and(|n| &n.name == expected_name);
        if !matches {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Mismatched EndElement event QName",
            ));
        }
        Ok(id)
    }

    /// Updates `(start_bit, bit_length)` on an already inserted [`ArenaNodeId`].
    #[inline]
    pub fn set_node_location(&mut self, id: ArenaNodeId, start_bit: usize, bit_length: usize) {
        if let Some(node) = self.nodes.get_mut(id.0 as usize) {
            node.loc_start = start_bit as u64;
            node.loc_len = bit_length as u64;
        }
    }

    /// Appends a leaf element with an already-encoded [`ArenaElementState`] (0 extra heap allocations).
    #[inline]
    pub fn push_leaf_state(
        &mut self,
        name: QName,
        state: ArenaElementState,
        is_hidden: bool,
        nil_attribute: Option<bool>,
        location: Option<(usize, usize)>,
    ) -> DFDLResult<ArenaNodeId> {
        self.alloc_and_link_node(name, state, is_hidden, nil_attribute, location)
    }

    /// Appends a leaf simple-value element from an inline [`ArenaValue`] (0 extra heap allocations).
    #[inline]
    pub fn push_simple_arena_value(
        &mut self,
        name: QName,
        value: ArenaValue,
        is_hidden: bool,
        location: Option<(usize, usize)>,
    ) -> DFDLResult<ArenaNodeId> {
        self.alloc_and_link_node(
            name,
            ArenaElementState::Value(value),
            is_hidden,
            None,
            location,
        )
    }

    /// Appends a leaf simple-value element from an owned [`DfdlValue`], interning any string/byte slice.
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

    /// Strips all hidden-group elements (`is_hidden() == true`) in place.
    ///
    /// Short-circuits in O(1) when [`Self::any_hidden`] is `false`.
    pub fn strip_hidden_in_place(&mut self) {
        if !self.any_hidden {
            return;
        }
        let Some(root_id) = self.root else {
            self.visible_nodes = 0;
            self.any_hidden = false;
            return;
        };
        if self.node(root_id).is_some_and(ArenaNode::is_hidden) {
            self.root = None;
            self.visible_nodes = 0;
            self.any_hidden = false;
            return;
        }
        self.visible_nodes = self.strip_hidden_subtree(root_id);
        self.any_hidden = false;
    }

    fn strip_hidden_subtree(&mut self, parent_id: ArenaNodeId) -> usize {
        let mut count: usize = 1;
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
                count = count.saturating_add(self.strip_hidden_subtree(ArenaNodeId(curr)));
            }
            curr = next;
        }

        if let Some(p) = self.nodes.get_mut(parent_id.0 as usize) {
            p.first_child = new_first;
            p.last_child = new_last;
            p.child_count = new_count;
        }
        count
    }

    /// Resets and populates `self` from an existing owned [`InfosetDocument`].
    pub fn ingest_document(&mut self, doc: &InfosetDocument) -> DFDLResult<()> {
        self.reset();
        if let Some(ref root) = doc.root {
            if doc.total_nodes > 0 {
                self.reserve_additional(doc.total_nodes, 0)?;
            }
            self.ingest_element(root)?;
        }
        Ok(())
    }

    /// Builds a new [`InfosetArena`] containing a copy of `doc`.
    pub fn from_document(doc: &InfosetDocument) -> DFDLResult<Self> {
        let mut arena = Self::with_capacity(doc.total_nodes, 0);
        arena.ingest_document(doc)?;
        Ok(arena)
    }

    fn ingest_element(&mut self, elem: &InfosetElement) -> DFDLResult<ArenaNodeId> {
        if elem.children.is_empty() && !matches!(elem.state, ElementState::NoValue) {
            let state = match &elem.state {
                ElementState::Value(v) => ArenaElementState::Value(self.push_dfdl_value(v)?),
                ElementState::Empty => ArenaElementState::Empty,
                ElementState::Nil => ArenaElementState::Nil,
                ElementState::NoValue => ArenaElementState::NoValue,
                ElementState::Absent => ArenaElementState::Absent,
            };
            return self.push_leaf_state(
                elem.name.clone(),
                state,
                elem.is_hidden,
                elem.nil_attribute,
                elem.location,
            );
        }

        let id = self.start_element(elem.name.clone(), elem.is_hidden, elem.nil_attribute)?;
        if let Some((s, l)) = elem.location {
            self.set_node_location(id, s, l);
        }
        if !matches!(elem.state, ElementState::NoValue) && elem.nil_attribute != Some(true) {
            let state = match &elem.state {
                ElementState::Value(v) => ArenaElementState::Value(self.push_dfdl_value(v)?),
                ElementState::Empty => ArenaElementState::Empty,
                ElementState::Nil => ArenaElementState::Nil,
                ElementState::NoValue => ArenaElementState::NoValue,
                ElementState::Absent => ArenaElementState::Absent,
            };
            if let Some(n) = self.nodes.get_mut(id.0 as usize) {
                n.state = state;
            }
        }
        for InfosetNode::Element(ref child) in &elem.children {
            self.ingest_element(child)?;
        }
        self.end_element(&elem.name)?;
        Ok(id)
    }

    /// Materializes an owned [`InfosetDocument`] equivalent to this arena's current tree.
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

    fn materialize_element(&self, id: ArenaNodeId) -> DFDLResult<(InfosetElement, usize)> {
        let node = self.node(id).ok_or_else(|| {
            DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
                "InfosetArena node id out of bounds",
            )
        })?;
        let state = match node.state {
            ArenaElementState::Value(ref av) => ElementState::Value(self.to_dfdl_value(av)),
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
                    DFDLError::new_static(
                        DFDLErrorKind::ImplementationLimit,
                        "InfosetElement child allocation failed during arena materialization",
                    )
                })?;
        }
        let mut total: usize = 1;
        for (cid, _) in self.children(id) {
            let (child_elem, sub_total) = self.materialize_element(cid)?;
            total = total.saturating_add(sub_total);
            children.push(InfosetNode::Element(child_elem));
        }
        let elem = InfosetElement {
            name: node.name.clone(),
            state,
            children,
            is_hidden: node.is_hidden(),
            nil_attribute: node.nil_attribute(),
            location: node.location(),
        };
        Ok((elem, total))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use core::mem::size_of;

    #[test]
    fn test_arena_layout_sizes_and_reusable_capacity() {
        assert!(size_of::<ArenaValue>() <= 24);
        assert!(size_of::<ArenaElementState>() <= 24);
        assert!(size_of::<ArenaNode>() <= 80);

        let mut arena = InfosetArena::with_capacity(16, 128);
        let q_root = QName::local("root");
        let q_a = QName::local("a");
        let q_b = QName::local("b");

        arena.start_element(q_root.clone(), false, None).unwrap();
        arena
            .push_simple_value(
                q_a.clone(),
                &DfdlValue::String(String::from("HELLO")),
                false,
                Some((0, 40)),
            )
            .unwrap();
        arena
            .push_simple_value(q_b.clone(), &DfdlValue::UnsignedInt(42), false, Some((40, 32)))
            .unwrap();
        arena.end_element(&q_root).unwrap();

        let cap_nodes = arena.nodes_capacity();
        let cap_bytes = arena.bytes_capacity();
        assert_eq!(arena.node_count(), 3);

        arena.reset();
        assert_eq!(arena.node_count(), 0);
        assert!(arena.root().is_none());
        assert_eq!(arena.nodes_capacity(), cap_nodes);
        assert_eq!(arena.bytes_capacity(), cap_bytes);

        // Second parse reuses exact capacities with zero growth.
        arena.start_element(q_root.clone(), false, None).unwrap();
        let sp = arena.push_str("WORLD").unwrap();
        arena
            .push_simple_arena_value(q_a, ArenaValue::String(sp), false, Some((0, 40)))
            .unwrap();
        arena
            .push_simple_arena_value(q_b, ArenaValue::UnsignedInt(7), false, Some((40, 32)))
            .unwrap();
        arena.end_element(&q_root).unwrap();
        assert_eq!(arena.nodes_capacity(), cap_nodes);
        assert_eq!(arena.bytes_capacity(), cap_bytes);
    }

    #[test]
    fn test_arena_checkpoint_rollback_and_hidden_strip() {
        let mut arena = InfosetArena::new();
        let q_root = QName::with_namespace("urn:test", "root", Some("t"));
        let q_vis = QName::local("vis");
        let q_hid = QName::local("hid");

        arena.start_element(q_root.clone(), false, None).unwrap();
        arena
            .push_simple_arena_value(q_vis.clone(), ArenaValue::Int(10), false, None)
            .unwrap();

        let cp = arena.checkpoint();
        arena
            .push_simple_arena_value(q_hid.clone(), ArenaValue::Int(99), true, None)
            .unwrap();
        arena
            .push_simple_arena_value(q_vis.clone(), ArenaValue::Int(100), false, None)
            .unwrap();
        assert_eq!(arena.node_count(), 4);

        arena.rollback(cp);
        assert_eq!(arena.node_count(), 2);
        let root_id = arena.root().unwrap();
        assert_eq!(arena.node(root_id).unwrap().child_count, 1);

        // Add hidden node then strip in place.
        arena
            .push_simple_arena_value(q_hid, ArenaValue::Int(77), true, None)
            .unwrap();
        arena
            .push_simple_arena_value(q_vis, ArenaValue::Int(20), false, None)
            .unwrap();
        arena.end_element(&q_root).unwrap();
        assert_eq!(arena.node_count(), 4);

        arena.strip_hidden_in_place();
        assert_eq!(arena.node_count(), 3);
        let doc = arena.to_document().unwrap();
        assert_eq!(doc.total_nodes, 3);
        let root = doc.root.unwrap();
        assert_eq!(root.children.len(), 2);
    }

    #[test]
    fn test_arena_document_roundtrip_all_value_variants() {
        let mut root = InfosetElement::complex(QName::with_namespace("urn:r", "root", Some("r")));
        root.location = Some((0, 512));

        let mut nested = InfosetElement::complex(QName::local("nested")).with_nil_attribute(Some(true));
        nested.state = ElementState::Nil;
        nested
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                QName::local("empty"),
                ElementState::Empty,
            )))
            .unwrap();

        let samples = [
            ("s", DfdlValue::String(String::from("abc")), Some((8, 24))),
            ("b", DfdlValue::Boolean(true), None),
            ("i8", DfdlValue::Byte(-5), None),
            ("i16", DfdlValue::Short(-1024), None),
            ("i32", DfdlValue::Int(-123_456), None),
            ("i64", DfdlValue::Long(-9_000_000_000), None),
            ("u8", DfdlValue::UnsignedByte(250), None),
            ("u16", DfdlValue::UnsignedShort(65000), None),
            ("u32", DfdlValue::UnsignedInt(123_456), None),
            ("u64", DfdlValue::UnsignedLong(9_000_000_000), None),
            ("f32", DfdlValue::Float(1.5), None),
            ("f64", DfdlValue::Double(-3.25), None),
            ("hex", DfdlValue::HexBinary(alloc::vec![0xDE, 0xAD, 0xBE, 0xEF]), None),
            ("dec", DfdlValue::Decimal(String::from("12345.6789")), None),
            ("dt_bin", DfdlValue::DateTime("2026-12-18T07:35:00Z".into()), None),
            ("d_bin", DfdlValue::Date("2026-12-18".into()), None),
            ("t_bin", DfdlValue::Time("07:35:00".into()), None),
            ("dt_raw", DfdlValue::DateTime("2026-12-18T07:35:00.1234567890".into()), None),
            ("d_raw", DfdlValue::Date(" 2026-12-18".into()), None),
            ("t_raw", DfdlValue::Time("12:00:00.0000000001".into()), None),
        ];

        for (name, val, loc) in samples {
            let mut el = InfosetElement::simple(QName::local(name), ElementState::Value(val));
            el.location = loc;
            root.try_add_child(InfosetNode::Element(el)).unwrap();
        }
        root.try_add_child(InfosetNode::Element(nested)).unwrap();

        let doc = InfosetDocument::with_root(root);
        let arena = InfosetArena::from_document(&doc).unwrap();
        let roundtrip = arena.to_document().unwrap();
        assert_eq!(roundtrip, doc);
        assert_eq!(roundtrip.total_nodes, doc.total_nodes);
        assert_eq!(roundtrip.root.as_ref().unwrap().location, Some((0, 512)));
    }
}
