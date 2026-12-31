//! Flat, reusable arena representation (`InfosetArena`) for zero-allocation DFDL Infoset parsing and unparsing.
//!
//! # Architecture Role
//! Provides a contiguous flat `Vec<ArenaNode>` + `Vec<u8>` slab alternative to heap-allocated
//! `super::tree::InfosetDocument` trees:
//! - Eliminates per-element `Vec<InfosetNode>` allocations, per-scalar `String` / `Vec<u8>`
//!   buffer allocations (`push_str`, `push_bytes`), and recursive `drop_glue` traversals.
//! - Uses `u32` intrusive child/sibling indices (`ARENA_NONE` sentinel) so `InfosetArena::reset`
//!   clears length in O(1) while retaining 100% of allocated node, byte-slab, and stack capacity
//!   across repeated parses.
//! - Supports O(1) speculative backtracking across DFDL Points of Uncertainty via
//!   `ArenaCheckpoint` (`checkpoint` and `rollback`).
//! - Preserves 100% semantic equivalence with `super::tree::InfosetDocument` via lossless
//!   `from_document` / `ingest_document` and `to_document` conversions.
//!
//! # Key Invariants
//! - `size_of::<ArenaValue>() <= 24`, `size_of::<ArenaElementState>() <= 24`, and
//!   `size_of::<ArenaNode>() == 64` are enforced at compile time (`!needs_drop::<ArenaNode>()`).
//! - Zero `unsafe`, zero panics (`try_reserve`, `.get()`, saturating/checked arithmetic) under
//!   `#![no_std]` + `alloc`.
//! - Every insertion validates `ResourceLimits::max_infoset_nodes` and `ResourceLimits::max_nesting_depth`.
//! - `InfosetArena::any_hidden` allows `strip_hidden_in_place` to short-circuit in O(1) when
//!   no hidden-group elements were inserted.
//! - Linked-list indices (`parent`, `first_child`, `last_child`, `next_sibling`) either name a
//!   valid 0-based entry in `nodes` or equal `ARENA_NONE`.
//!
//! # Normative References (GFD-R-P.240)
//! - [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050) ("No Value")
//! - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (Information Items: Document & Element)
//! - [DFDL 1.0 §4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570054) (DFDL Information Item Order)
//! - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Simple Types)
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Infoset Representation States)
//! - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Points of Uncertainty)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use super::calendar::{
    BinaryDate, BinaryDateTime, BinaryTime, CalendarDate, CalendarDateTime, CalendarTime,
};
use super::value::DfdlValue;
use dfdl_types::error::{DFDLError, DFDLResult};
use dfdl_types::limits::ResourceLimits;
use dfdl_types::util::{try_extend_from_slice, try_push};
use dfdl_types::QName;

/// Sentinel index indicating an absent parent, child, or sibling link in `ArenaNode`.
///
/// Reserves `u32::MAX` instead of wrapping each link in `Option<ArenaNodeId>` so intrusive
/// linked-list pointers stay 4 bytes wide inside the 64-byte `ArenaNode` layout budget.
pub const ARENA_NONE: u32 = u32::MAX;

/// Sentinel location start value encoding `location == None` in `ArenaNode`.
///
/// Used for `loc_start` so optional `(start_bit, bit_length)` spans fit alongside the
/// packed `flags` byte in 16 bytes total (two `u64` words) for an exact 64-byte node.
pub(super) const LOC_NONE: u64 = u64::MAX;

/// Bit-mask covering the lower 56 bits of `ArenaNode::loc_len_and_flags` storing `loc_len`.
///
/// Supports spans up to 2^56 - 2 bits (~9 petabytes) while reserving the upper 8 bits for
/// packed node flags so `ArenaNode` fits cleanly in 64 bytes (2 nodes per 128 B cache line).
pub(super) const LOC_LEN_MASK: u64 = (1u64 << 56) - 1;

/// Sentinel `loc_len` value (within the lower 56 bits) encoding `location == None`.
pub(super) const LOC_LEN_NONE: u64 = LOC_LEN_MASK;

/// Bit shift locating the packed `flags` byte inside `ArenaNode::loc_len_and_flags`.
const FLAGS_SHIFT: u32 = 56;

/// Bit-mask flag (bit 0) marking an element node that originated inside a DFDL hidden group.
///
/// # Normative References
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
pub(super) const FLAG_HIDDEN: u8 = 1 << 0;

/// Bit-mask flag (bit 1) indicating whether an explicit `xsi:nil` attribute is recorded.
///
/// When clear, `ArenaNode::nil_attribute()` returns `None` regardless of `FLAG_NIL_ATTR_VAL`.
pub(super) const FLAG_HAS_NIL_ATTR: u8 = 1 << 1;

/// Bit-mask flag (bit 2) storing the boolean value of `xsi:nil` when `FLAG_HAS_NIL_ATTR` is set.
///
/// # Normative References
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nil Properties)
pub(super) const FLAG_NIL_ATTR_VAL: u8 = 1 << 2;

/// Dense 32-bit node handle inside an `InfosetArena`.
///
/// Stores a 0-based index into `InfosetArena::nodes`. Using `u32` rather than `usize`
/// halves pointer-link footprint on 64-bit targets while supporting up to `u32::MAX - 1`
/// distinct nodes in a single arena.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ArenaNodeId(pub u32);

/// Byte slice span inside `InfosetArena::bytes`.
///
/// Encodes a contiguous `[offset .. offset + len]` byte range inside the arena's shared
/// slab so `ArenaValue` remains `Copy` without per-value heap allocations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ArenaBytesSpan {
    /// 0-based byte offset within the arena's byte slab (`InfosetArena::bytes`).
    pub offset: u32,
    /// Byte length of the slice in octets.
    pub len: u32,
}

/// Compact `Copy` scalar value stored inline inside an `ArenaNode` or referencing the byte slab.
///
/// Mirrors `DfdlValue` without owning heap buffers: fixed-width primitives and canonical
/// binary calendars (`BinaryDateTime`, `BinaryDate`, `BinaryTime`) are stored inline, while
/// variable-length strings, octets, decimal strings, and non-canonical calendar fallbacks
/// reference `ArenaBytesSpan` entries inside `InfosetArena::bytes`.
///
/// # Normative References
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (Element Information Item)
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (DFDL Simple Types)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Built-in Datatypes)
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ArenaValue {
    /// Slab-backed UTF-8 string (`xs:string`).
    String(ArenaBytesSpan),
    /// 32-bit signed integer (`xs:int`), stored inline.
    Int(i32),
    /// 64-bit signed integer (`xs:long`), stored inline.
    Long(i64),
    /// 16-bit signed integer (`xs:short`), stored inline.
    Short(i16),
    /// 8-bit signed integer (`xs:byte`), stored inline.
    Byte(i8),
    /// 64-bit unsigned integer (`xs:unsignedLong`), stored inline.
    UnsignedLong(u64),
    /// 32-bit unsigned integer (`xs:unsignedInt`), stored inline.
    UnsignedInt(u32),
    /// 16-bit unsigned integer (`xs:unsignedShort`), stored inline.
    UnsignedShort(u16),
    /// 8-bit unsigned integer (`xs:unsignedByte`), stored inline.
    UnsignedByte(u8),
    /// Logical boolean (`xs:boolean`), stored inline.
    Boolean(bool),
    /// 32-bit IEEE-754 single-precision float (`xs:float`), stored inline.
    Float(f32),
    /// 64-bit IEEE-754 double-precision float (`xs:double`), stored inline.
    Double(f64),
    /// Slab-backed raw octets (`xs:hexBinary`).
    HexBinary(ArenaBytesSpan),
    /// Compact 16-byte binary `xs:dateTime` (canonical XSD lexical form).
    DateTime(BinaryDateTime),
    /// Compact 8-byte binary `xs:date` (canonical XSD lexical form).
    Date(BinaryDate),
    /// Compact 12-byte binary `xs:time` (canonical XSD lexical form).
    Time(BinaryTime),
    /// Slab-backed non-canonical `xs:dateTime` fallback string preserving exact lexical form.
    DateTimeRaw(ArenaBytesSpan),
    /// Slab-backed non-canonical `xs:date` fallback string preserving exact lexical form.
    DateRaw(ArenaBytesSpan),
    /// Slab-backed non-canonical `xs:time` fallback string preserving exact lexical form.
    TimeRaw(ArenaBytesSpan),
    /// Slab-backed canonical decimal or arbitrary-precision integer lexical string (`xs:decimal`, `xs:integer`).
    Decimal(ArenaBytesSpan),
}

/// Compact `Copy` element presence/value state stored inside `ArenaNode`.
///
/// Mirrors `ElementState` while keeping `size_of::<ArenaElementState>() <= 24` so every
/// `ArenaNode` remains cache-friendly.
///
/// # Normative References
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (Element Information Item)
/// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Representation States)
/// - [DFDL 1.0 §9.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570109) (Empty Representation)
/// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (Defaulting and Nil Values)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nil Properties)
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ArenaElementState {
    /// Element carries a typed scalar value (`ElementState::Value`).
    Value(ArenaValue),
    /// Element has an empty representation (`ElementState::Empty`).
    Empty,
    /// Element is explicitly nilled (`ElementState::Nil`).
    Nil,
    /// Complex element container with no scalar value (`ElementState::NoValue`).
    NoValue,
    /// Absent optional occurrence (`ElementState::Absent`).
    Absent,
}

/// Compact 32-bit handle indexing an interned [`QName`] inside `InfosetArena::names`.
///
/// When an arena is bound to a compiled schema via [`InfosetArena::bind_schema_names`],
/// `ArenaNameId(node_id.0)` maps directly to that schema term's `QName` with zero atomic
/// `Arc` reference-count traffic during steady-state parse, unparse, and `reset()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ArenaNameId(pub u32);

/// Flat Infoset element node stored contiguously inside `InfosetArena::nodes`.
///
/// Represents a single DFDL Element Information Item using 32-bit intrusive child/sibling
/// indices rather than a heap-allocated `Vec<InfosetNode>`. Location spans are stored in
/// bits using `LOC_NONE` (`u64::MAX`) when unrecorded. Implements `Copy` (`!needs_drop`)
/// so [`InfosetArena::reset`] runs in true O(1) without touching per-node `Arc` counts (`O1`).
///
/// # Normative References
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (Element Information Item)
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ArenaNode {
    /// Interned qualified element name handle indexing `InfosetArena::names`.
    pub name_id: ArenaNameId,
    /// Semantic value or container state.
    pub state: ArenaElementState,
    /// 0-based index of enclosing parent node, or `ARENA_NONE` at the document root.
    pub parent: u32,
    /// 0-based index of the first direct child node, or `ARENA_NONE` when childless.
    pub first_child: u32,
    /// 0-based index of the last direct child node, or `ARENA_NONE` when childless.
    pub last_child: u32,
    /// 0-based index of the next sibling sharing `parent`, or `ARENA_NONE` at the tail.
    pub next_sibling: u32,
    /// Number of direct children currently linked under this node.
    pub child_count: u32,
    /// 0-based start bit position in the input/output bitstream, or `LOC_NONE` (`u64::MAX`) when absent.
    pub loc_start: u64,
    /// Lower 56 bits store the bit length (or `LOC_LEN_NONE` when absent); upper 8 bits store
    /// `is_hidden` (`FLAG_HIDDEN`) and `nil_attribute` (`FLAG_HAS_NIL_ATTR`, `FLAG_NIL_ATTR_VAL`).
    /// Packing flags here keeps `ArenaNode` at exactly 64 bytes (2 nodes per 128 B cache line).
    loc_len_and_flags: u64,
}

// Compile-time layout assertions guaranteeing exact 64 B cache-line density and trivial O(1) drop.
const _: () = assert!(core::mem::size_of::<ArenaValue>() <= 24);
const _: () = assert!(core::mem::size_of::<ArenaElementState>() <= 24);
const _: () = assert!(core::mem::size_of::<ArenaNode>() == 64);
const _: () = assert!(!core::mem::needs_drop::<ArenaNode>());

/// Packs a 56-bit clamped `loc_len` (or `LOC_LEN_NONE`) and an 8-bit `flags` byte into one `u64`.
#[inline]
pub(super) const fn pack_loc_len_and_flags(loc_len: u64, flags: u8) -> u64 {
    (loc_len & LOC_LEN_MASK) | ((flags as u64) << FLAGS_SHIFT)
}

/// Encodes an optional `(start_bit, bit_length)` span together with `flags`.
#[inline]
pub(super) fn encode_location_and_flags(location: Option<(usize, usize)>, flags: u8) -> (u64, u64) {
    match location {
        Some((s, l)) => (
            (s as u64).min(LOC_NONE.saturating_sub(1)),
            pack_loc_len_and_flags((l as u64).min(LOC_LEN_NONE.saturating_sub(1)), flags),
        ),
        None => (LOC_NONE, pack_loc_len_and_flags(LOC_LEN_NONE, flags)),
    }
}

/// Packs `is_hidden` and optional `xsi:nil` attribute metadata into a single `u8` bitfield.
///
/// # Arguments
/// - `is_hidden`: `true` if the element was parsed inside a `dfdl:hiddenGroupRef`.
/// - `nil_attribute`: Optional explicit `xsi:nil` boolean state (`None` when omitted).
///
/// # Returns
/// A `u8` mask combining `FLAG_HIDDEN`, `FLAG_HAS_NIL_ATTR`, and `FLAG_NIL_ATTR_VAL`.
#[inline]
pub(super) const fn encode_flags(is_hidden: bool, nil_attribute: Option<bool>) -> u8 {
    // Set bit 0 when hidden-group origin is true.
    let mut f = if is_hidden { FLAG_HIDDEN } else { 0 };
    // Encode presence and value of `xsi:nil` in bits 1 and 2 when specified.
    if let Some(v) = nil_attribute {
        f |= FLAG_HAS_NIL_ATTR;
        if v {
            f |= FLAG_NIL_ATTR_VAL;
        }
    }
    f
}

impl ArenaNode {
    /// Extracts the packed 8-bit node flags from `self.loc_len_and_flags`.
    #[inline]
    #[must_use]
    pub const fn flags(&self) -> u8 {
        (self.loc_len_and_flags >> FLAGS_SHIFT) as u8
    }

    /// Returns `true` if this element originated in a DFDL hidden group.
    ///
    /// # Arguments
    /// - `&self`: The node whose packed flags are inspected.
    ///
    /// # Returns
    /// `true` when `FLAG_HIDDEN` is set in `self.flags()`; otherwise `false`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
    #[inline]
    #[must_use]
    pub const fn is_hidden(&self) -> bool {
        (self.flags() & FLAG_HIDDEN) != 0
    }

    /// Returns the explicit `xsi:nil` attribute state recorded on this node.
    ///
    /// # Arguments
    /// - `&self`: The node whose packed nil flags are inspected.
    ///
    /// # Returns
    /// `Some(true)` or `Some(false)` when `FLAG_HAS_NIL_ATTR` is set, or `None` when no
    /// explicit `xsi:nil` attribute was associated with this element.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nil Properties)
    #[inline]
    #[must_use]
    pub const fn nil_attribute(&self) -> Option<bool> {
        let flags = self.flags();
        if (flags & FLAG_HAS_NIL_ATTR) != 0 {
            Some((flags & FLAG_NIL_ATTR_VAL) != 0)
        } else {
            None
        }
    }

    /// Returns the optional `(start_bit, bit_length)` representation span when recorded.
    ///
    /// # Arguments
    /// - `&self`: The node whose location fields are decoded.
    ///
    /// # Returns
    /// `Some((start_bit, bit_length))` in 0-based bit units if both `loc_start` and the
    /// packed 56-bit `loc_len` differ from their sentinels, or `None` if location tracking
    /// was not attached. Values above `usize::MAX` on 32-bit platforms saturate to `usize::MAX`.
    #[inline]
    #[must_use]
    pub fn location(&self) -> Option<(usize, usize)> {
        let loc_len = self.loc_len_and_flags & LOC_LEN_MASK;
        // Either sentinel missing means no valid bit span is recorded.
        if self.loc_start == LOC_NONE || loc_len == LOC_LEN_NONE {
            None
        } else {
            // Saturate to `usize::MAX` on 32-bit targets rather than panicking or truncating.
            Some((
                usize::try_from(self.loc_start).unwrap_or(usize::MAX),
                usize::try_from(loc_len).unwrap_or(usize::MAX),
            ))
        }
    }
}

/// O(1) snapshot marker for speculative `InfosetArena` rollback at Points of Uncertainty.
///
/// Captures vector lengths, root/visibility counters, and the intrusive child-list tail of
/// the currently open parent container so `InfosetArena::rollback` can undo all nodes and
/// slab bytes appended during a failed branch without copying or traversing the tree.
///
/// # Normative References
/// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Points of Uncertainty)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArenaCheckpoint {
    /// Length of `InfosetArena::nodes` at checkpoint creation.
    nodes_len: usize,
    /// Length of `InfosetArena::bytes` slab at checkpoint creation.
    bytes_len: usize,
    /// Length of `InfosetArena::names` table at checkpoint creation (restored when unbound).
    names_len: usize,
    /// Depth of the open-element `InfosetArena::stack` at checkpoint creation.
    stack_len: usize,
    /// Document root handle (`None` if the root had not yet been opened).
    pub(super) root: Option<ArenaNodeId>,
    /// Count of visible (surviving) nodes before speculative insertion.
    visible_nodes: usize,
    /// Whether any hidden-group element existed in the arena prior to the checkpoint.
    pub(super) any_hidden: bool,
    /// Active parent container on top of `stack` (whose child links may mutate), if any.
    top_parent_id: Option<ArenaNodeId>,
    /// Saved `first_child` index of `top_parent_id`.
    top_first_child: u32,
    /// Saved `last_child` index of `top_parent_id`.
    top_last_child: u32,
    /// Saved `child_count` of `top_parent_id`.
    top_child_count: u32,
    /// Saved `next_sibling` link of `top_last_child` (typically `ARENA_NONE`).
    top_prev_last_next_sibling: u32,
}

/// Scoped batch writer for appending contiguous leaf simple elements under one open parent.
///
/// Created via [`InfosetArena::begin_child_batch`]. Amortizes limit checks, vector capacity
/// reservation, sibling linking, and parent header updates across all pushed children in a
/// single commit performed by [`Self::finish`] or `Drop`.
///
/// Because `Drop` always terminates the sibling chain (`next_sibling = ARENA_NONE`) and
/// updates `parent.{first_child, last_child, child_count}` and `visible_nodes`, early exits
/// on decode errors leave the arena structurally consistent with sequential insertion.
pub struct ArenaChildBatch<'a> {
    /// Borrowed target arena whose `nodes` vector has `max_count` pre-reserved slots.
    arena: &'a mut InfosetArena,
    /// `ArenaNodeId` raw index of the active parent container on `arena.stack`.
    parent_raw: u32,
    /// Previous tail child index of `parent_raw` (`ARENA_NONE` if parent had no children).
    prev_last: u32,
    /// Raw node index assigned to the first child pushed into this batch.
    base_raw_id: u32,
    /// Raw node index to assign to the next pushed child.
    next_raw_id: u32,
    /// Number of child nodes pushed into this batch so far.
    pushed: u32,
    /// Maximum number of child nodes reserved for this batch.
    max_count: usize,
    /// Pre-encoded `ArenaNode::flags` shared by every child in this batch.
    flags: u8,
    /// Whether nodes in this batch belong to a DFDL hidden group.
    is_hidden: bool,
    /// Guards idempotent commit between explicit [`Self::finish`] and `Drop`.
    committed: bool,
}

impl<'a> ArenaChildBatch<'a> {
    /// Returns a shared reference to the underlying arena (e.g., for reading slab bytes).
    #[inline]
    #[must_use]
    pub fn arena(&self) -> &InfosetArena {
        self.arena
    }

    /// Appends raw bytes into the arena's shared slab and returns its `ArenaBytesSpan`.
    ///
    /// # Errors
    /// Propagates `DFDLErrorKind::ImplementationLimit` from [`InfosetArena::push_bytes`].
    #[inline]
    pub fn push_bytes(&mut self, bytes: &[u8]) -> DFDLResult<ArenaBytesSpan> {
        self.arena.push_bytes(bytes)
    }

    /// Appends a UTF-8 string slice into the arena's shared slab and returns its `ArenaBytesSpan`.
    ///
    /// # Errors
    /// Propagates `DFDLErrorKind::ImplementationLimit` from [`InfosetArena::push_str`].
    #[inline]
    pub fn push_str(&mut self, s: &str) -> DFDLResult<ArenaBytesSpan> {
        self.arena.push_str(s)
    }

    /// Appends a leaf simple-value element using a pre-interned [`ArenaNameId`] (zero `Arc` ops).
    ///
    /// Each node's `next_sibling` is optimistically chained to `raw_id + 1`; `commit_inner`
    /// seals the final pushed node's `next_sibling` to `ARENA_NONE` and links the batch onto
    /// the parent container once.
    #[inline]
    pub fn push_simple_id(
        &mut self,
        name_id: ArenaNameId,
        value: ArenaValue,
        location: Option<(usize, usize)>,
    ) -> DFDLResult<ArenaNodeId> {
        // Guard against pushing past the capacity reserved in `begin_child_batch`.
        if (self.pushed as usize) >= self.max_count {
            return Err(DFDLError::limit_static(
                dfdl_types::LimitKind::InfosetNodes,
                "InfosetArena child batch capacity exceeded",
            ));
        }
        let raw_id = self.next_raw_id;
        let next_id = raw_id.saturating_add(1);
        self.next_raw_id = next_id;
        // Encode absent locations as sentinel bits alongside the packed flags byte.
        let (loc_start, loc_len_and_flags) = encode_location_and_flags(location, self.flags);
        // Non-allocating push into the slice pre-reserved by `begin_child_batch`.
        self.arena.nodes.push(ArenaNode {
            name_id,
            state: ArenaElementState::Value(value),
            parent: self.parent_raw,
            first_child: ARENA_NONE,
            last_child: ARENA_NONE,
            next_sibling: next_id,
            child_count: 0,
            loc_start,
            loc_len_and_flags,
        });
        self.pushed = self.pushed.saturating_add(1);
        Ok(ArenaNodeId(raw_id))
    }

    /// Appends a leaf simple-value element into the pre-reserved batch without per-node linking.
    ///
    /// Interns `name` into the arena's `QName` table (clearing any prior schema binding) and
    /// delegates to [`Self::push_simple_id`].
    #[inline]
    pub fn push_simple(
        &mut self,
        name: QName,
        value: ArenaValue,
        location: Option<(usize, usize)>,
    ) -> DFDLResult<ArenaNodeId> {
        let name_id = self.arena.intern_qname(name)?;
        self.push_simple_id(name_id, value, location)
    }

    /// Links all pushed batch nodes onto the parent container and updates arena counters once.
    #[inline]
    fn commit_inner(&mut self) {
        if self.committed || self.pushed == 0 {
            self.committed = true;
            return;
        }
        self.committed = true;
        let first_id = self.base_raw_id;
        let last_id = self.next_raw_id.saturating_sub(1);
        // Terminate the optimistic `raw_id + 1` sibling chain on the final pushed node.
        if let Some(last) = self.arena.nodes.get_mut(last_id as usize) {
            last.next_sibling = ARENA_NONE;
        }
        // Stitch the parent's previous tail child (if any) to the head of this batch.
        if self.prev_last != ARENA_NONE {
            if let Some(prev) = self.arena.nodes.get_mut(self.prev_last as usize) {
                prev.next_sibling = first_id;
            }
        }
        // Update the parent container header once for the entire batch.
        if let Some(parent) = self.arena.nodes.get_mut(self.parent_raw as usize) {
            if parent.first_child == ARENA_NONE {
                parent.first_child = first_id;
            }
            parent.last_child = last_id;
            parent.child_count = parent.child_count.saturating_add(self.pushed);
        }
        self.arena.visible_nodes = self
            .arena
            .visible_nodes
            .saturating_add(self.pushed as usize);
        if self.is_hidden {
            self.arena.any_hidden = true;
        }
    }

    /// Explicitly commits the batch and releases the mutable borrow on the arena.
    #[inline]
    pub fn finish(mut self) {
        self.commit_inner();
    }
}

impl Drop for ArenaChildBatch<'_> {
    /// Ensures partial batches still leave sibling chains and parent headers consistent on early exit.
    #[inline]
    fn drop(&mut self) {
        self.commit_inner();
    }
}

/// Zero-allocation iterator over the direct children of an `ArenaNode`.
///
/// Walks the intrusive `next_sibling` chain starting from `first_child` until `ARENA_NONE`
/// or an out-of-bounds index is encountered.
pub struct ArenaChildIter<'a> {
    /// Shared reference to the owning arena holding the node slice.
    arena: &'a InfosetArena,
    /// Index of the next child node to yield, or `ARENA_NONE` when exhausted.
    curr: u32,
}

impl<'a> Iterator for ArenaChildIter<'a> {
    /// Yields each child's `(ArenaNodeId, &ArenaNode)` pair in document insertion order.
    type Item = (ArenaNodeId, &'a ArenaNode);

    /// Advances to the next direct child along the intrusive `next_sibling` chain.
    ///
    /// # Arguments
    /// - `&mut self`: Iterator cursor state.
    ///
    /// # Returns
    /// `Some((id, node))` for the next child, or `None` once `ARENA_NONE` is reached or if
    /// `curr` is out of bounds.
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        // Stop cleanly at the sentinel terminator.
        if self.curr == ARENA_NONE {
            return None;
        }
        let id = ArenaNodeId(self.curr);
        // Use bounds-checked lookup to guarantee panic-free iteration.
        let node = self.arena.nodes.get(self.curr as usize)?;
        self.curr = node.next_sibling;
        Some((id, node))
    }
}

/// Reusable contiguous arena holding a DFDL Infoset tree with zero steady-state heap churn.
///
/// Stores all element nodes in a single flat `Vec<ArenaNode>` and variable-length scalar
/// payloads in a single `Vec<u8>` byte slab. Calling `reset()` clears lengths in O(1) while
/// preserving backing allocations for subsequent parse/unparse cycles.
///
/// # Normative References
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (Document & Element Information Items)
/// - [DFDL 1.0 §4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570054) (DFDL Information Item Order)
/// - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) (Implementation-Defined Limits)
#[derive(Debug, Clone)]
pub struct InfosetArena {
    /// Resource bounds enforcing maximum node count and nesting depth.
    pub(super) limits: ResourceLimits,
    /// Contiguous node table indexed by `ArenaNodeId`.
    pub(super) nodes: Vec<ArenaNode>,
    /// Contiguous byte slab holding UTF-8 strings, `hexBinary` octets, decimals, and raw calendars.
    pub(super) bytes: Vec<u8>,
    /// Interned `QName` pool indexed by [`ArenaNode::name_id`] (`O1`).
    pub(super) names: Vec<QName>,
    /// Bound `SemanticSchema::schema_uid()` when `names` mirrors schema `NodeId` slots (`0` = unbound).
    pub(super) schema_uid: usize,
    /// Handle to the document's root element (`None` when empty or stripped).
    pub(super) root: Option<ArenaNodeId>,
    /// Active open-element stack used to link children during streaming construction.
    stack: Vec<ArenaNodeId>,
    /// Number of surviving visible nodes (updated on insertion, rollback, and hidden stripping).
    visible_nodes: usize,
    /// Fast-path flag indicating whether any node with `is_hidden == true` was ever inserted.
    pub(super) any_hidden: bool,
}

impl Default for InfosetArena {
    /// Constructs an empty `InfosetArena` with `ResourceLimits::default()`.
    fn default() -> Self {
        Self::new()
    }
}

impl InfosetArena {
    /// Creates an empty `InfosetArena` with default `ResourceLimits`.
    ///
    /// # Returns
    /// A newly initialized arena with zero allocated capacity until first insertion.
    #[inline]
    #[must_use]
    pub fn new() -> Self {
        Self {
            limits: ResourceLimits::default(),
            nodes: Vec::new(),
            bytes: Vec::new(),
            names: Vec::new(),
            schema_uid: 0,
            root: None,
            stack: Vec::new(),
            visible_nodes: 0,
            any_hidden: false,
        }
    }

    /// Creates an empty `InfosetArena` governed by explicit `ResourceLimits`.
    ///
    /// # Arguments
    /// - `limits`: Node count and nesting depth limits enforced on subsequent insertions.
    ///
    /// # Returns
    /// A newly initialized empty arena bound to `limits`.
    #[inline]
    #[must_use]
    pub fn with_limits(limits: ResourceLimits) -> Self {
        Self {
            limits,
            nodes: Vec::new(),
            bytes: Vec::new(),
            names: Vec::new(),
            schema_uid: 0,
            root: None,
            stack: Vec::new(),
            visible_nodes: 0,
            any_hidden: false,
        }
    }

    /// Pre-allocates backing capacity fallibly for `nodes_cap` nodes and `bytes_cap` slab bytes.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if any backing vector fails to reserve.
    pub fn try_with_capacity(nodes_cap: usize, bytes_cap: usize) -> DFDLResult<Self> {
        let mut arena = Self::new();
        arena.reserve_additional(nodes_cap, bytes_cap)?;
        arena.stack.try_reserve(8).map_err(|_| {
            DFDLError::limit_static(
                dfdl_types::LimitKind::OutOfMemory,
                "InfosetArena stack capacity allocation failed",
            )
        })?;
        Ok(arena)
    }

    /// Pre-allocates backing capacity best-effort for `nodes_cap` nodes and `bytes_cap` slab bytes.
    ///
    /// Never panics on OOM; callers requiring explicit failure reporting should use
    /// [`Self::try_with_capacity`].
    #[must_use]
    pub fn with_capacity(nodes_cap: usize, bytes_cap: usize) -> Self {
        let mut arena = Self::new();
        let _ = arena.nodes.try_reserve(nodes_cap);
        let _ = arena.bytes.try_reserve(bytes_cap);
        let _ = arena.stack.try_reserve(8);
        arena
    }

    /// Clears all nodes and slab bytes in true O(1) (`!needs_drop::<ArenaNode>()`) while retaining
    /// allocated vector capacities.
    ///
    /// Preserves the interned `names` table when bound to a schema (`schema_uid != 0`) so
    /// steady-state parse/unparse cycles perform zero `Arc` operations (`O1`). Unbound ad-hoc
    /// arenas clear `names` to avoid unbounded growth across resets.
    #[inline]
    pub fn reset(&mut self) {
        // Clear lengths without shrinking backing allocations; `ArenaNode` is `Copy` so no drop loop runs.
        self.nodes.clear();
        self.bytes.clear();
        if self.schema_uid == 0 {
            self.names.clear();
        }
        self.stack.clear();
        self.root = None;
        self.visible_nodes = 0;
        self.any_hidden = false;
    }

    /// Returns the currently bound schema identity token (`0` when unbound or ad-hoc).
    #[inline]
    #[must_use]
    pub const fn schema_uid(&self) -> usize {
        self.schema_uid
    }

    /// Resolves an interned [`ArenaNameId`] to its borrowed [`QName`].
    #[inline]
    #[must_use]
    pub fn name(&self, id: ArenaNameId) -> Option<&QName> {
        self.names.get(id.0 as usize)
    }

    /// Resolves `node.name_id` to its borrowed [`QName`].
    #[inline]
    #[must_use]
    pub fn node_name(&self, node: &ArenaNode) -> Option<&QName> {
        self.names.get(node.name_id.0 as usize)
    }

    /// Binds this arena's interned `QName` table 1-to-1 with a compiled schema's `NodeId` slots.
    ///
    /// Returns immediately in O(1) when already bound to the same non-zero `schema_uid` with
    /// sufficient slot count, avoiding all `Arc<QNameInner>` clones on subsequent parses.
    #[inline]
    pub fn bind_schema_names<'a, F>(
        &mut self,
        schema_uid: usize,
        slot_count: usize,
        qname_at: F,
    ) -> DFDLResult<()>
    where
        F: FnMut(usize) -> Option<&'a QName>,
    {
        if schema_uid != 0 && self.schema_uid == schema_uid && self.names.len() >= slot_count {
            return Ok(());
        }
        self.rebind_schema_names(schema_uid, slot_count, qname_at)
    }

    /// Cold slow path rebuilding `self.names` when binding to a new schema identity.
    #[cold]
    #[inline(never)]
    fn rebind_schema_names<'a, F>(
        &mut self,
        schema_uid: usize,
        slot_count: usize,
        mut qname_at: F,
    ) -> DFDLResult<()>
    where
        F: FnMut(usize) -> Option<&'a QName>,
    {
        self.names.clear();
        self.schema_uid = 0;
        if slot_count == 0 {
            return Ok(());
        }
        if slot_count > u32::MAX as usize {
            return Err(DFDLError::limit_static(
                dfdl_types::LimitKind::InfosetNodes,
                "Schema term slot count exceeds ArenaNameId u32 bound",
            ));
        }
        self.names.try_reserve(slot_count).map_err(|_| {
            DFDLError::limit_static(
                dfdl_types::LimitKind::OutOfMemory,
                "InfosetArena name table allocation failed",
            )
        })?;
        let empty = QName::local("");
        for idx in 0..slot_count {
            let qn = qname_at(idx).unwrap_or(&empty).clone();
            self.names.push(qn);
        }
        self.schema_uid = schema_uid;
        Ok(())
    }

    /// Interns an owned [`QName`] into `self.names`, detaching any prior schema binding.
    #[inline]
    pub(super) fn intern_qname(&mut self, name: QName) -> DFDLResult<ArenaNameId> {
        self.schema_uid = 0;
        let idx = u32::try_from(self.names.len()).map_err(|_| {
            DFDLError::limit_static(
                dfdl_types::LimitKind::InfosetNodes,
                "InfosetArena name table exceeds u32::MAX",
            )
        })?;
        try_push(&mut self.names, name)?;
        Ok(ArenaNameId(idx))
    }

    /// Returns configured resource bounds.
    ///
    /// # Arguments
    /// - `&self`: The arena to inspect.
    ///
    /// # Returns
    /// A copy of the active `ResourceLimits`.
    #[inline]
    #[must_use]
    pub const fn limits(&self) -> ResourceLimits {
        self.limits
    }

    /// Updates configured resource bounds without releasing existing capacity.
    ///
    /// # Arguments
    /// - `&mut self`: The arena whose limits are updated.
    /// - `limits`: New `ResourceLimits` enforced on subsequent insertions.
    #[inline]
    pub fn set_limits(&mut self, limits: ResourceLimits) {
        self.limits = limits;
    }

    /// Ensures additional capacity for `extra_nodes` and `extra_bytes` fallibly.
    ///
    /// # Arguments
    /// - `&mut self`: The arena whose backing vectors are grown.
    /// - `extra_nodes`: Minimum additional `ArenaNode` slots to reserve beyond `nodes.len()`.
    /// - `extra_bytes`: Minimum additional bytes to reserve beyond `bytes.len()`.
    ///
    /// # Returns
    /// `Ok(())` when sufficient capacity is available or newly reserved.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if `try_reserve` fails on either vector.
    #[inline]
    pub fn reserve_additional(&mut self, extra_nodes: usize, extra_bytes: usize) -> DFDLResult<()> {
        // Only invoke `try_reserve` when a non-zero increment is requested.
        if extra_nodes > 0 {
            self.nodes.try_reserve(extra_nodes).map_err(|_| {
                DFDLError::limit_static(
                    dfdl_types::LimitKind::OutOfMemory,
                    "InfosetArena node capacity allocation failed",
                )
            })?;
        }
        if extra_bytes > 0 {
            self.bytes.try_reserve(extra_bytes).map_err(|_| {
                DFDLError::limit_static(
                    dfdl_types::LimitKind::OutOfMemory,
                    "InfosetArena byte slab allocation failed",
                )
            })?;
        }
        Ok(())
    }

    /// Returns the root `ArenaNodeId`, if populated.
    ///
    /// # Arguments
    /// - `&self`: The arena to inspect.
    ///
    /// # Returns
    /// `Some(ArenaNodeId)` when a root element exists, or `None` if empty or stripped.
    #[inline]
    #[must_use]
    pub const fn root(&self) -> Option<ArenaNodeId> {
        self.root
    }

    /// Returns the count of visible (surviving) element nodes in this arena.
    ///
    /// # Arguments
    /// - `&self`: The arena to inspect.
    ///
    /// # Returns
    /// Number of surviving nodes (excludes rolled-back or hidden-stripped nodes).
    #[inline]
    #[must_use]
    pub const fn node_count(&self) -> usize {
        self.visible_nodes
    }

    /// Returns the current allocated node vector capacity (useful for allocation stability tests).
    ///
    /// # Arguments
    /// - `&self`: The arena to inspect.
    ///
    /// # Returns
    /// Capacity of `self.nodes` in elements.
    #[inline]
    #[must_use]
    pub const fn nodes_capacity(&self) -> usize {
        self.nodes.capacity()
    }

    /// Returns the current allocated byte-slab capacity.
    ///
    /// # Arguments
    /// - `&self`: The arena to inspect.
    ///
    /// # Returns
    /// Capacity of `self.bytes` in bytes.
    #[inline]
    #[must_use]
    pub const fn bytes_capacity(&self) -> usize {
        self.bytes.capacity()
    }

    /// Returns the number of initialized bytes currently stored in `Self::bytes`.
    ///
    /// # Arguments
    /// - `&self`: The arena to inspect.
    ///
    /// # Returns
    /// Current byte length of the `bytes` slab.
    #[inline]
    #[must_use]
    pub const fn bytes_len(&self) -> usize {
        self.bytes.len()
    }

    /// Borrows the entire backing byte slab slice for direct span decoding during arena unparsing.
    ///
    /// # Arguments
    /// - `&self`: The arena whose slab is borrowed.
    ///
    /// # Returns
    /// Contiguous `&[u8]` slice covering `[0 .. self.bytes_len()]`.
    #[inline]
    #[must_use]
    pub fn bytes_slab(&self) -> &[u8] {
        self.bytes.as_slice()
    }

    /// Returns an immutable reference to `id`, if valid.
    ///
    /// # Arguments
    /// - `&self`: The arena to query.
    /// - `id`: 0-based `ArenaNodeId` handle.
    ///
    /// # Returns
    /// `Some(&ArenaNode)` if `id.0` is within `self.nodes`, or `None` if out of bounds.
    #[inline]
    #[must_use]
    pub fn node(&self, id: ArenaNodeId) -> Option<&ArenaNode> {
        self.nodes.get(id.0 as usize)
    }

    /// Iterates directly over children of `id` without allocating.
    ///
    /// # Arguments
    /// - `&self`: The arena containing `id`.
    /// - `id`: Parent `ArenaNodeId` whose direct children are traversed in insertion order.
    ///
    /// # Returns
    /// An `ArenaChildIter` yielding `(ArenaNodeId, &ArenaNode)` pairs (empty if `id` is
    /// invalid or childless).
    #[inline]
    #[must_use]
    pub fn children(&self, id: ArenaNodeId) -> ArenaChildIter<'_> {
        // Default to `ARENA_NONE` if `id` is invalid so iteration yields zero items.
        let first = self.node(id).map_or(ARENA_NONE, |n| n.first_child);
        ArenaChildIter {
            arena: self,
            curr: first,
        }
    }

    /// Borrows a byte slice stored inside `Self::bytes`.
    ///
    /// # Arguments
    /// - `&self`: The arena containing the byte slab.
    /// - `span`: `(offset, len)` span descriptor referencing `self.bytes`.
    ///
    /// # Returns
    /// The referenced `&[u8]` subslice, or an empty `&[]` slice if `span` overflows or is out of bounds.
    #[inline]
    #[must_use]
    pub fn bytes_span(&self, span: ArenaBytesSpan) -> &[u8] {
        let start = span.offset as usize;
        // Saturate end computation to avoid debug overflow before bounds-checked `.get()`.
        let end = start.saturating_add(span.len as usize);
        self.bytes.get(start..end).unwrap_or(&[])
    }

    /// Borrows a UTF-8 string stored inside `Self::bytes`.
    ///
    /// # Arguments
    /// - `&self`: The arena containing the byte slab.
    /// - `span`: `(offset, len)` span descriptor referencing UTF-8 bytes in `self.bytes`.
    ///
    /// # Returns
    /// The decoded `&str` slice, or `""` if `span` is invalid or fails UTF-8 validation.
    #[inline]
    #[must_use]
    pub fn str_span(&self, span: ArenaBytesSpan) -> &str {
        core::str::from_utf8(self.bytes_span(span)).unwrap_or("")
    }

    /// Appends raw bytes into the internal slab and returns their `ArenaBytesSpan`.
    ///
    /// # Arguments
    /// - `&mut self`: The arena whose byte slab is extended.
    /// - `data`: Raw octets to copy into `self.bytes`.
    ///
    /// # Returns
    /// An `ArenaBytesSpan` locating the newly appended bytes in `self.bytes`.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if the slab offset or slice length exceeds
    /// `u32::MAX`, or if fallible capacity growth in `try_extend_from_slice` fails.
    #[inline]
    pub fn push_bytes(&mut self, data: &[u8]) -> DFDLResult<ArenaBytesSpan> {
        // Guard slab offset against `u32::MAX` overflow before appending.
        let offset = u32::try_from(self.bytes.len()).map_err(|_| {
            DFDLError::limit_static(
                dfdl_types::LimitKind::TunableLimit,
                "InfosetArena byte slab offset exceeds u32::MAX",
            )
        })?;
        // Guard payload length against `u32::MAX` so `ArenaBytesSpan::len` stays lossless.
        let len = u32::try_from(data.len()).map_err(|_| {
            DFDLError::limit_static(
                dfdl_types::LimitKind::TunableLimit,
                "InfosetArena value byte length exceeds u32::MAX",
            )
        })?;
        // Ensure total slab length after append never exceeds `u32::MAX` on 64-bit targets.
        if offset.checked_add(len).is_none() {
            return Err(DFDLError::limit_static(
                dfdl_types::LimitKind::TunableLimit,
                "InfosetArena byte slab size exceeds u32::MAX",
            ));
        }
        // Fallibly reserve and extend `self.bytes` without aborting on OOM.
        try_extend_from_slice(&mut self.bytes, data)?;
        Ok(ArenaBytesSpan { offset, len })
    }

    /// Appends a UTF-8 string into the internal slab and returns its `ArenaBytesSpan`.
    ///
    /// # Arguments
    /// - `&mut self`: The arena whose byte slab is extended.
    /// - `s`: UTF-8 string slice to intern into `self.bytes`.
    ///
    /// # Returns
    /// An `ArenaBytesSpan` pointing to the UTF-8 bytes inside `self.bytes`.
    ///
    /// # Errors
    /// Propagates `DFDLErrorKind::ImplementationLimit` from `Self::push_bytes`.
    #[inline]
    pub fn push_str(&mut self, s: &str) -> DFDLResult<ArenaBytesSpan> {
        self.push_bytes(s.as_bytes())
    }

    /// Converts an owned `DfdlValue` into an `ArenaValue`, copying variable-length payloads
    /// into the internal byte slab.
    ///
    /// # Arguments
    /// - `&mut self`: The arena whose slab stores variable-length payloads.
    /// - `val`: Typed scalar `DfdlValue` to encode into a compact `Copy` `ArenaValue`.
    ///
    /// # Returns
    /// The encoded `ArenaValue`, storing fixed-width primitives and canonical binary calendars
    /// inline and interning strings, `hexBinary`, decimals, and raw calendar strings into `self.bytes`.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if interning any slab-backed payload fails.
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
            // Preserve compact binary calendars inline; intern non-canonical fallback text in the slab.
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

    /// Fallibly reconstructs an owned `DfdlValue` from an `ArenaValue`.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if allocating string or byte buffers fails.
    pub fn try_to_dfdl_value(&self, val: &ArenaValue) -> DFDLResult<DfdlValue> {
        let try_clone_str = |sp: ArenaBytesSpan| -> DFDLResult<String> {
            let s = self.str_span(sp);
            let mut out = String::new();
            out.try_reserve(s.len()).map_err(|_| {
                DFDLError::limit_static(
                    dfdl_types::LimitKind::OutOfMemory,
                    "InfosetArena string materialization allocation failed",
                )
            })?;
            out.push_str(s);
            Ok(out)
        };
        match *val {
            ArenaValue::String(sp) => Ok(DfdlValue::String(try_clone_str(sp)?)),
            ArenaValue::Int(v) => Ok(DfdlValue::Int(v)),
            ArenaValue::Long(v) => Ok(DfdlValue::Long(v)),
            ArenaValue::Short(v) => Ok(DfdlValue::Short(v)),
            ArenaValue::Byte(v) => Ok(DfdlValue::Byte(v)),
            ArenaValue::UnsignedLong(v) => Ok(DfdlValue::UnsignedLong(v)),
            ArenaValue::UnsignedInt(v) => Ok(DfdlValue::UnsignedInt(v)),
            ArenaValue::UnsignedShort(v) => Ok(DfdlValue::UnsignedShort(v)),
            ArenaValue::UnsignedByte(v) => Ok(DfdlValue::UnsignedByte(v)),
            ArenaValue::Boolean(v) => Ok(DfdlValue::Boolean(v)),
            ArenaValue::Float(v) => Ok(DfdlValue::Float(v)),
            ArenaValue::Double(v) => Ok(DfdlValue::Double(v)),
            ArenaValue::HexBinary(sp) => {
                let mut out = Vec::new();
                try_extend_from_slice(&mut out, self.bytes_span(sp))?;
                Ok(DfdlValue::HexBinary(out))
            }
            ArenaValue::DateTime(b) => Ok(DfdlValue::DateTime(CalendarDateTime::Binary(b))),
            ArenaValue::Date(b) => Ok(DfdlValue::Date(CalendarDate::Binary(b))),
            ArenaValue::Time(b) => Ok(DfdlValue::Time(CalendarTime::Binary(b))),
            ArenaValue::DateTimeRaw(sp) => Ok(DfdlValue::DateTime(CalendarDateTime::Raw(
                try_clone_str(sp)?.into_boxed_str(),
            ))),
            ArenaValue::DateRaw(sp) => Ok(DfdlValue::Date(CalendarDate::Raw(
                try_clone_str(sp)?.into_boxed_str(),
            ))),
            ArenaValue::TimeRaw(sp) => Ok(DfdlValue::Time(CalendarTime::Raw(
                try_clone_str(sp)?.into_boxed_str(),
            ))),
            ArenaValue::Decimal(sp) => Ok(DfdlValue::Decimal(try_clone_str(sp)?)),
        }
    }

    /// Reconstructs an owned `DfdlValue` from an `ArenaValue`.
    ///
    /// Prefer [`Self::try_to_dfdl_value`] for explicit OOM propagation.
    #[must_use]
    pub fn to_dfdl_value(&self, val: &ArenaValue) -> DfdlValue {
        self.try_to_dfdl_value(val)
            .unwrap_or_else(|_| DfdlValue::String(String::new()))
    }

    /// Captures an O(1) rollback checkpoint covering nodes, slab bytes, stack, and active parent links.
    ///
    /// # Arguments
    /// - `&self`: The arena state to snapshot prior to entering a Point of Uncertainty.
    ///
    /// # Returns
    /// An `ArenaCheckpoint` capable of restoring all arena state and intrusive sibling links
    /// via `Self::rollback` in O(1) time.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Points of Uncertainty)
    #[inline]
    #[must_use]
    pub fn checkpoint(&self) -> ArenaCheckpoint {
        let top_parent_id = self.stack.last().copied();
        // Snapshot the open parent's child-list tail so speculative siblings appended later can be unlinked.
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
            names_len: self.names.len(),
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

    /// Restores the arena to `cp`, preserving allocated backing capacities.
    ///
    /// Runs in O(1) when speculative activity stayed inside the checkpointed container.
    /// If the speculative branch popped past `cp.top_parent_id` via `end_element` and appended
    /// siblings to enclosing ancestors, repairs the open stack and trims any dangling links
    /// pointing at truncated node indices (`>= cp.nodes_len`).
    #[inline]
    pub fn rollback(&mut self, cp: ArenaCheckpoint) {
        let same_top_stack = self.stack.len() >= cp.stack_len
            && (cp.stack_len == 0
                || self.stack.get(cp.stack_len.saturating_sub(1)).copied() == cp.top_parent_id);
        // Truncate contiguous vectors in O(1) without releasing capacity.
        self.nodes.truncate(cp.nodes_len);
        self.bytes.truncate(cp.bytes_len);
        // Never truncate schema-bound `names` (owned by `schema_uid`, not speculative nodes).
        if self.schema_uid == 0 {
            self.names.truncate(cp.names_len);
        }
        self.root = cp.root;
        self.visible_nodes = cp.visible_nodes;
        self.any_hidden = cp.any_hidden;

        if same_top_stack {
            // Fast O(1) path: no `end_element` popped past `cp.top_parent_id`.
            self.stack.truncate(cp.stack_len);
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
            return;
        }

        // Cross-`end_element` recovery path: rebuild open stack from `cp.top_parent_id` via
        // parent pointers and sever any ancestor child links pointing at truncated nodes.
        self.stack.clear();
        let mut cursor = cp.top_parent_id.map_or(ARENA_NONE, |id| id.0);
        let mut steps = 0usize;
        while cursor != ARENA_NONE && steps <= cp.nodes_len {
            steps = steps.saturating_add(1);
            if try_push(&mut self.stack, ArenaNodeId(cursor)).is_err() {
                break;
            }
            cursor = self
                .nodes
                .get(cursor as usize)
                .map_or(ARENA_NONE, |n| n.parent);
        }
        self.stack.reverse();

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

        // Trim any child links on enclosing ancestors that reference truncated nodes (`>= cp.nodes_len`).
        for idx in 0..self.stack.len() {
            let Some(aid) = self.stack.get(idx).copied() else {
                break;
            };
            if Some(aid) == cp.top_parent_id {
                continue;
            }
            let needs_trim = self.nodes.get(aid.0 as usize).is_some_and(|a| {
                a.last_child != ARENA_NONE && (a.last_child as usize) >= cp.nodes_len
            });
            if !needs_trim {
                continue;
            }
            let mut c = self
                .nodes
                .get(aid.0 as usize)
                .map_or(ARENA_NONE, |a| a.first_child);
            let mut new_first = ARENA_NONE;
            let mut new_last = ARENA_NONE;
            let mut new_count: u32 = 0;
            while c != ARENA_NONE && (c as usize) < cp.nodes_len {
                let next = self
                    .nodes
                    .get(c as usize)
                    .map_or(ARENA_NONE, |n| n.next_sibling);
                if new_first == ARENA_NONE {
                    new_first = c;
                }
                new_last = c;
                new_count = new_count.saturating_add(1);
                c = next;
            }
            if new_last != ARENA_NONE {
                if let Some(tail) = self.nodes.get_mut(new_last as usize) {
                    tail.next_sibling = ARENA_NONE;
                }
            }
            if let Some(a) = self.nodes.get_mut(aid.0 as usize) {
                a.first_child = new_first;
                a.last_child = new_last;
                a.child_count = new_count;
            }
        }
    }

    /// Validates node-count limits and computes the next 0-based `u32` node index.
    ///
    /// # Arguments
    /// - `&self`: The arena to inspect before inserting a node.
    ///
    /// # Returns
    /// The next 0-based `u32` index (`self.nodes.len()`) when within limits.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if `ResourceLimits::max_infoset_nodes`
    /// would be exceeded or if `self.nodes.len()` exceeds `u32::MAX`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) (Implementation-Defined Limits)
    #[inline]
    pub(super) fn check_next_node(&self) -> DFDLResult<u32> {
        // Compute total allocated node count including the pending insertion.
        let next_count = self.nodes.len().saturating_add(1);
        if !self.limits.check_infoset_nodes(next_count) {
            return Err(DFDLError::limit(
                dfdl_types::LimitKind::InfosetNodes,
                "Infoset node count limit exceeded",
            ));
        }
        // Ensure the index fits strictly below `ARENA_NONE` (`u32::MAX`) so sentinel cannot collide.
        if self.nodes.len() >= ARENA_NONE as usize {
            return Err(DFDLError::limit_static(
                dfdl_types::LimitKind::InfosetNodes,
                "InfosetArena node index exceeds ARENA_NONE sentinel bound",
            ));
        }
        u32::try_from(self.nodes.len()).map_err(|_| {
            DFDLError::limit_static(
                dfdl_types::LimitKind::InfosetNodes,
                "InfosetArena node index exceeds u32::MAX",
            )
        })
    }

    /// Allocates a new `ArenaNode`, appends it to `self.nodes`, and links it to the active parent.
    ///
    /// Updates `parent`, `first_child`, `last_child`, `next_sibling`, `child_count`, `root`,
    /// `visible_nodes`, and `any_hidden` atomically with respect to fallible capacity checks.
    ///
    /// # Arguments
    /// - `&mut self`: The arena receiving the new node.
    /// - `name`: Qualified name of the element (`QName`).
    /// - `state`: Initial semantic state (`ArenaElementState`).
    /// - `is_hidden`: `true` if the element belongs to a DFDL hidden group.
    /// - `nil_attribute`: Optional explicit `xsi:nil` boolean attribute.
    /// - `location`: Optional `(start_bit, bit_length)` representation span in 0-based bits.
    ///
    /// # Returns
    /// The `ArenaNodeId` assigned to the newly appended node.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if node limits are exceeded or `try_push`
    /// fails to grow `self.nodes`.
    #[inline]
    pub(super) fn alloc_and_link_node(
        &mut self,
        name_id: ArenaNameId,
        state: ArenaElementState,
        is_hidden: bool,
        nil_attribute: Option<bool>,
        location: Option<(usize, usize)>,
    ) -> DFDLResult<ArenaNodeId> {
        let raw_id = self.check_next_node()?;
        // Link under the current open container on `stack`, or mark as root-level (`ARENA_NONE`).
        let parent_raw = self.stack.last().map_or(ARENA_NONE, |id| id.0);
        // Reject a second top-level root element before allocating so `visible_nodes` stays exact.
        if parent_raw == ARENA_NONE && self.root.is_some() {
            return Err(DFDLError::parse_static(
                dfdl_types::ParseKind::InputSourceError,
                "InfosetArena already has a root element",
            ));
        }
        // Encode absent locations as sentinel bits alongside the packed flags byte.
        let (loc_start, loc_len_and_flags) =
            encode_location_and_flags(location, encode_flags(is_hidden, nil_attribute));
        let node = ArenaNode {
            name_id,
            state,
            parent: parent_raw,
            first_child: ARENA_NONE,
            last_child: ARENA_NONE,
            next_sibling: ARENA_NONE,
            child_count: 0,
            loc_start,
            loc_len_and_flags,
        };
        // Fallibly push before mutating parent links so OOM leaves the tree untouched.
        try_push(&mut self.nodes, node)?;
        let id = ArenaNodeId(raw_id);
        if parent_raw != ARENA_NONE {
            // Append to the parent's singly-linked child tail in O(1).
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
            // Stitch the previous tail's `next_sibling` pointer to the new child.
            if prev_last != ARENA_NONE {
                if let Some(prev_node) = self.nodes.get_mut(prev_last as usize) {
                    prev_node.next_sibling = raw_id;
                }
            }
        } else if self.root.is_none() {
            // Record the first top-level node as the document root.
            self.root = Some(id);
        }
        // Track visible count and sticky hidden-group marker for O(1) strip short-circuiting.
        self.visible_nodes = self.visible_nodes.saturating_add(1);
        if is_hidden {
            self.any_hidden = true;
        }
        Ok(id)
    }

}

/// `InfosetArena` tree-building, hidden-stripping, mutation, lookup, and subtree-copy operations.
mod ops;
/// Lossless `InfosetDocument` ingest/materialize codec and `InfosetEventSink` / `InfosetSource` adapters.
mod codec;

pub use codec::InfosetArenaSource;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
