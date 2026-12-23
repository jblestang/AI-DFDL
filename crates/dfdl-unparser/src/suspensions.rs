//! DFDL unparser suspension tracking, variable scoping, and runtime property evaluation.
//!
//! This module implements the runtime primitives that allow the unparser to evaluate
//! DFDL expressions, manage scoped variable lifetimes, checkpoint and roll back
//! speculative unparsing state, and capture/replay trailing bitstream segments when an
//! element or delimiter suspends on a forward reference.
//!
//! # Architecture Role
//!
//! During document-order unparsing, expressions such as `dfdl:outputValueCalc`, dynamic
//! delimiters, and `dfdl:contentLength` / `dfdl:valueLength` queries may depend on
//! infoset nodes, variables, or byte lengths that have not yet been serialized:
//!
//! 1. **Checkpointing (`UndoMap`, `UnparseCheckpoint`)**: Before attempting a
//!    speculative operation or separator emission, `UnparserEngine` captures an
//!    allocation-free marker over the `BitWriter`, `VariableMap`, OVC value map,
//!    diagnostics, and separator suppression flags.
//! 2. **Suspension Capture (`SuspendedOvc`, `DeferredSegment`)**: When evaluation
//!    blocks on an unresolved forward reference, the engine rewinds to the suspension
//!    point, records a `SuspendedOvc` descriptor, and speculatively unparses the
//!    remaining group tail into an isolated sub-writer, storing the flushed bytes and
//!    continuation cursors in a `DeferredSegment`.
//! 3. **Bit-Chunk Splicing (`write_bit_chunk`)**: Once a suspended item resolves,
//!    captured tail chunks are spliced back into the main `BitWriter` while
//!    preserving sub-byte alignment and bit-order transitions across byte boundaries.
//! 4. **Variable & Property Evaluation**: `UnparserEngine` methods in this module
//!    construct `ExprContext`, execute `dfdl:setVariable` and `dfdl:newVariableInstance`
//!    bindings, and evaluate `{ ... }` runtime property expressions.
//!
//! # Key Invariants
//!
//! - Speculative rollbacks restore `ovc_values`, `active_variable_map`, and diagnostic
//!   watermarks while intentionally keeping `unparsed_start_bits` monotonic so
//!   downstream length queries against earlier suspended complexes stay valid.
//! - Multi-pass suspension resolution is bounded by `MAX_SUSPENSION_PASSES` to prevent
//!   non-terminating fixed-point loops on cyclic forward dependencies.
//! - `ParseOnly` variables are skipped during unparsing so parse-direction bindings do
//!   not leak into unparse state transitions.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) — Variable statements (`defineVariable`, `newVariableInstance`, `setVariable`)
//! - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) — Variable state transitions and unparser suspension rules
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — Unparsing and `dfdl:outputValueCalc`
//! - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) — Expression evaluation and forward-reference suspensions during unparsing

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use super::UnparserEngine;
use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::tree::InfosetElement;
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::io::bitstream::BitWriter;
use dfdl_core::io::traits::{BitOrder, ByteOrder, ByteSink};
use dfdl_core::types::InfosetPath;
use dfdl_sir::semantic::SemanticTerm;
use dfdl_sir::types::NodeId;

/// Maximum multi-pass iterations allowed when resolving chained unparser suspensions.
///
/// Each pass attempts to resolve all pending `DeferredSegment` entries in document
/// order; bounding the iteration count guarantees termination when forward-referencing
/// expressions or variable dependencies form an unresolvable cycle.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131)
/// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228)
pub(crate) const MAX_SUSPENSION_PASSES: usize = 16;

/// `BTreeMap` wrapper with an append-only undo log for allocation-free speculative
/// checkpointing and `O(k)` rollback during unparser suspension handling.
///
/// Every `insert` records the overwritten value (or `None` when inserting a fresh key)
/// on `undo_log`. Taking a `checkpoint` simply reads the current log length (`O(1)`),
/// and `rollback` replays inverse mutations in reverse insertion order back to that
/// length without cloning the map.
#[derive(Debug, Clone)]
pub(crate) struct UndoMap<K, V> {
    /// Underlying ordered key-value storage exposed via `Deref` and `as_map`.
    map: BTreeMap<K, V>,
    /// Chronological stack of `(key, previous_value)` entries recorded by `insert`.
    undo_log: Vec<(K, Option<V>)>,
}

impl<K, V> Default for UndoMap<K, V> {
    /// Creates an empty `UndoMap` by delegating to `UndoMap::new`.
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl<K, V> core::ops::Deref for UndoMap<K, V> {
    type Target = BTreeMap<K, V>;

    /// Exposes read-only lookup and iteration directly on the inner `BTreeMap`.
    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.map
    }
}

impl<K, V> UndoMap<K, V> {
    /// Constructs an empty `UndoMap` with no preallocated undo entries.
    ///
    /// # Returns
    ///
    /// A new empty `UndoMap` whose initial checkpoint index is `0`.
    #[inline]
    #[must_use]
    pub(crate) const fn new() -> Self {
        Self {
            map: BTreeMap::new(),
            undo_log: Vec::new(),
        }
    }
}

impl<K: Ord + Clone, V> UndoMap<K, V> {
    /// Wraps an existing `BTreeMap` with an empty undo log.
    ///
    /// Pre-existing entries in `map` become the baseline state at checkpoint `0` and
    /// cannot be rolled back past initialization.
    ///
    /// # Arguments
    ///
    /// * `map` - Initial ordered map ownership transferred into the wrapper.
    #[inline]
    #[must_use]
    pub(crate) const fn from_map(map: BTreeMap<K, V>) -> Self {
        Self {
            map,
            undo_log: Vec::new(),
        }
    }

    /// Consumes the wrapper, discarding any remaining undo history and returning the
    /// underlying `BTreeMap`.
    #[inline]
    #[must_use]
    pub(crate) fn into_map(self) -> BTreeMap<K, V> {
        self.map
    }

    /// Borrows the underlying `BTreeMap` without cloning or exposing the undo log.
    #[inline]
    #[must_use]
    pub(crate) const fn as_map(&self) -> &BTreeMap<K, V> {
        &self.map
    }

    /// Replaces the entire map and clears any prior undo entries.
    ///
    /// Used when resetting state from an external snapshot (such as `tail_start_ovc_values`
    /// during suspension replay) where older rollback markers are no longer meaningful.
    ///
    /// # Arguments
    ///
    /// * `map` - Replacement `BTreeMap` establishing a new checkpoint `0` baseline.
    #[inline]
    pub(crate) fn replace_map(&mut self, map: BTreeMap<K, V>) {
        self.map = map;
        self.undo_log.clear();
    }

    /// Returns a cloned snapshot of the underlying `BTreeMap`.
    ///
    /// Unlike `checkpoint`, this allocates a full copy of the map and is reserved for
    /// long-lived continuation snapshots stored inside `DeferredSegment`.
    #[inline]
    #[must_use]
    pub(crate) fn clone_map(&self) -> BTreeMap<K, V>
    where
        V: Clone,
    {
        self.map.clone()
    }

    /// Inserts or replaces `key`, recording the prior state in the undo log.
    ///
    /// # Arguments
    ///
    /// * `key` - Key to insert or update.
    /// * `value` - New value associated with `key`.
    ///
    /// # Returns
    ///
    /// The previous value for `key`, or `None` if `key` was not previously present.
    #[inline]
    pub(crate) fn insert(&mut self, key: K, value: V) -> Option<V>
    where
        V: Clone,
    {
        // Mutate the map first so `prev` captures the exact overwritten value (if any).
        let prev = self.map.insert(key.clone(), value);
        // Push the inverse action onto the log so `rollback` can restore `prev` in LIFO order.
        self.undo_log.push((key, prev.clone()));
        prev
    }

    /// Returns an `O(1)` allocation-free checkpoint marker.
    ///
    /// # Returns
    ///
    /// The current length of the internal undo log, valid for subsequent `rollback`
    /// calls provided `replace_map` or `clear_undo_log` is not called in between.
    #[inline]
    #[must_use]
    pub(crate) fn checkpoint(&self) -> usize {
        self.undo_log.len()
    }

    /// Rolls back map entries to the state captured at `cp`.
    ///
    /// Replays undo entries in reverse order until `undo_log.len() <= cp`. Passing a
    /// `cp` greater than or equal to the current log length is a safe no-op.
    ///
    /// # Arguments
    ///
    /// * `cp` - Checkpoint index previously returned by `checkpoint`.
    pub(crate) fn rollback(&mut self, cp: usize) {
        // Unwind in strict LIFO order so multiple updates to the same key converge back
        // to the earliest prior state recorded after `cp`.
        while self.undo_log.len() > cp {
            if let Some((k, prev)) = self.undo_log.pop() {
                match prev {
                    Some(v) => {
                        // Key existed prior to this mutation; restore its previous value.
                        self.map.insert(k, v);
                    }
                    None => {
                        // Key was newly inserted after `cp`; remove it completely.
                        self.map.remove(&k);
                    }
                }
            }
        }
    }

    /// Discards accumulated rollback history when no speculative checkpoint is active.
    #[cfg(test)]
    #[inline]
    pub(crate) fn clear_undo_log(&mut self) {
        self.undo_log.clear();
    }
}

/// Allocation-free composite checkpoint marker for speculative unparse / suspension rollback.
///
/// Captures lightweight watermarks across every mutable subsystem touched during
/// speculative unparsing except `unparsed_start_bits`, which is intentionally kept
/// monotonic across suspension retries so `dfdl:contentLength` / `dfdl:valueLength`
/// queries on earlier suspended complex elements preserve their starting bit offsets.
#[derive(Debug, Clone, Copy)]
pub(crate) struct UnparseCheckpoint {
    /// Bitstream checkpoint for rewinding the active `BitWriter` position and buffered bits.
    pub(crate) writer_cp: dfdl_core::io::Checkpoint,
    /// Optional checkpoint inside `active_variable_map` when runtime variables are active.
    pub(crate) vmap_cp: Option<dfdl_core::expr::variables::VariableCheckpoint>,
    /// Undo-log watermark for `UnparserEngine::ovc_values`.
    pub(crate) ovc_cp: usize,
    /// Length of `UnparserEngine::validation_errors` at checkpoint creation.
    pub(crate) val_err_len: usize,
    /// Length of `UnparserEngine::warnings` at checkpoint creation.
    pub(crate) warn_len: usize,
    /// Saved `skip_next_leading_sep` flag restored only when `rollback_writer` is `true`.
    pub(crate) skip_next_leading_sep: bool,
}

/// Remaining occurrences in a slice after a suspended infoset-present array `dfdl:outputValueCalc`.
///
/// Recorded when an ordered sequence member suspends mid-array so tail capture and replay
/// can resume from the next unparsed child occurrence (`[next_child_idx..c_end)`) before
/// advancing to `next_m_idx`.
#[derive(Clone, Copy)]
pub(crate) struct RemainingMemberSlice {
    /// Schema `NodeId` of the sequence member whose infoset slice was interrupted.
    pub(crate) member_id: NodeId,
    /// Inclusive starting index in the parent element's child list for this member group.
    pub(crate) c_start: usize,
    /// Index of the next child occurrence to unparse upon resuming the tail.
    pub(crate) next_child_idx: usize,
    /// Exclusive ending index in the parent element's child list for this member group.
    pub(crate) c_end: usize,
    /// `true` when the member is a DFDL array/optional occurrence (`max_occurs != 1`).
    pub(crate) is_array: bool,
    /// Minimum required occurrences (`dfdl:minOccurs`) used to compute trailing missing slots.
    pub(crate) min_occurs: usize,
    /// `true` when later sequence members or occurrences follow this slice (governs separators).
    pub(crate) has_subsequent_output: bool,
}

/// Remaining missing/synthesized occurrences after a suspended synthesized element.
///
/// Used when an element absent from the infoset (defaulted or OVC-synthesized) suspends
/// during unparsing of occurrences `[start_occ..end_occ)`, preserving the range
/// `[next_occ..end_occ)` for tail capture and replay.
#[derive(Clone)]
pub(crate) struct RemainingSynthSlice {
    /// Schema `NodeId` of the synthesized element declaration.
    pub(crate) member_id: NodeId,
    /// Qualified element name used to construct infoset paths (`.../name[occ]`) on replay.
    pub(crate) elem_name: dfdl_core::types::QName,
    /// Next 1-based DFDL occurrence index (`[next_occ..end_occ)`) to synthesize.
    pub(crate) next_occ: usize,
    /// Exclusive upper 1-based occurrence bound for synthesized missing elements.
    pub(crate) end_occ: usize,
    /// `true` when the element is an array context requiring `[occ]` path predicates.
    pub(crate) is_array: bool,
    /// `true` when the element resides in a `dfdl:hiddenGroupRef` scope.
    pub(crate) is_hidden: bool,
    /// Optional synthesized `ElementState` (such as defaulted/empty-value metadata) to reuse.
    pub(crate) synth_state_opt: Option<dfdl_core::infoset::state::ElementState>,
    /// `true` when additional serialized content follows this synthesized slice.
    pub(crate) has_subsequent_output: bool,
}

/// Captured variable state delta produced by resolving a suspended segment's own term.
///
/// When a suspended segment's own term executes `dfdl:setVariable` during replay, its
/// resulting bindings are recorded here and applied to subsequent segments by QName lookup
/// so variable slots remain portable across replayed sub-engines.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131)
#[derive(Clone, PartialEq)]
pub(crate) struct ResolvedVarUpdate {
    /// Qualified variable name (`{ns}local`) identifying the updated DFDL variable.
    pub(crate) qname: dfdl_core::types::QName,
    /// Updated variable value after type coercion, or `None` if undefined/cleared.
    pub(crate) value: Option<DfdlValue>,
    /// Post-resolution DFDL variable state (`Defined`, `Set`, `Read`, or `Undefined`).
    pub(crate) state: dfdl_core::expr::variables::VariableState,
}

/// Captured state for a suspended `dfdl:outputValueCalc` element or expression whose
/// dependencies were not yet ready during the initial document-order unparse pass.
///
/// Holds the complete logical and physical context needed to re-enter evaluation of the
/// suspended term on a fresh sub-writer during `resolve_suspensions`.
///
/// # Normative References
///
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
/// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228)
pub(crate) struct SuspendedOvc {
    /// Schema `NodeId` of the suspended element, separator, or group term.
    pub(crate) term_id: NodeId,
    /// Infoset path to the enclosing parent (or target node) at the suspension point.
    pub(crate) base_path: InfosetPath,
    /// Active XML namespace prefix bindings (`(prefix, uri)`) for XPath/DFDL evaluation.
    pub(crate) namespaces: Vec<(String, String)>,
    /// 1-based index predicate (`[i]`) for the suspended element itself when it is an array occurrence.
    pub(crate) occurs_index: Option<usize>,
    /// Active `dfdl:occursIndex()` value from the enclosing array context (may apply to scalar descendants).
    pub(crate) context_occurs_index: usize,
    /// Whether evaluation occurred inside an array occurrence context (`dfdl:occursIndex()` valid).
    pub(crate) in_array_context: bool,
    /// Physical `dfdl:bitOrder` active at the start of the suspended term.
    pub(crate) bit_order: BitOrder,
    /// Physical `dfdl:byteOrder` active at the start of the suspended term.
    pub(crate) byte_order: ByteOrder,
    /// Absolute bit offset from the start of the enclosing stream where this term begins.
    pub(crate) start_bit_pos: usize,
    /// Cloned `InfosetElement` when the suspended term is backed by an explicit infoset node.
    pub(crate) child_elem: Option<InfosetElement>,
    /// Parent child cursor position when the suspension was captured.
    pub(crate) parent_child_cursor: usize,
}

/// Buffered trailing DataOutputStream segment recorded after a `SuspendedOvc`.
///
/// Models a Daffodil-style DataOutputStream split: everything emitted after a suspended
/// point is captured into `trailing_bytes` (with exact bit count and bit-order boundary
/// metadata), alongside full continuation state in case the resolved width of `suspended`
/// differs from `assumed_ovc_bits` and forces tail replay.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
/// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228)
pub(crate) struct DeferredSegment {
    /// Captured metadata for the suspended term immediately preceding this tail chunk.
    pub(crate) suspended: SuspendedOvc,
    /// Flushed byte buffer containing the speculatively unparsed tail bitstream.
    pub(crate) trailing_bytes: Vec<u8>,
    /// Exact number of valid bits stored inside `trailing_bytes` beyond `trailing_start_pad`.
    pub(crate) trailing_bits: usize,
    /// Bit-in-byte offset (`[0..8)`) within `trailing_bytes[0]` where valid tail bits begin.
    pub(crate) trailing_start_pad: usize,
    /// Active `BitOrder` at the start of tail capture (used when splicing the leading byte).
    pub(crate) trailing_init_bit_order: BitOrder,
    /// Active `BitOrder` at the end of tail capture (restored after splicing the trailing bits).
    pub(crate) trailing_bit_order: BitOrder,
    /// Speculative bit width assumed for the suspended OVC when capturing the tail;
    /// `usize::MAX` acts as a sentinel forcing replay when a dynamic separator was skipped.
    pub(crate) assumed_ovc_bits: usize,
    /// Next sequence member index (`m_idx`) at which tail execution resumed.
    pub(crate) next_m_idx: usize,
    /// Parent child cursor watermark at the start of tail execution.
    pub(crate) tail_start_cursor: usize,
    /// Running element count across the enclosing sequence at tail entry.
    pub(crate) tail_start_total_count: usize,
    /// Bitstream checkpoint captured immediately before a suspended element's separator,
    /// allowing zero-bit suppression to roll back the separator if the element resolves empty.
    pub(crate) pre_sep_cp: Option<dfdl_core::io::traits::Checkpoint>,
    /// Enclosing sequence element count immediately before emitting the suspended separator.
    pub(crate) pre_sep_total_count: usize,
    /// When `true`, the suspended term's own leading prefix/infix separator must be emitted on replay.
    pub(crate) write_leading_prefix_infix: bool,
    /// When `true`, the preceding element's postfix separator was deferred to tail capture.
    pub(crate) write_leading_postfix: bool,
    /// When `true`, only a postfix separator (without prefix/infix) is required around this slot.
    pub(crate) write_only_postfix: bool,
    /// Indicates whether subsequent content follows the deferred leading postfix separator.
    pub(crate) leading_postfix_has_subsequent: bool,
    /// Remaining infoset-present occurrences of an ordered member interrupted mid-array.
    pub(crate) remaining_member_children: Option<RemainingMemberSlice>,
    /// Remaining synthesized missing occurrences after an interrupted defaulted/OVC element.
    pub(crate) remaining_synth: Option<RemainingSynthSlice>,
    /// Remaining implicit/omitted array slots `(member_id, count, has_subsequent)` after suspension.
    pub(crate) remaining_omitted_slots: Option<(NodeId, usize, bool)>,
    /// Snapshot of `active_variable_map` at tail entry for deterministic replay rollback.
    pub(crate) tail_start_vmap: Option<dfdl_core::expr::variables::VariableMap>,
    /// Snapshot of `unparsed_start_bits` at tail entry for deterministic replay rollback.
    pub(crate) tail_start_unparsed_start_bits:
        alloc::collections::BTreeMap<alloc::string::String, usize>,
    /// Snapshot of `ovc_values` at tail entry for deterministic replay rollback.
    pub(crate) tail_start_ovc_values:
        alloc::collections::BTreeMap<alloc::string::String, DfdlValue>,
    /// Per-member occurrence counts captured at tail entry for unordered sequence replay.
    pub(crate) unordered_tail_counts: Option<Vec<usize>>,
    /// Index of the next unordered member whose missing occurrences still need synthesis on replay.
    pub(crate) unordered_missing_m_idx: Option<usize>,
    /// Length of `validation_errors` immediately before speculative tail capture (`P2-34`).
    pub(crate) pre_tail_val_err_len: usize,
    /// Length of `warnings` immediately before speculative tail capture (`P2-34`).
    pub(crate) pre_tail_warn_len: usize,
}

/// Writes `total_bits` serialized from a flushed `BitWriter<VecByteSink>` sub-writer starting at
/// bit-in-byte offset `initial_pad_bits` (`[0..8)`) into `writer`, switching `writer.bit_order()`
/// at byte boundaries to preserve `initial_bit_order` and `final_bit_order`.
///
/// The source buffer is decomposed into three phases:
/// 1. **Leading partial byte** (when `initial_pad_bits % 8 != 0`): extracts the remaining
///    bits from `bytes[0]` according to `initial_bit_order`.
/// 2. **Whole middle bytes**: copies `remaining / 8` aligned bytes directly via `write_bytes`.
/// 3. **Trailing partial byte** (when `remaining % 8 != 0`): unpacks the final sub-byte
///    bits according to `final_bit_order`.
///
/// # Arguments
///
/// * `writer` - Destination bitstream positioned where the captured chunk should be spliced.
/// * `bytes` - Flushed byte slice produced by the sub-writer's `VecByteSink`.
/// * `total_bits` - Exact number of valid bits to emit from `bytes`.
/// * `initial_pad_bits` - Starting bit offset within `bytes[0]` (normalized modulo `8`).
/// * `initial_bit_order` - `BitOrder` active at the beginning of the captured chunk.
/// * `final_bit_order` - `BitOrder` active at the end of the captured chunk.
///
/// # Returns
///
/// `Ok(())` once all `total_bits` are written and `final_bit_order` is applied if byte-aligned.
///
/// # Errors
///
/// Propagates any `BitWriter` I/O or bit-order alignment error from `write_bits` or `write_bytes`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) — `dfdl:bitOrder` (`mostSignificantBitFirst` / `leastSignificantBitFirst`)
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) — Bit-order transitions at byte boundaries
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — Unparser bitstream assembly
pub(crate) fn write_bit_chunk<BS: ByteSink + ?Sized>(
    writer: &mut BitWriter<BS>,
    bytes: &[u8],
    total_bits: usize,
    initial_pad_bits: usize,
    initial_bit_order: BitOrder,
    final_bit_order: BitOrder,
) -> DFDLResult<()> {
    // Nothing to emit for empty (0-bit) captured tails.
    if total_bits == 0 {
        return Ok(());
    }
    // Normalize the starting bit offset into `[0..8)`.
    let pad = initial_pad_bits % 8;
    let mut remaining = total_bits;
    let mut byte_idx = 0usize;

    // Phase 1: Drain the unaligned leading fraction of `bytes[0]` when `pad > 0`.
    if pad > 0 {
        if let Some(&first) = bytes.first() {
            // Do not read more bits than remain in either the chunk or the first byte.
            let head_bits = remaining.min(8usize.saturating_sub(pad));
            // Only switch bit order on a byte boundary as required by DFDL §11.4.
            if writer.is_byte_aligned() && writer.bit_order() != initial_bit_order {
                writer.set_bit_order(initial_bit_order);
            }
            // Build a `head_bits`-wide mask (`u16` avoids overflow when `head_bits == 8`).
            let mask = ((1u16 << head_bits).saturating_sub(1)) as u8;
            let val = match initial_bit_order {
                BitOrder::MostSignificantBitFirst => {
                    // MSBF fills from bit 7 downward, so shift past the remaining low bits.
                    let shift = 8usize.saturating_sub(pad.saturating_add(head_bits));
                    u64::from((first >> shift) & mask)
                }
                // LSBF fills from bit 0 upward, so the valid bits begin right at bit `pad`.
                BitOrder::LeastSignificantBitFirst => u64::from((first >> pad) & mask),
            };
            writer.write_bits(val, head_bits)?;
            remaining = remaining.saturating_sub(head_bits);
            byte_idx = 1;
        }
    }

    // Phase 2: Emit all full 8-bit bytes remaining after the optional unaligned head.
    let full_bytes = remaining / 8;
    if full_bytes > 0 {
        if let Some(whole) = bytes.get(byte_idx..byte_idx.saturating_add(full_bytes)) {
            // If Phase 1 was skipped (`pad == 0`), ensure `initial_bit_order` is active first.
            if pad == 0 && writer.is_byte_aligned() && writer.bit_order() != initial_bit_order {
                writer.set_bit_order(initial_bit_order);
            }
            writer.write_bytes(whole)?;
        }
        byte_idx = byte_idx.saturating_add(full_bytes);
    }

    // Phase 3: Emit any trailing sub-byte fragment (`1..=7` bits) using `final_bit_order`.
    let rem_bits = remaining % 8;
    if rem_bits > 0 {
        if let Some(&last) = bytes.get(byte_idx) {
            // Switch to `final_bit_order` if currently aligned so the partial byte unpacks accurately.
            if writer.is_byte_aligned() && writer.bit_order() != final_bit_order {
                writer.set_bit_order(final_bit_order);
            }
            let val = match final_bit_order {
                BitOrder::MostSignificantBitFirst => {
                    // Flushed MSBF partial bytes sit in the upper `rem_bits` of `last`.
                    u64::from(last >> (8usize.saturating_sub(rem_bits)))
                }
                BitOrder::LeastSignificantBitFirst => {
                    // Flushed LSBF partial bytes sit in the lower `rem_bits` of `last`.
                    let mask = ((1u16 << rem_bits).saturating_sub(1)) as u8;
                    u64::from(last & mask)
                }
            };
            writer.write_bits(val, rem_bits)?;
        }
    }

    // Leave `writer` in `final_bit_order` whenever the splice ends on a byte boundary.
    if writer.is_byte_aligned() && writer.bit_order() != final_bit_order {
        writer.set_bit_order(final_bit_order);
    }
    Ok(())
}

impl<'a> UnparserEngine<'a> {
    /// Builds an unparser `ExprContext` with the full current infoset path materialized.
    ///
    /// Convenience wrapper around `try_make_expr_context_opt(true)` for callers whose
    /// expressions may reference `.` or relative axes.
    ///
    /// # Errors
    ///
    /// Propagates any error encountered while materializing `current_path`.
    #[inline]
    pub(crate) fn try_make_expr_context(&mut self) -> DFDLResult<dfdl_expression::ExprContext<'_>> {
        self.try_make_expr_context_opt(true)
    }

    /// Builds an unparser `ExprContext`, optionally materializing the full infoset path.
    ///
    /// Lazily clones `schema.variable_map()` into `active_variable_map` when runtime
    /// variables exist and wires up array `occursIndex`, current writer bit position,
    /// namespace bindings, `ovc_values`, `unparsed_start_bits`, `content_length_cache`,
    /// and extension/layer registries in unparsing mode.
    ///
    /// # Arguments
    ///
    /// * `needs_path` - When `true`, populates `self.current_path` from the active path
    ///   stack; when `false`, resets `self.current_path` to root-only to avoid allocations.
    ///
    /// # Returns
    ///
    /// An `ExprContext` configured for unparse-time expression evaluation.
    ///
    /// # Errors
    ///
    /// Propagates path construction errors from `try_fill_current_infoset_path`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) — Unparser expression context
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) — DFDL Expression Language
    pub(crate) fn try_make_expr_context_opt(
        &mut self,
        needs_path: bool,
    ) -> DFDLResult<dfdl_expression::ExprContext<'_>> {
        // Materialize the full path only when the expression uses `.` or relative steps.
        if needs_path {
            self.try_fill_current_infoset_path()?;
        } else {
            self.current_path.clear_as(true);
        }
        // Lazily materialize a mutable variable map on first expression access.
        if self.active_variable_map.is_none() && self.schema.has_runtime_variables() {
            self.active_variable_map = Some(self.schema.variable_map().fresh_copy());
        }

        // Assemble all unparser runtime state needed by XPath / DFDL functions.
        let mut ctx = dfdl_expression::ExprContext::with_variable_map(
            self.doc,
            &self.current_path,
            &[],
            self.active_variable_map.as_ref(),
        )
        .with_schema(self.schema)
        .with_occurs_index(self.current_occurs_index)
        .with_in_array(self.in_array_context)
        .with_current_bit_pos(self.writer.position().0)
        .with_namespaces(self.current_namespaces)
        .with_ovc_values(Some(self.ovc_values.as_map()))
        .with_unparsed_start_bits(Some(&self.unparsed_start_bits))
        .with_content_length_cache(Some(&self.content_length_cache))
        .with_content_length_measurer(&super::UNPARSER_CONTENT_MEASURER)
        .with_function_registry_opt(self.function_registry)
        .with_layer_registry_opt(self.layer_registry)
        .with_limits_and_depth(self.limits, self.current_nesting_depth)
        .with_disallow_extensions(self.schema.disallow_extensions())
        .with_truncate_datetime_to_millis(self.schema.truncate_datetime_to_millis())
        .for_unparsing();
        // Attach the current schema term ID when evaluating inside a concrete term scope.
        if let Some(tid) = self.current_term_id {
            ctx = ctx.with_current_term(tid);
        }
        Ok(ctx)
    }

    /// Runs `dfdl:setVariable` bindings for `term` normally (non-OVC elements).
    ///
    /// Rejects writes to variables already in `VariableState::Read` per standard DFDL
    /// single-assignment/read-before-set invariants.
    ///
    /// # Arguments
    ///
    /// * `term` - Schema term whose attached `dfdl:setVariable` statements should execute.
    ///
    /// # Errors
    ///
    /// Returns expression evaluation, suspension-retryable, or variable state errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
    /// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131)
    pub(crate) fn execute_set_variables(&mut self, term: &SemanticTerm) -> DFDLResult<()> {
        self.execute_set_variables_inner(term, false)
    }

    /// Runs `dfdl:setVariable` bindings after OVC evaluation, treating an idempotent write to
    /// an already-`Read` variable with the same coerced value as a no-op.
    ///
    /// Required for schemas (such as `test_dfdlschema_pcap`) where a property expression
    /// reads `dfdl:byteOrder` before an element's `dfdl:outputValueCalc` statement
    /// re-asserts that same variable value (`TDML parity P2-22`).
    ///
    /// # Arguments
    ///
    /// * `term` - Schema term whose post-OVC `dfdl:setVariable` statements should execute.
    ///
    /// # Errors
    ///
    /// Propagates expression evaluation, suspension-retryable, or non-idempotent state errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
    /// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131)
    pub(crate) fn execute_set_variables_after_ovc(
        &mut self,
        term: &SemanticTerm,
    ) -> DFDLResult<()> {
        self.execute_set_variables_inner(term, true)
    }

    /// Executes `dfdl:setVariable` annotations attached to `term` in declaration order.
    ///
    /// Skips `ParseOnly` variables, evaluates compiled ASTs (falling back to literal values),
    /// optionally allows idempotent re-writes to `Read` variables when `allow_idempotent_read`
    /// is `true`, and validates/commits each binding into `active_variable_map`.
    ///
    /// # Arguments
    ///
    /// * `term` - Schema term owning the statement plan.
    /// * `allow_idempotent_read` - Whether an identical coerced write to a `Read` variable
    ///   should be treated as a no-op instead of raising a variable-state error.
    ///
    /// # Errors
    ///
    /// Propagates expression evaluation failures, suspension signals, or `set_variable_validated`
    /// errors.
    fn execute_set_variables_inner(
        &mut self,
        term: &SemanticTerm,
        allow_idempotent_read: bool,
    ) -> DFDLResult<()> {
        // Fast path: skip plan lookup when the term carries no `setVariable` annotations.
        if !term.stmt_flags.has_set_variables() {
            return Ok(());
        }
        let Some(set_vars) = self
            .schema
            .statement_plan(term.id)
            .and_then(|sp| sp.set_vars.as_deref())
        else {
            return Ok(());
        };
        if set_vars.is_empty() {
            return Ok(());
        }
        let schema = self.schema;
        for stmt in set_vars {
            let slot_opt = stmt.slot();
            let vmap = self.variable_map();
            // Prefer O(1) slot lookup; fall back to QName lookup when slots are unpopulated.
            let var_opt = slot_opt
                .and_then(|slot| vmap.get_var_by_slot(slot))
                .or_else(|| {
                    vmap.find_var_index_by_qname(&stmt.var_name)
                        .and_then(|v_idx| vmap.variables.get(v_idx))
                });
            let is_parse_only = var_opt.is_some_and(|var| {
                var.direction == dfdl_core::expr::variables::VariableDirection::ParseOnly
            });
            // Ignore `parse` direction variables during unparsing.
            if is_parse_only {
                continue;
            }
            // Evaluate the compiled DFDL expression when present; otherwise use the literal text.
            let ast_opt = stmt
                .expr_id()
                .and_then(|eid| schema.expr_entry(eid))
                .and_then(|e| e.ast.as_ref());
            let evaluated = if let Some(ast) = ast_opt {
                let mut ctx = self.try_make_expr_context_opt(ast.needs_full_current_path())?;
                dfdl_expression::eval_expr(ast, &mut ctx)?
            } else {
                DfdlValue::String(
                    stmt.literal_value()
                        .map(alloc::string::String::from)
                        .unwrap_or_default(),
                )
            };
            // Post-OVC hook: skip if the variable is already `Read` with an identical coerced value.
            if allow_idempotent_read {
                let vmap = self.variable_map();
                let var_opt = slot_opt
                    .and_then(|slot| vmap.get_var_by_slot(slot))
                    .or_else(|| {
                        vmap.find_var_index_by_qname(&stmt.var_name)
                            .and_then(|var_idx| vmap.variables.get(var_idx))
                    });
                if let Some(var) = var_opt {
                    if var.state.get() == dfdl_core::expr::variables::VariableState::Read {
                        let coerced = var
                            .var_type
                            .coerce_value(&evaluated)
                            .unwrap_or_else(|| evaluated.clone());
                        if var.current_value.as_ref() == Some(&coerced) {
                            continue;
                        }
                    }
                }
            }
            // Commit via pre-resolved slot when available, enforcing DFDL type and state rules.
            if let Some(slot) = slot_opt {
                self.variable_map_mut()
                    .set_variable_validated_slot(slot, evaluated, false)?;
            } else {
                self.variable_map_mut()
                    .set_variable_validated(&stmt.var_name, evaluated, false)?;
            }
        }
        Ok(())
    }

    /// Executes `dfdl:newVariableInstance` statements attached to `term`, rolling back
    /// already-pushed instances in reverse order if a later instance fails.
    ///
    /// Variables with `VariableDirection::ParseOnly` are skipped. When `defaultValue` is
    /// omitted, the instance starts in `Undefined` state so downstream `dfdl:setVariable`
    /// statements (or suspended expressions) can populate it once within scope.
    ///
    /// # Arguments
    ///
    /// * `term` - Schema term whose scoped variable instances are entering scope.
    ///
    /// # Errors
    ///
    /// Propagates expression evaluation or variable-stack errors after rolling back any
    /// instances pushed earlier in the same `term` annotation block.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
    /// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131)
    pub(crate) fn execute_new_variable_instances(&mut self, term: &SemanticTerm) -> DFDLResult<()> {
        // Fast path: skip plan lookup if `term` declares no `newVariableInstance` statements.
        if !term.stmt_flags.has_new_variable_instances() {
            return Ok(());
        }
        let Some(nvi_vars) = self
            .schema
            .statement_plan(term.id)
            .and_then(|sp| sp.nvi_vars.as_deref())
        else {
            return Ok(());
        };
        if nvi_vars.is_empty() {
            return Ok(());
        }
        let schema = self.schema;
        for (idx, stmt) in nvi_vars.iter().enumerate() {
            let slot_opt = stmt.slot();
            let vmap = self.variable_map();
            let is_parse_only = slot_opt
                .and_then(|slot| vmap.get_var_by_slot(slot))
                .or_else(|| {
                    vmap.find_var_index_by_qname(&stmt.var_name)
                        .and_then(|v_idx| vmap.variables.get(v_idx))
                })
                .is_some_and(|var| {
                    var.direction == dfdl_core::expr::variables::VariableDirection::ParseOnly
                });
            // Skip `ParseOnly` variables so `pop_new_variable_instances_up_to` matches symmetrically.
            if is_parse_only {
                continue;
            }
            let ast_opt = stmt
                .expr_id()
                .and_then(|eid| schema.expr_entry(eid))
                .and_then(|e| e.ast.as_ref());
            let eval_res = if let Some(ast) = ast_opt {
                let mut ctx = self.try_make_expr_context_opt(ast.needs_full_current_path())?;
                dfdl_expression::eval_expr(ast, &mut ctx).map(Some)
            } else {
                // Without defaultValue, initialize in Undefined state (§7.8); downstream
                // suspensions resolve any forward dfdl:setVariable cleanly.
                Ok(stmt
                    .literal_value()
                    .map(|raw_str| DfdlValue::String(String::from(raw_str))))
            };
            let evaluated = match eval_res {
                Ok(val) => val,
                Err(e) => {
                    // Roll back only the `0..idx` instances pushed prior to this failure.
                    self.pop_new_variable_instances_up_to(term, idx);
                    return Err(e);
                }
            };
            let nvi_res = if let Some(slot) = slot_opt {
                self.variable_map_mut()
                    .new_variable_instance_slot(slot, evaluated)
            } else {
                self.variable_map_mut()
                    .new_variable_instance(&stmt.var_name, evaluated)
            };
            if let Err(e) = nvi_res {
                // Keep variable stacks balanced if pushing the new instance itself fails.
                self.pop_new_variable_instances_up_to(term, idx);
                return Err(e);
            }
        }
        Ok(())
    }

    /// Pops the first `limit` `dfdl:newVariableInstance` bindings attached to `term` in reverse order.
    ///
    /// Reverse iteration guarantees LIFO unwinding even when the same variable is shadowed
    /// multiple times on `term`, while skipping `ParseOnly` bindings that were never pushed.
    ///
    /// # Arguments
    ///
    /// * `term` - Schema term whose variable instances are being unwound.
    /// * `limit` - Exclusive upper index in `statement_plan(term.id).nvi_vars` to pop.
    fn pop_new_variable_instances_up_to(&mut self, term: &SemanticTerm, limit: usize) {
        if !term.stmt_flags.has_new_variable_instances() {
            return;
        }
        let Some(nvi_vars) = self
            .schema
            .statement_plan(term.id)
            .and_then(|sp| sp.nvi_vars.as_deref())
        else {
            return;
        };
        // Clamp `limit` safely against the actual slice length.
        let count = limit.min(nvi_vars.len());
        if count == 0 {
            return;
        }
        let slice = dfdl_core::util::get_slice_checked(nvi_vars, 0, count).unwrap_or(&[]);
        // Pop in reverse declaration order to preserve LIFO stack discipline.
        for stmt in slice.iter().rev() {
            let vmap = self.variable_map();
            let is_parse_only = stmt
                .slot()
                .and_then(|slot| vmap.get_var_by_slot(slot))
                .or_else(|| {
                    vmap.find_var_index_by_qname(&stmt.var_name)
                        .and_then(|v_idx| vmap.variables.get(v_idx))
                })
                .is_some_and(|var| {
                    var.direction == dfdl_core::expr::variables::VariableDirection::ParseOnly
                });
            if is_parse_only {
                continue;
            }
            if let Some(slot) = stmt.slot() {
                self.variable_map_mut().pop_variable_instance_slot(slot);
            } else {
                self.variable_map_mut()
                    .pop_variable_instance(&stmt.var_name);
            }
        }
    }

    /// Pops all `dfdl:newVariableInstance` statements attached to `term` on scope exit.
    ///
    /// # Arguments
    ///
    /// * `term` - Schema term leaving scope.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
    #[inline]
    pub(crate) fn pop_new_variable_instances(&mut self, term: &SemanticTerm) {
        if !term.stmt_flags.has_new_variable_instances() {
            return;
        }
        let len = self
            .schema
            .statement_plan(term.id)
            .and_then(|sp| sp.nvi_vars.as_deref())
            .map_or(0, |v| v.len());
        if len == 0 {
            return;
        }
        self.pop_new_variable_instances_up_to(term, len);
    }

    /// Evaluates a raw property string that may contain a `{ ... }` expression, propagating errors.
    ///
    /// Literal properties are borrowed zero-copy as `Cow::Borrowed`, whereas dynamic
    /// `{ ... }` properties are parsed, evaluated against the current unparser context,
    /// and formatted into `Cow::Owned`.
    ///
    /// # Arguments
    ///
    /// * `raw` - Raw DFDL property string (literal or `{ expr }`).
    ///
    /// # Returns
    ///
    /// The resolved property string as `Cow::Borrowed` (literal) or `Cow::Owned` (evaluated).
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` for malformed or unterminated `{ ... }`
    /// expressions, or propagates suspension-retryable / runtime evaluation errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228)
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
    pub(crate) fn eval_runtime_prop_str<'p>(
        &mut self,
        raw: &'p str,
    ) -> DFDLResult<alloc::borrow::Cow<'p, str>> {
        match dfdl_core::expr::PropertySyntax::parse(raw) {
            dfdl_core::expr::PropertySyntax::Expression(inner) => {
                // Standalone raw escape-scheme strings lack DfdlProp/NodeId AST backing,
                // so parse on demand and normalize non-SDE/non-suspension parse failures to SDE.
                let ast = dfdl_core::expr::parse_expr(inner).map_err(|e| {
                    if e.kind == DFDLErrorKind::SchemaDefinition || e.is_suspension_retryable() {
                        e
                    } else {
                        DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: Invalid expression in property '{}': {}",
                                raw,
                                e
                            ),
                        )
                    }
                })?;
                let mut ctx = self.try_make_expr_context_opt(ast.needs_full_current_path())?;
                let val = dfdl_expression::eval_expr(&ast, &mut ctx)?;
                Ok(alloc::borrow::Cow::Owned(alloc::format!("{}", val)))
            }
            // Literal properties require no expression context or allocation.
            dfdl_core::expr::PropertySyntax::Literal(lit) => Ok(alloc::borrow::Cow::Borrowed(lit)),
            // Unclosed `{` in a property string is a schema definition error.
            dfdl_core::expr::PropertySyntax::UnterminatedExpression(unterminated) => Err(
                dfdl_core::expr::PropertySyntax::unterminated_error(unterminated),
            ),
        }
    }
}

/// Unit tests for `UndoMap` checkpoint/rollback and `UnparseCheckpoint` behavior.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use dfdl_core::infoset::DfdlSimpleType;
    use dfdl_core::io::{BitOrder, BitWriter, ByteOrder, VecByteSink};
    use dfdl_core::types::QName;
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_hir::ir::{CompiledElement, CompiledType, TermKind};

    /// Builds a minimal single-element `SemanticSchema` (`<root>` of type `xs:int`) for
    /// instantiating an `UnparserEngine` in checkpoint/rollback tests.
    fn minimal_unparse_schema() -> dfdl_sir::semantic::SemanticSchema {
        let mut builder = SchemaBuilder::new();
        let root_id = builder
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        builder.set_root(root_id);
        builder.build_semantic().unwrap()
    }

    /// Verifies nested `UndoMap` checkpoints, LIFO rollback across overwrites and fresh
    /// insertions, `clear_undo_log`, and full map replacement via `replace_map`.
    #[test]
    fn test_undo_map_nested_checkpoints_and_replace() {
        // Arrange: insert baseline key and capture outer checkpoint `cp1`.
        let mut map = UndoMap::<String, i32>::new();
        map.insert("a".into(), 1);
        let cp1 = map.checkpoint();

        // Act: overwrite `"a"`, add `"b"`, capture inner checkpoint `cp2`, then mutate further.
        map.insert("a".into(), 2);
        map.insert("b".into(), 20);
        let cp2 = map.checkpoint();

        map.insert("a".into(), 3);
        map.insert("c".into(), 30);
        assert_eq!(map.get("a"), Some(&3));
        assert_eq!(map.get("b"), Some(&20));
        assert_eq!(map.get("c"), Some(&30));

        // Rollback to inner checkpoint restores `a` and removes `c`, keeping `b`.
        map.rollback(cp2);
        assert_eq!(map.get("a"), Some(&2));
        assert_eq!(map.get("b"), Some(&20));
        assert_eq!(map.get("c"), None);

        // Rollback to outer checkpoint restores `a = 1` and removes `b`.
        map.rollback(cp1);
        assert_eq!(map.get("a"), Some(&1));
        assert_eq!(map.get("b"), None);

        // Clear log and verify `replace_map` resets both entries and checkpoint index.
        map.clear_undo_log();
        assert_eq!(map.checkpoint(), 0);

        let mut replacement = BTreeMap::new();
        replacement.insert("x".into(), 99);
        map.replace_map(replacement);
        assert_eq!(map.checkpoint(), 0);
        assert_eq!(map.get("a"), None);
        assert_eq!(map.get("x"), Some(&99));
    }

    /// Verifies `checkpoint_for_suspension` and `rollback_for_suspension` under both
    /// `rollback_writer = false` (preserving bitstream, `skip_next_leading_sep`, and
    /// monotonic `unparsed_start_bits`) and `rollback_writer = true` (rewinding everything).
    #[test]
    fn test_unparse_checkpoint_and_conditional_skip_sep_rollback() {
        // Arrange: construct engine with baseline OVC, start-bit, diagnostic, and variable state.
        let schema = minimal_unparse_schema();
        let mut writer = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.ovc_values.insert("/a".into(), DfdlValue::Int(1));
        unparser.unparsed_start_bits.insert("/a".into(), 0);
        unparser.diagnostics.warnings.push("pre-warn".into());
        unparser
            .diagnostics
            .errors
            .push(DFDLError::new_static(DFDLErrorKind::Validation, "pre-err"));
        unparser.skip_next_leading_sep = true;
        let var_qn = QName::local("x");
        unparser.variable_map_mut().define_variable(
            var_qn.clone(),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(7)),
        );

        // Case 1: rollback_writer == false restores OVC/diags/vars, keeps writer + cleared flag + monotonic start_bits.
        let cp_no_writer = unparser.checkpoint_for_suspension();
        unparser.writer.write_bits(0xAB, 8).unwrap();
        unparser.skip_next_leading_sep = false;
        unparser.ovc_values.insert("/b".into(), DfdlValue::Int(2));
        unparser.unparsed_start_bits.insert("/b".into(), 8);
        unparser.diagnostics.warnings.push("spec-warn".into());
        unparser
            .diagnostics
            .errors
            .push(DFDLError::new_static(DFDLErrorKind::Validation, "spec-err"));
        unparser
            .variable_map_mut()
            .set_variable(&var_qn, DfdlValue::Int(99))
            .unwrap();

        // Assert Case 1: writer position (8), cleared sep flag, and `/b` start bit survive; OVC/diags/vars rewind.
        unparser
            .rollback_for_suspension(&cp_no_writer, false)
            .unwrap();
        assert_eq!(unparser.writer.position().0, 8);
        assert!(!unparser.skip_next_leading_sep);
        assert_eq!(unparser.ovc_values.get("/b"), None);
        assert_eq!(unparser.unparsed_start_bits.get("/b"), Some(&8));
        assert_eq!(unparser.diagnostics.warnings.len(), 1);
        assert_eq!(unparser.diagnostics.errors.len(), 1);
        assert_eq!(
            unparser
                .active_variable_map
                .as_ref()
                .and_then(|vm| vm.get_variable_qname(&var_qn)),
            Some(&DfdlValue::Int(7))
        );

        // Case 2: rollback_writer == true restores writer position AND `skip_next_leading_sep`.
        unparser.skip_next_leading_sep = true;
        let cp_with_writer = unparser.checkpoint_for_suspension();
        unparser.writer.write_bits(0xCD, 8).unwrap();
        unparser.skip_next_leading_sep = false;
        unparser.ovc_values.insert("/a".into(), DfdlValue::Int(42));

        // Assert Case 2: writer position returns to bit 8 and both `skip_next_leading_sep` and `/a` restore.
        unparser
            .rollback_for_suspension(&cp_with_writer, true)
            .unwrap();
        assert_eq!(unparser.writer.position().0, 8);
        assert!(unparser.skip_next_leading_sep);
        assert_eq!(unparser.ovc_values.get("/a"), Some(&DfdlValue::Int(1)));
    }
}
