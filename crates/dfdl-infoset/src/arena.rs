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
use super::events::{InfosetEvent, InfosetEventSink, InfosetSource};
use super::state::ElementState;
use super::tree::{bare_local_name, InfosetDocument, InfosetElement, InfosetNode};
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
const LOC_NONE: u64 = u64::MAX;

/// Bit-mask covering the lower 56 bits of `ArenaNode::loc_len_and_flags` storing `loc_len`.
///
/// Supports spans up to 2^56 - 2 bits (~9 petabytes) while reserving the upper 8 bits for
/// packed node flags so `ArenaNode` fits cleanly in 64 bytes (2 nodes per 128 B cache line).
const LOC_LEN_MASK: u64 = (1u64 << 56) - 1;

/// Sentinel `loc_len` value (within the lower 56 bits) encoding `location == None`.
const LOC_LEN_NONE: u64 = LOC_LEN_MASK;

/// Bit shift locating the packed `flags` byte inside `ArenaNode::loc_len_and_flags`.
const FLAGS_SHIFT: u32 = 56;

/// Bit-mask flag (bit 0) marking an element node that originated inside a DFDL hidden group.
///
/// # Normative References
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
const FLAG_HIDDEN: u8 = 1 << 0;

/// Bit-mask flag (bit 1) indicating whether an explicit `xsi:nil` attribute is recorded.
///
/// When clear, `ArenaNode::nil_attribute()` returns `None` regardless of `FLAG_NIL_ATTR_VAL`.
const FLAG_HAS_NIL_ATTR: u8 = 1 << 1;

/// Bit-mask flag (bit 2) storing the boolean value of `xsi:nil` when `FLAG_HAS_NIL_ATTR` is set.
///
/// # Normative References
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nil Properties)
const FLAG_NIL_ATTR_VAL: u8 = 1 << 2;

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
const fn pack_loc_len_and_flags(loc_len: u64, flags: u8) -> u64 {
    (loc_len & LOC_LEN_MASK) | ((flags as u64) << FLAGS_SHIFT)
}

/// Encodes an optional `(start_bit, bit_length)` span together with `flags`.
#[inline]
fn encode_location_and_flags(location: Option<(usize, usize)>, flags: u8) -> (u64, u64) {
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
const fn encode_flags(is_hidden: bool, nil_attribute: Option<bool>) -> u8 {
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
    root: Option<ArenaNodeId>,
    /// Count of visible (surviving) nodes before speculative insertion.
    visible_nodes: usize,
    /// Whether any hidden-group element existed in the arena prior to the checkpoint.
    any_hidden: bool,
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
    limits: ResourceLimits,
    /// Contiguous node table indexed by `ArenaNodeId`.
    nodes: Vec<ArenaNode>,
    /// Contiguous byte slab holding UTF-8 strings, `hexBinary` octets, decimals, and raw calendars.
    bytes: Vec<u8>,
    /// Interned `QName` pool indexed by [`ArenaNode::name_id`] (`O1`).
    names: Vec<QName>,
    /// Bound `SemanticSchema::schema_uid()` when `names` mirrors schema `NodeId` slots (`0` = unbound).
    schema_uid: usize,
    /// Handle to the document's root element (`None` when empty or stripped).
    root: Option<ArenaNodeId>,
    /// Active open-element stack used to link children during streaming construction.
    stack: Vec<ArenaNodeId>,
    /// Number of surviving visible nodes (updated on insertion, rollback, and hidden stripping).
    visible_nodes: usize,
    /// Fast-path flag indicating whether any node with `is_hidden == true` was ever inserted.
    any_hidden: bool,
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
    fn intern_qname(&mut self, name: QName) -> DFDLResult<ArenaNameId> {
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
    fn check_next_node(&self) -> DFDLResult<u32> {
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
    fn alloc_and_link_node(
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

/// Unit tests covering `InfosetArena` memory layout invariants, O(1) reuse, rollback,
/// hidden-group stripping, and lossless round-tripping across every `DfdlValue` variant.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use core::mem::size_of;
    use dfdl_types::error::DFDLErrorKind;

    /// Verifies compile-time type size budgets and zero-growth capacity reuse across `reset()`.
    #[test]
    fn test_arena_layout_sizes_and_reusable_capacity() {
        // Assert runtime size checks match compile-time layout budgets.
        assert!(size_of::<ArenaValue>() <= 24);
        assert!(size_of::<ArenaElementState>() <= 24);
        assert!(size_of::<ArenaNode>() <= 80);

        // Arrange: pre-allocate arena and populate a 3-node Infoset tree with slab string + uint.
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
            .push_simple_value(
                q_b.clone(),
                &DfdlValue::UnsignedInt(42),
                false,
                Some((40, 32)),
            )
            .unwrap();
        arena.end_element(&q_root).unwrap();

        // Capture allocated capacities and reset the arena.
        let cap_nodes = arena.nodes_capacity();
        let cap_bytes = arena.bytes_capacity();
        assert_eq!(arena.node_count(), 3);

        arena.reset();
        assert_eq!(arena.node_count(), 0);
        assert!(arena.root().is_none());
        assert_eq!(arena.nodes_capacity(), cap_nodes);
        assert_eq!(arena.bytes_capacity(), cap_bytes);

        // Act/Assert: second parse reuses exact capacities with zero heap growth.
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

    /// Verifies O(1) `checkpoint`/`rollback` restoration and in-place hidden-group pruning.
    #[test]
    fn test_arena_checkpoint_rollback_and_hidden_strip() {
        // Arrange: open namespaced root and insert one visible child before taking a checkpoint.
        let mut arena = InfosetArena::new();
        let q_root = QName::with_namespace("urn:test", "root", Some("t"));
        let q_vis = QName::local("vis");
        let q_hid = QName::local("hid");

        arena.start_element(q_root.clone(), false, None).unwrap();
        arena
            .push_simple_arena_value(q_vis.clone(), ArenaValue::Int(10), false, None)
            .unwrap();

        // Speculatively insert hidden and visible nodes, then roll back.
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

        // Add hidden node followed by a visible sibling, then strip hidden nodes in place.
        arena
            .push_simple_arena_value(q_hid, ArenaValue::Int(77), true, None)
            .unwrap();
        arena
            .push_simple_arena_value(q_vis, ArenaValue::Int(20), false, None)
            .unwrap();
        arena.end_element(&q_root).unwrap();
        assert_eq!(arena.node_count(), 4);

        // Assert: hidden child is unlinked and materialized `InfosetDocument` contains only 3 nodes.
        arena.strip_hidden_in_place();
        assert_eq!(arena.node_count(), 3);
        let doc = arena.to_document().unwrap();
        assert_eq!(doc.total_nodes, 3);
        let root = doc.root.unwrap();
        assert_eq!(root.children.len(), 2);
    }

    /// Verifies lossless `from_document`/`to_document` round-trip across all `DfdlValue` and
    /// `ElementState` variants, including nilled containers, empty leaves, locations, and raw calendars.
    #[test]
    fn test_arena_document_roundtrip_all_value_variants() {
        // Arrange: build a complex root with location metadata and a nilled nested container.
        let mut root = InfosetElement::complex(QName::with_namespace("urn:r", "root", Some("r")));
        root.location = Some((0, 512));

        let mut nested = InfosetElement::complex(QName::local("nested"));
        nested
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                QName::local("empty"),
                ElementState::Empty,
            )))
            .unwrap();
        // Per GFD-R-P.240 §4.2, a nilled element has no children or data value.
        let mut nil_elem = InfosetElement::simple(QName::local("nilled"), ElementState::Nil)
            .with_nil_attribute(Some(true));
        nil_elem.location = Some((512, 0));

        // Cover every scalar variant, including canonical binary calendars and raw lexical fallbacks.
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
            (
                "hex",
                DfdlValue::HexBinary(alloc::vec![0xDE, 0xAD, 0xBE, 0xEF]),
                None,
            ),
            ("dec", DfdlValue::Decimal(String::from("12345.6789")), None),
            (
                "dt_bin",
                DfdlValue::DateTime("2026-12-18T07:35:00Z".into()),
                None,
            ),
            ("d_bin", DfdlValue::Date("2026-12-18".into()), None),
            ("t_bin", DfdlValue::Time("07:35:00".into()), None),
            (
                "dt_raw",
                DfdlValue::DateTime("2026-12-18T07:35:00.1234567890".into()),
                None,
            ),
            ("d_raw", DfdlValue::Date(" 2026-12-18".into()), None),
            ("t_raw", DfdlValue::Time("12:00:00.0000000001".into()), None),
        ];

        for (name, val, loc) in samples {
            let mut el = InfosetElement::simple(QName::local(name), ElementState::Value(val));
            el.location = loc;
            root.try_add_child(InfosetNode::Element(el)).unwrap();
        }
        // Per GFD-R-P.240 §4.2, a nilled complex element retains `NoValue` + `nil_attribute: Some(true)`.
        let nil_complex =
            InfosetElement::complex(QName::local("nil_cx")).with_nil_attribute(Some(true));
        let mut nil_complex_with_child =
            InfosetElement::complex(QName::local("nil_cx_child")).with_nil_attribute(Some(true));
        nil_complex_with_child
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                QName::local("ignored"),
                ElementState::Value(DfdlValue::Int(1)),
            )))
            .unwrap();
        root.try_add_child(InfosetNode::Element(nested)).unwrap();
        root.try_add_child(InfosetNode::Element(nil_elem)).unwrap();
        root.try_add_child(InfosetNode::Element(nil_complex))
            .unwrap();
        root.try_add_child(InfosetNode::Element(nil_complex_with_child))
            .unwrap();

        // Act: ingest into `InfosetArena` and materialize back to `InfosetDocument`.
        let doc = InfosetDocument::with_root(root);
        let arena = InfosetArena::from_document(&doc).unwrap();
        let roundtrip = arena.to_document().unwrap();

        // Assert: tree structure, values, locations, and total node counts match identically.
        assert_eq!(roundtrip, doc);
        assert_eq!(roundtrip.total_nodes, doc.total_nodes);
        assert_eq!(roundtrip.root.as_ref().unwrap().location, Some((0, 512)));

        // Assert: serialized event stream is identical before and after arena round-trip.
        let collect_events = |d: &InfosetDocument| {
            use crate::events::InfosetSource;
            let mut src = crate::tree::InfosetTreeSource::from_document(d).unwrap();
            let mut out = Vec::new();
            while let Some(ev) = src.next_event().unwrap() {
                out.push(ev);
            }
            out
        };
        assert_eq!(collect_events(&roundtrip), collect_events(&doc));
    }

    /// Verifies `P0-1`/`P1-1`/`P1-2`/`P2-3` arena fixes: `try_with_capacity`, `try_to_dfdl_value`,
    /// rollback across `end_element`, duplicate-root rejection, `LOC_NONE` clamping, and deep
    /// iterative `ingest_document`/`strip_hidden_in_place`/`to_document` round-trip.
    #[test]
    fn test_arena_audit_fixes_rollback_limits_and_deep_tree() {
        let mut arena = InfosetArena::try_with_capacity(8, 64).unwrap();
        let q_root = QName::local("root");
        let q_grp = QName::local("grp");
        let q_a = QName::local("a");
        let q_b = QName::local("b");

        let root_id = arena.start_element(q_root.clone(), false, None).unwrap();
        // Duplicate root rejection when stack is empty.
        let mut dup = InfosetArena::new();
        dup.push_leaf_state(q_a.clone(), ArenaElementState::Empty, false, None, None)
            .unwrap();
        assert_eq!(
            dup.push_leaf_state(q_b.clone(), ArenaElementState::Empty, false, None, None)
                .unwrap_err()
                .kind,
            DFDLErrorKind::Parse
        );

        // LOC_NONE sentinel collision guard at `usize::MAX`.
        arena.set_node_location(root_id, usize::MAX, 0);
        assert!(arena.node(root_id).unwrap().location().is_some());

        // `try_to_dfdl_value` round-trips slab-backed values.
        let sp = arena.push_str("ok").unwrap();
        assert_eq!(
            arena.try_to_dfdl_value(&ArenaValue::String(sp)).unwrap(),
            DfdlValue::String(String::from("ok"))
        );

        // Rollback across `end_element`: checkpoint inside `grp`, close `grp`, append `b` to `root`, roll back.
        let grp_id = arena.start_element(q_grp.clone(), false, None).unwrap();
        arena
            .push_simple_arena_value(q_a.clone(), ArenaValue::Int(1), false, None)
            .unwrap();
        let cp = arena.checkpoint();
        arena
            .push_simple_arena_value(q_a.clone(), ArenaValue::Int(2), false, None)
            .unwrap();
        arena.end_element(&q_grp).unwrap();
        arena
            .push_simple_arena_value(q_b, ArenaValue::Int(3), false, None)
            .unwrap();
        assert_eq!(arena.node(root_id).unwrap().child_count, 2);

        arena.rollback(cp);
        assert_eq!(arena.node(root_id).unwrap().child_count, 1);
        assert_eq!(arena.node(root_id).unwrap().last_child, grp_id.0);
        assert_eq!(arena.node(grp_id).unwrap().child_count, 1);
        // Stack must be restored so pushing `a` links under `grp`, and `end_element(grp)` succeeds.
        arena
            .push_simple_arena_value(q_a, ArenaValue::Int(9), false, None)
            .unwrap();
        assert_eq!(arena.node(grp_id).unwrap().child_count, 2);
        arena.end_element(&q_grp).unwrap();
        arena.end_element(&q_root).unwrap();

        // Deep 250-level iterative ingest/strip/materialize round-trip (default max depth 256).
        let mut curr =
            InfosetElement::simple(QName::local("leaf"), ElementState::Value(DfdlValue::Int(7)))
                .with_hidden(true);
        for _ in 0..249 {
            let mut p = InfosetElement::complex(QName::local("d"));
            p.try_add_child(InfosetNode::Element(curr)).unwrap();
            curr = p;
        }
        let deep_doc = InfosetDocument::with_root(curr);
        let mut deep_arena = InfosetArena::from_document(&deep_doc).unwrap();
        assert_eq!(deep_arena.node_count(), 250);
        deep_arena.try_strip_hidden_in_place().unwrap();
        assert_eq!(deep_arena.node_count(), 249);
        let mat = deep_arena.to_document().unwrap();
        assert_eq!(mat.total_nodes, 249);
    }

    /// Verifies `ArenaChildBatch` commit semantics, early partial drops, zero-push drops,
    /// limit/stack error handling, overflow rejection, checkpoint rollback, and hidden stripping.
    #[test]
    fn test_arena_child_batch_semantics() {
        let q_root = QName::local("root");
        let q_a = QName::local("a");
        let q_b = QName::local("b");
        let q_c = QName::local("c");
        let q_h = QName::local("h");

        // Opening a batch with no active parent fails with `Parse`.
        let mut arena = InfosetArena::new();
        assert_eq!(
            arena.begin_child_batch(2, false).err().map(|e| e.kind),
            Some(dfdl_types::error::DFDLErrorKind::Parse)
        );

        let root_id = arena.start_element(q_root.clone(), false, None).unwrap();

        // Zero-push batch drop leaves parent untouched.
        {
            let batch = arena.begin_child_batch(3, false).unwrap();
            drop(batch);
        }
        assert_eq!(arena.node(root_id).unwrap().child_count, 0);
        assert_eq!(arena.node(root_id).unwrap().first_child, ARENA_NONE);
        assert_eq!(arena.node(root_id).unwrap().last_child, ARENA_NONE);

        // Full batch commit on empty parent links sibling chain and records locations.
        let mut batch = arena.begin_child_batch(2, false).unwrap();
        let a_id = batch
            .push_simple(q_a.clone(), ArenaValue::Int(10), Some((0, 32)))
            .unwrap();
        let sp = batch.push_bytes(b"hi").unwrap();
        assert_eq!(batch.arena().bytes_span(sp), b"hi");
        let b_id = batch
            .push_simple(q_b.clone(), ArenaValue::String(sp), Some((32, 16)))
            .unwrap();
        // Exceeding `expected_count` returns `ImplementationLimit` without mutating the batch.
        assert_eq!(
            batch
                .push_simple(q_c.clone(), ArenaValue::Int(99), None)
                .err()
                .map(|e| e.kind),
            Some(dfdl_types::error::DFDLErrorKind::ImplementationLimit)
        );
        batch.finish();

        let root = arena.node(root_id).unwrap();
        assert_eq!(root.child_count, 2);
        assert_eq!(root.first_child, a_id.0);
        assert_eq!(root.last_child, b_id.0);
        assert_eq!(arena.node(a_id).unwrap().next_sibling, b_id.0);
        assert_eq!(arena.node(b_id).unwrap().next_sibling, ARENA_NONE);
        assert_eq!(arena.node(a_id).unwrap().location(), Some((0, 32)));
        assert_eq!(arena.node(b_id).unwrap().location(), Some((32, 16)));
        assert_eq!(arena.visible_nodes, 3);

        // Partial batch dropped early stitches onto existing tail and seals new tail.
        let c_id = {
            let mut partial = arena.begin_child_batch(5, false).unwrap();
            partial.push_simple(q_c, ArenaValue::Int(30), None).unwrap()
        };
        assert_eq!(arena.node(b_id).unwrap().next_sibling, c_id.0);
        assert_eq!(arena.node(c_id).unwrap().next_sibling, ARENA_NONE);
        assert_eq!(arena.node(root_id).unwrap().last_child, c_id.0);
        assert_eq!(arena.node(root_id).unwrap().child_count, 3);
        assert_eq!(arena.visible_nodes, 4);

        // Checkpoint + batch + rollback restores exact pre-batch state.
        let cp = arena.checkpoint();
        {
            let mut rb_batch = arena.begin_child_batch(2, false).unwrap();
            rb_batch
                .push_simple(q_a.clone(), ArenaValue::Int(77), None)
                .unwrap();
            rb_batch.finish();
        }
        assert_eq!(arena.node(root_id).unwrap().child_count, 4);
        arena.rollback(cp);
        assert_eq!(arena.node(root_id).unwrap().child_count, 3);
        assert_eq!(arena.node(root_id).unwrap().last_child, c_id.0);
        assert_eq!(arena.node(c_id).unwrap().next_sibling, ARENA_NONE);
        assert_eq!(arena.visible_nodes, 4);

        // Hidden batch sets `any_hidden` and is cleanly removed by `try_strip_hidden_in_place`.
        {
            let mut h_batch = arena.begin_child_batch(1, true).unwrap();
            h_batch.push_simple(q_h, ArenaValue::Int(1), None).unwrap();
            h_batch.finish();
        }
        assert_eq!(arena.node(root_id).unwrap().child_count, 4);
        assert_eq!(arena.visible_nodes, 5);
        arena.try_strip_hidden_in_place().unwrap();
        assert_eq!(arena.node(root_id).unwrap().child_count, 3);
        assert_eq!(arena.visible_nodes, 4);
        assert_eq!(arena.node(c_id).unwrap().next_sibling, ARENA_NONE);

        // `max_infoset_nodes` limit rejects batches whose `len + expected_count` exceeds the cap.
        let limits = dfdl_types::limits::ResourceLimits {
            max_infoset_nodes: 2,
            ..Default::default()
        };
        let mut limited = InfosetArena::with_limits(limits);
        limited.start_element(q_root, false, None).unwrap();
        assert_eq!(
            limited.begin_child_batch(2, false).err().map(|e| e.kind),
            Some(dfdl_types::error::DFDLErrorKind::ImplementationLimit)
        );
        // Exactly reaching the limit (`1 + 1 == 2`) succeeds.
        let mut ok_batch = limited.begin_child_batch(1, false).unwrap();
        ok_batch.push_simple(q_a, ArenaValue::Int(1), None).unwrap();
        ok_batch.finish();
        assert_eq!(limited.node_count(), 2);
    }

    #[test]
    fn test_o1_schema_bound_names_copy_node_and_reset_reuse() {
        assert!(core::mem::size_of::<ArenaNode>() <= 64);
        assert!(!core::mem::needs_drop::<ArenaNode>());

        let q_root = QName::local("root");
        let q_a = QName::local("a");
        let q_b = QName::local("b");
        let slots = [Some(&q_root), None, Some(&q_a), Some(&q_b)];

        let mut arena = InfosetArena::with_capacity(8, 32);
        arena
            .bind_schema_names(42, slots.len(), |i| slots.get(i).copied().flatten())
            .unwrap();
        assert_eq!(arena.schema_uid(), 42);

        arena.start_element_id(ArenaNameId(0), false, None).unwrap();
        let mut batch = arena.begin_child_batch(2, false).unwrap();
        batch
            .push_simple_id(ArenaNameId(2), ArenaValue::UnsignedInt(11), Some((0, 32)))
            .unwrap();
        batch
            .push_simple_id(ArenaNameId(3), ArenaValue::Int(-7), Some((32, 32)))
            .unwrap();
        batch.finish();
        arena.end_element_id(ArenaNameId(0)).unwrap();

        let doc1 = arena.to_document().unwrap();
        assert_eq!(doc1.total_nodes, 3);

        // `reset()` preserves schema-bound names table and reuses capacity with zero drop loop.
        let names_cap = arena.names.capacity();
        arena.reset();
        assert_eq!(arena.schema_uid(), 42);
        assert_eq!(arena.names.len(), slots.len());
        assert_eq!(arena.names.capacity(), names_cap);

        arena
            .bind_schema_names(42, slots.len(), |i| slots.get(i).copied().flatten())
            .unwrap();
        arena.start_element_id(ArenaNameId(0), false, None).unwrap();
        arena
            .push_simple_arena_value_id(
                ArenaNameId(2),
                ArenaValue::UnsignedInt(11),
                false,
                Some((0, 32)),
            )
            .unwrap();
        arena
            .push_simple_arena_value_id(ArenaNameId(3), ArenaValue::Int(-7), false, Some((32, 32)))
            .unwrap();
        arena.end_element_id(ArenaNameId(0)).unwrap();
        assert_eq!(arena.to_document().unwrap(), doc1);
    }

    #[test]
    fn test_pivot_mediation_api_lookup_mutate_unlink_and_copy() {
        let q_root = QName::local("root");
        let q_hdr = QName::local("hdr");
        let q_a = QName::local("a");
        let q_b = QName::local("b");
        let q_c = QName::local("c");
        let q_d = QName::local("d");
        let slots = [
            Some(&q_root),
            Some(&q_hdr),
            Some(&q_a),
            Some(&q_b),
            Some(&q_c),
            Some(&q_d),
        ];

        let mut arena = InfosetArena::with_capacity(16, 64);
        arena
            .bind_schema_names(7, slots.len(), |i| slots.get(i).copied().flatten())
            .unwrap();
        let root_id = arena.start_element_id(ArenaNameId(0), false, None).unwrap();
        let hdr_id = arena.start_element_id(ArenaNameId(1), false, None).unwrap();
        let a_id = arena
            .push_simple_arena_value_id(ArenaNameId(2), ArenaValue::Int(1), false, Some((0, 32)))
            .unwrap();
        let b_id = arena
            .push_simple_arena_value_id(ArenaNameId(3), ArenaValue::Int(2), false, Some((32, 32)))
            .unwrap();
        let c_sp = arena.push_str("alpha").unwrap();
        let c_id = arena
            .push_simple_arena_value_id(
                ArenaNameId(4),
                ArenaValue::String(c_sp),
                false,
                Some((64, 40)),
            )
            .unwrap();
        let d_sp = arena.push_bytes(&[0xDE, 0xAD]).unwrap();
        let d_id = arena
            .push_simple_arena_value_id(
                ArenaNameId(5),
                ArenaValue::HexBinary(d_sp),
                true,
                Some((104, 16)),
            )
            .unwrap();
        arena.end_element_id(ArenaNameId(1)).unwrap();
        arena.end_element_id(ArenaNameId(0)).unwrap();

        // Lookup by QName and ArenaNameId.
        assert_eq!(
            arena.find_child_by_name(root_id, &q_hdr).map(|p| p.0),
            Some(hdr_id)
        );
        assert_eq!(
            arena
                .find_child_by_name_id(hdr_id, ArenaNameId(4))
                .map(|p| p.0),
            Some(c_id)
        );
        assert!(arena
            .find_child_by_name_id(hdr_id, ArenaNameId(0))
            .is_none());

        // Mutate scalar, string, and bytes; reject mutating a container with children.
        assert!(arena.set_scalar_value(hdr_id, ArenaValue::Int(0)).is_err());
        arena.set_scalar_value(a_id, ArenaValue::Int(99)).unwrap();
        arena.set_str_value(c_id, "omega-long").unwrap();
        arena.set_bytes_value(d_id, &[0xCA, 0xFE, 0xBA]).unwrap();
        assert_eq!(
            arena.node(a_id).unwrap().state,
            ArenaElementState::Value(ArenaValue::Int(99))
        );
        let sp_c = match arena.node(c_id).unwrap().state {
            ArenaElementState::Value(ArenaValue::String(sp)) => Some(sp),
            _ => None,
        }
        .unwrap();
        assert_eq!(arena.str_span(sp_c), "omega-long");
        let sp_d = match arena.node(d_id).unwrap().state {
            ArenaElementState::Value(ArenaValue::HexBinary(sp)) => Some(sp),
            _ => None,
        }
        .unwrap();
        assert_eq!(arena.bytes_span(sp_d), &[0xCA, 0xFE, 0xBA]);

        // Unlink middle, first, and last children, checking `visible_nodes` and links.
        assert_eq!(arena.node_count(), 6);
        arena.unlink_child(hdr_id, b_id).unwrap();
        assert_eq!(arena.node_count(), 5);
        assert_eq!(arena.node(hdr_id).unwrap().child_count, 3);
        assert!(arena.unlink_child(hdr_id, b_id).is_err());
        arena.unlink_child(hdr_id, a_id).unwrap();
        assert_eq!(arena.node(hdr_id).unwrap().first_child, c_id.0);
        arena.unlink_child(hdr_id, d_id).unwrap();
        assert_eq!(arena.node(hdr_id).unwrap().last_child, c_id.0);
        assert_eq!(arena.node(hdr_id).unwrap().child_count, 1);
        assert_eq!(arena.node_count(), 3);

        // Copy subtree into a second schema-bound arena; slab bytes re-intern cleanly.
        let mut dst = InfosetArena::with_capacity(8, 32);
        dst.bind_schema_names(7, slots.len(), |i| slots.get(i).copied().flatten())
            .unwrap();
        let copied_root = arena.copy_subtree_into(root_id, &mut dst).unwrap();
        assert_eq!(dst.node_count(), 3);
        assert_eq!(dst.root(), Some(copied_root));
        assert_eq!(dst.to_document().unwrap(), arena.to_document().unwrap());

        // Copy into an arena with a tighter node limit fails atomically and leaves `dst` empty.
        let mut tiny = InfosetArena::with_limits(dfdl_types::limits::ResourceLimits {
            max_infoset_nodes: 2,
            ..Default::default()
        });
        assert_eq!(
            arena
                .copy_subtree_into(root_id, &mut tiny)
                .err()
                .map(|e| e.kind),
            Some(DFDLErrorKind::ImplementationLimit)
        );
        assert_eq!(tiny.node_count(), 0);
        assert!(tiny.root().is_none());

        // Unlinking a complex subtree deducts all descendants from `visible_nodes`.
        arena.unlink_child(root_id, hdr_id).unwrap();
        assert_eq!(arena.node_count(), 1);
        assert_eq!(arena.node(root_id).unwrap().child_count, 0);
        assert_eq!(arena.node(root_id).unwrap().first_child, ARENA_NONE);
        assert_eq!(arena.node(root_id).unwrap().last_child, ARENA_NONE);

        // Verify `copy_subtree_into` with complex `NoValue` + `nil_attribute: Some(true)` and unbound dst.
        let mut src_nil = InfosetArena::new();
        let rn = src_nil
            .start_element(q_root.clone(), false, Some(true))
            .unwrap();
        src_nil.end_element(&q_root).unwrap();
        let mut dst_nil = InfosetArena::new();
        src_nil.copy_subtree_into(rn, &mut dst_nil).unwrap();
        assert_eq!(
            dst_nil.to_document().unwrap(),
            src_nil.to_document().unwrap()
        );

        // Unlinking the only child clears both head and tail.
        let mut only = InfosetArena::new();
        let p = only.start_element(q_root.clone(), false, None).unwrap();
        let ch = only
            .push_simple_arena_value(q_a, ArenaValue::Int(7), false, None)
            .unwrap();
        only.end_element(&q_root).unwrap();
        only.unlink_child(p, ch).unwrap();
        assert_eq!(only.node_count(), 1);
        assert_eq!(only.node(p).unwrap().first_child, ARENA_NONE);
        assert_eq!(only.node(p).unwrap().last_child, ARENA_NONE);
        assert_eq!(only.node(p).unwrap().child_count, 0);
    }

    #[test]
    fn test_arena_source_and_sink_helpers_parity() {
        let mut root = InfosetElement::complex(QName::local("root"));
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("z"),
            ElementState::Value(DfdlValue::Int(1)),
        )))
        .unwrap();
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("a"),
            ElementState::Value(DfdlValue::String(String::from("hi"))),
        )))
        .unwrap();
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("e"),
            ElementState::Empty,
        )))
        .unwrap();
        root.try_add_child(InfosetNode::Element(
            InfosetElement::simple(QName::local("n"), ElementState::Nil)
                .with_nil_attribute(Some(true)),
        ))
        .unwrap();
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("abs"),
            ElementState::Absent,
        )))
        .unwrap();
        root.try_add_child(InfosetNode::Element(
            InfosetElement::complex(QName::local("nil_cx")).with_nil_attribute(Some(true)),
        ))
        .unwrap();

        let doc = InfosetDocument::with_root(root);
        let arena = InfosetArena::from_document(&doc).unwrap();

        let mut tree_src = crate::tree::InfosetTreeSource::from_document(&doc).unwrap();
        let mut tree_events = Vec::new();
        while let Some(ev) = tree_src.next_event().unwrap() {
            tree_events.push(ev);
        }

        let mut arena_src = InfosetArenaSource::from_arena(&arena);
        let mut arena_events = Vec::new();
        while let Some(ev) = arena_src.next_event().unwrap() {
            arena_events.push(ev);
        }
        assert_eq!(arena_events, tree_events);

        // Verify `InfosetEventSink`, `current_child_count`, `count_child_occurrences_qname`,
        // and `reorder_children_qname_from` parity with `InfosetBuilder`.
        let mut b = crate::tree::InfosetBuilder::new();
        let mut a = InfosetArena::new();
        let q_r = QName::local("r");
        let q_b = QName::local("b");
        let q_c = QName::local("c");
        for ev in [
            InfosetEvent::StartDocument,
            InfosetEvent::StartElement {
                name: q_r.clone(),
                is_nil: false,
            },
            InfosetEvent::SimpleValue {
                name: q_c.clone(),
                value: DfdlValue::Int(1),
            },
            InfosetEvent::SimpleValue {
                name: q_b.clone(),
                value: DfdlValue::Int(2),
            },
            InfosetEvent::SimpleValue {
                name: q_c.clone(),
                value: DfdlValue::Int(3),
            },
        ] {
            b.push_event(ev.clone()).unwrap();
            a.push_event(ev).unwrap();
        }
        assert_eq!(a.current_child_count(), b.current_child_count());
        assert_eq!(
            a.count_child_occurrences_qname(&q_c, false),
            b.count_child_occurrences_qname(&q_c, false)
        );
        assert_eq!(a.count_child_occurrences_qname(&q_c, true), 0);
        let order = [(None, "b"), (None, "c")];
        b.reorder_children_qname_from(1, &order);
        a.reorder_children_qname_from(1, &order).unwrap();
        b.push_event(InfosetEvent::EndElement { name: q_r.clone() })
            .unwrap();
        a.push_event(InfosetEvent::EndElement { name: q_r })
            .unwrap();
        assert_eq!(a.to_document().unwrap(), b.take_document().unwrap());
    }
}
