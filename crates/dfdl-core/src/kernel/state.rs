//! Runtime semantic value-state abstractions decoupling live semantic execution state
//! from output tree materialization (`InfosetBuilder` / `InfosetDocument`).
//!
//! Both [`IndexedValueStore`] (preallocated slot storage with bounded undo-log rollback)
//! and [`InfosetBuilderView`] (tree-backed adapter for the general parser) implement
//! [`SemanticValueView`] so expression helpers such as [`read_dispatch_int_key`] execute
//! identically across streaming validation and full infoset parsing.

extern crate alloc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::infoset::{DfdlValue, ElementState, InfosetBuilder};
use crate::types::{InfosetPath, UnqualifiedPathStepPolicy};

static NEXT_STORE_ID: AtomicU32 = AtomicU32::new(1);

#[inline]
fn alloc_store_id() -> u32 {
    loop {
        let id = NEXT_STORE_ID.fetch_add(1, Ordering::Relaxed);
        if id != 0 {
            return id;
        }
    }
}

/// Compiler-assigned dense index identifying a retained value slot in a runtime store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ValueSlotId(pub u32);

/// Runtime lexical/occurrence scope identifier isolating repeated occurrences of slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ScopeId(pub u32);

impl ScopeId {
    /// Document root scope active outside pushed occurrence/group scopes.
    pub const ROOT: Self = Self(0);
}

/// Typed invariant, scope, or capacity error surfaced by [`SemanticValueView`] and [`IndexedValueStore`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotError {
    /// Referenced [`ValueSlotId`] is out of bounds for the active slot binding table.
    InvalidSlot(ValueSlotId),
    /// Bounded speculative undo journal exhausted its preallocated capacity.
    JournalExhausted,
    /// Bounded runtime scope stack reached `max_scope_depth`.
    ScopeDepthExhausted,
    /// Bounded scope-save buffer reached `max_scope_saved`.
    ScopeSavedExhausted,
    /// Bounded nested speculative transaction stack reached `max_tx_depth`.
    TxDepthExhausted,
    /// Transaction checkpoint token was stale, cross-store, post-reset, or out of LIFO order.
    InvalidCheckpoint,
    /// Runtime occurrence scope token was invalid, out of order, or predated an active checkpoint.
    InvalidScope,
    /// Path normalization or tree lookup failed with a structural/DFDL evaluation error.
    LookupError,
}

/// Hard preallocated capacity limits governing an [`IndexedValueStore`] (`RT-02`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreLimits {
    /// Fixed number of allocated value slots.
    pub slot_count: usize,
    /// Maximum speculative undo-log records permitted before raising [`SlotError::JournalExhausted`].
    pub max_undo_entries: usize,
    /// Maximum nested runtime scope depth permitted before raising [`SlotError::ScopeDepthExhausted`].
    pub max_scope_depth: usize,
    /// Maximum saved-slot records across active scopes before raising [`SlotError::ScopeSavedExhausted`].
    pub max_scope_saved: usize,
    /// Maximum nested speculative transactions permitted before raising [`SlotError::TxDepthExhausted`].
    pub max_tx_depth: usize,
}

impl StoreLimits {
    /// Computes balanced default preallocated limits for `slot_count` semantic slots.
    #[inline]
    #[must_use]
    pub fn for_slots(slot_count: usize) -> Self {
        let bounded = slot_count.saturating_mul(4).clamp(16, 1024);
        Self {
            slot_count,
            max_undo_entries: bounded,
            max_scope_depth: 64,
            max_scope_saved: bounded,
            max_tx_depth: 64,
        }
    }
}

/// Controls scope visibility when reading a semantic slot through [`SemanticValueView::read_slot_scoped`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotScopeFilter {
    /// Return the currently visible value regardless of which enclosing scope bound it.
    AnyActive,
    /// Return [`SlotValue::Unavailable`] unless bound in [`SemanticValueView::current_scope`].
    CurrentScopeOnly,
}

/// Slot reading paired with its binding [`ScopeId`] and 1-based `occursIndex` provenance (`RT-03`, `RT-06`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoundSlotReading {
    /// Value outcome for the slot (`Unavailable`, `UnsupportedRepresentation`, or `Value`).
    pub value: SlotValue,
    /// Runtime occurrence scope identifier in which the current value was bound.
    pub scope: ScopeId,
    /// 1-based `dfdl:occursIndex()` context active when the value was bound.
    pub occurs_index: usize,
}

/// Move-only runtime scope token binding an open scope to a specific [`IndexedValueStore`] generation (`RT-01`).
#[derive(Debug, PartialEq, Eq)]
pub struct ScopeToken {
    store_id: u32,
    generation: u64,
    scope_id: ScopeId,
}

impl ScopeToken {
    /// Returns the underlying [`ScopeId`] carried by this move-only token.
    #[inline]
    #[must_use]
    pub const fn scope_id(&self) -> ScopeId {
        self.scope_id
    }
}

/// Outcome of reading a semantic value slot through [`SemanticValueView`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SlotValue {
    /// Target element/slot is valid in the plan but has no value in the current execution state.
    Unavailable,
    /// Target element holds a representation not representable as a [`CompactScalar`]
    /// (requiring general infoset evaluation).
    UnsupportedRepresentation,
    /// Target element/slot contains a populated [`CompactScalar`] value.
    Value(CompactScalar),
}

/// Compact, allocation-free scalar value representation stored in indexed runtime slots.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CompactScalar {
    /// Slot has not been populated in the current scope.
    Unset,
    /// Unsigned integer value up to 64 bits.
    Unsigned(u64),
    /// Signed two's-complement integer value up to 64 bits.
    Signed(i64),
    /// IEEE 754 32-bit float.
    Float32(f32),
    /// IEEE 754 64-bit float.
    Float64(f64),
    /// Logical boolean value.
    Bool(bool),
    /// Byte slice span inside the input buffer (`start`..`start + len`).
    ByteRange {
        /// Starting byte offset in the active input buffer.
        start: usize,
        /// Byte length of the slice.
        len: usize,
    },
}

impl CompactScalar {
    /// Converts integer/boolean variants into `i128` for uniform range/key comparisons.
    #[inline]
    #[must_use]
    pub const fn as_i128(&self) -> Option<i128> {
        match *self {
            Self::Unsigned(v) => Some(v as i128),
            Self::Signed(v) => Some(v as i128),
            Self::Bool(b) => Some(if b { 1 } else { 0 }),
            Self::Unset | Self::Float32(_) | Self::Float64(_) | Self::ByteRange { .. } => None,
        }
    }

    /// Converts unsigned or non-negative signed/bool scalars into `u64`.
    #[inline]
    #[must_use]
    pub const fn as_u64(&self) -> Option<u64> {
        match *self {
            Self::Unsigned(v) => Some(v),
            Self::Signed(v) if v >= 0 => Some(v as u64),
            Self::Bool(b) => Some(if b { 1 } else { 0 }),
            _ => None,
        }
    }
}

/// Move-only opaque transaction token binding a transaction ID to a specific [`IndexedValueStore`]
/// generation, undo-log watermark, active scope depth, and cursor state (`RT-01`, `RT-05`).
#[derive(Debug, PartialEq, Eq)]
pub struct SemanticCheckpoint {
    store_id: u32,
    generation: u64,
    tx_id: u64,
    undo_watermark: usize,
    scope_depth: usize,
    scope_saved_watermark: usize,
    occurs_index: usize,
    bit_pos: usize,
}

/// Narrow read-only view over live semantic execution state independent of output trees.
pub trait SemanticValueView {
    /// Reads `slot`, distinguishing invalid slot identifiers, unavailable values, and
    /// unsupported scalar representations.
    ///
    /// # Errors
    /// Returns [`SlotError::InvalidSlot`] if `slot` is outside the view's binding range, or
    /// [`SlotError::LookupError`] if tree-backed path resolution raises a DFDL error.
    fn read_slot(&self, slot: ValueSlotId) -> Result<SlotValue, SlotError>;

    /// Reads `slot` filtered according to `filter` (`AnyActive` vs `CurrentScopeOnly`).
    ///
    /// # Errors
    /// Returns [`SlotError::InvalidSlot`] if `slot` is out of range, or [`SlotError::LookupError`]
    /// on tree lookup failures.
    fn read_slot_scoped(&self, slot: ValueSlotId, filter: SlotScopeFilter) -> Result<SlotValue, SlotError>;

    /// Reads `slot` together with its binding [`ScopeId`] and 1-based `occursIndex` provenance.
    ///
    /// # Errors
    /// Returns [`SlotError::InvalidSlot`] if `slot` is out of range, or [`SlotError::LookupError`]
    /// on tree lookup failures.
    fn read_slot_with_provenance(&self, slot: ValueSlotId) -> Result<BoundSlotReading, SlotError>;

    /// Returns the active runtime occurrence scope identifier.
    fn current_scope(&self) -> ScopeId;

    /// Returns the active 1-based `dfdl:occursIndex()` context.
    fn occurs_index(&self) -> usize;

    /// Returns the active 0-based bitstream bit position.
    fn current_bit_pos(&self) -> usize;
}

/// Shared consumer reading an integer `choiceDispatchKey` through any [`SemanticValueView`].
///
/// Only integer scalars (`Unsigned` / `Signed`) are returned so booleans (`"true"`/`"false"`)
/// and strings preserve their canonical XPath string lexical formatting.
///
/// # Errors
/// Propagates [`SlotError`] when `slot` is invalid or path resolution fails in `view`.
#[inline]
pub fn read_dispatch_int_key<V: SemanticValueView>(
    view: &V,
    slot: ValueSlotId,
) -> Result<Option<i128>, SlotError> {
    match view.read_slot(slot)? {
        SlotValue::Value(CompactScalar::Unsigned(v)) => Ok(Some(i128::from(v))),
        SlotValue::Value(CompactScalar::Signed(v)) => Ok(Some(i128::from(v))),
        SlotValue::Value(_)
        | SlotValue::Unavailable
        | SlotValue::UnsupportedRepresentation => Ok(None),
    }
}

/// Shared consumer reading a non-negative integer `dfdl:occursCount` through any [`SemanticValueView`].
///
/// Only non-negative integer scalars (`Unsigned` / non-negative `Signed`) convertible to `usize`
/// are returned so booleans, floats, negative integers, and strings fall back to full XPath/coercion
/// handling.
///
/// # Errors
/// Propagates [`SlotError`] when `slot` is invalid or path resolution fails in `view`.
#[inline]
pub fn read_non_negative_usize<V: SemanticValueView>(
    view: &V,
    slot: ValueSlotId,
) -> Result<Option<usize>, SlotError> {
    match view.read_slot(slot)? {
        SlotValue::Value(CompactScalar::Unsigned(v)) => Ok(usize::try_from(v).ok()),
        SlotValue::Value(CompactScalar::Signed(v)) if v >= 0 => Ok(usize::try_from(v).ok()),
        SlotValue::Value(_)
        | SlotValue::Unavailable
        | SlotValue::UnsupportedRepresentation => Ok(None),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ScopeFrame {
    scope_id: ScopeId,
    prev_occurs_index: usize,
    saved_start: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum UndoEntry {
    Write {
        slot: ValueSlotId,
        prev_value: CompactScalar,
        prev_scope: ScopeId,
        prev_occurs_index: usize,
    },
    PushScope {
        prev_occurs_index: usize,
        saved_len: usize,
    },
}

/// Preallocated, zero-reallocation indexed slot store with scoped occurrences and bounded undo rollback.
#[derive(Debug)]
pub struct IndexedValueStore {
    store_id: u32,
    generation: u64,
    limits: StoreLimits,
    slots: Vec<(CompactScalar, ScopeId, usize)>,
    scope_stack: Vec<ScopeFrame>,
    scope_saved: Vec<(ValueSlotId, CompactScalar, ScopeId, usize)>,
    next_scope_id: u32,
    undo_log: Vec<UndoEntry>,
    active_tx_ids: Vec<(u64, usize)>,
    next_tx_id: u64,
    occurs_index: usize,
    bit_pos: usize,
}

impl Clone for IndexedValueStore {
    fn clone(&self) -> Self {
        let undo_log = Vec::with_capacity(self.limits.max_undo_entries);
        // Active transaction tokens and ScopeTokens from the source store cannot commit,
        // roll back, or pop on the clone, so the clone receives a distinct store_id and fresh tx state.
        let mut scope_stack = Vec::with_capacity(self.limits.max_scope_depth);
        scope_stack.extend_from_slice(&self.scope_stack);
        let mut scope_saved = Vec::with_capacity(self.limits.max_scope_saved);
        scope_saved.extend_from_slice(&self.scope_saved);
        Self {
            store_id: alloc_store_id(),
            generation: 1,
            limits: self.limits,
            slots: self.slots.clone(),
            scope_stack,
            scope_saved,
            next_scope_id: self.next_scope_id,
            undo_log,
            active_tx_ids: Vec::with_capacity(self.limits.max_tx_depth),
            next_tx_id: 1,
            occurs_index: self.occurs_index,
            bit_pos: self.bit_pos,
        }
    }
}

impl IndexedValueStore {
    /// Allocates fixed capacity for `slot_count` semantic slots and default bounded limits.
    #[must_use]
    pub fn with_capacity(slot_count: usize) -> Self {
        Self::with_limits(StoreLimits::for_slots(slot_count))
    }

    /// Allocates fixed capacity for `slot_count` semantic slots and at most `max_undo_entries`
    /// speculative undo-log records (preventing heap growth during execution).
    #[must_use]
    pub fn with_capacity_and_journal(slot_count: usize, max_undo_entries: usize) -> Self {
        let mut limits = StoreLimits::for_slots(slot_count);
        limits.max_undo_entries = max_undo_entries;
        Self::with_limits(limits)
    }

    /// Preallocates all internal vectors up front according to `limits` (`RT-02`) so subsequent
    /// push/write/checkpoint/rollback calls never reallocate on the heap.
    #[must_use]
    pub fn with_limits(limits: StoreLimits) -> Self {
        Self {
            store_id: alloc_store_id(),
            generation: 1,
            limits,
            slots: vec![(CompactScalar::Unset, ScopeId::ROOT, 1); limits.slot_count],
            scope_stack: Vec::with_capacity(limits.max_scope_depth),
            scope_saved: Vec::with_capacity(limits.max_scope_saved),
            next_scope_id: 1,
            undo_log: Vec::with_capacity(limits.max_undo_entries),
            active_tx_ids: Vec::with_capacity(limits.max_tx_depth),
            next_tx_id: 1,
            occurs_index: 1,
            bit_pos: 0,
        }
    }

    /// Resets all slots, occurrence scopes, cursor state, and active transactions without freeing
    /// preallocated capacity, advancing [`Self`] to a fresh generation (`RT-01`).
    #[inline]
    pub fn reset(&mut self) {
        self.slots.fill((CompactScalar::Unset, ScopeId::ROOT, 1));
        self.scope_stack.clear();
        self.scope_saved.clear();
        self.next_scope_id = 1;
        self.undo_log.clear();
        self.active_tx_ids.clear();
        self.next_tx_id = self.next_tx_id.wrapping_add(1).max(1);
        self.generation = self.generation.wrapping_add(1).max(1);
        self.occurs_index = 1;
        self.bit_pos = 0;
    }

    /// Returns the hard capacity limits configured for this store.
    #[inline]
    #[must_use]
    pub const fn limits(&self) -> StoreLimits {
        self.limits
    }

    /// Returns the active reset generation counter for stale-token validation.
    #[inline]
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// Returns the allocated number of value slots.
    #[inline]
    #[must_use]
    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    /// Returns the configured hard cap on speculative undo journal entries.
    #[inline]
    #[must_use]
    pub const fn max_undo_entries(&self) -> usize {
        self.limits.max_undo_entries
    }

    /// Updates the current 1-based array occurrence index.
    #[inline]
    pub fn set_occurs_index(&mut self, occurs_index: usize) {
        self.occurs_index = occurs_index;
    }

    /// Updates the current 0-based bit position.
    #[inline]
    pub fn set_bit_pos(&mut self, bit_pos: usize) {
        self.bit_pos = bit_pos;
    }

    /// Pushes a nested runtime occurrence/group scope, saving previous occurrence state
    /// and updating `occurs_index`. Slots modified within this scope automatically revert
    /// upon [`Self::pop_scope`], preventing stale reads across repeated occurrences.
    ///
    /// # Errors
    /// Returns [`SlotError::ScopeDepthExhausted`] if `max_scope_depth` would be exceeded,
    /// [`SlotError::JournalExhausted`] inside a transaction if recording the scope push
    /// would exceed `max_undo_entries`, or [`SlotError::InvalidScope`] if scope IDs wrap around.
    #[inline]
    pub fn push_scope(&mut self, occurs_index: usize) -> Result<ScopeToken, SlotError> {
        if self.scope_stack.len() >= self.limits.max_scope_depth {
            return Err(SlotError::ScopeDepthExhausted);
        }
        let Some(next_id) = self.next_scope_id.checked_add(1) else {
            return Err(SlotError::InvalidScope);
        };
        if !self.active_tx_ids.is_empty() {
            if self.undo_log.len() >= self.limits.max_undo_entries {
                return Err(SlotError::JournalExhausted);
            }
            self.undo_log.push(UndoEntry::PushScope {
                prev_occurs_index: self.occurs_index,
                saved_len: self.scope_saved.len(),
            });
        }
        let scope_id = ScopeId(self.next_scope_id);
        self.next_scope_id = next_id;
        self.scope_stack.push(ScopeFrame {
            scope_id,
            prev_occurs_index: self.occurs_index,
            saved_start: self.scope_saved.len(),
        });
        self.occurs_index = occurs_index;
        Ok(ScopeToken {
            store_id: self.store_id,
            generation: self.generation,
            scope_id,
        })
    }

    /// Pops the innermost scope `token`, restoring all slots written inside that scope
    /// to their prior values, scopes, and `occursIndex` provenance (`RT-01`, `RT-03`).
    ///
    /// # Errors
    /// Returns `Err((SlotError::InvalidScope, token))` without mutating state if `token` belongs
    /// to another store, predates [`Self::reset`], is not the innermost scope, or predates the
    /// innermost active transaction checkpoint.
    #[inline]
    pub fn pop_scope(&mut self, token: ScopeToken) -> Result<(), (SlotError, ScopeToken)> {
        if token.store_id != self.store_id || token.generation != self.generation {
            return Err((SlotError::InvalidScope, token));
        }
        let Some(top) = self.scope_stack.last() else {
            return Err((SlotError::InvalidScope, token));
        };
        if top.scope_id != token.scope_id {
            return Err((SlotError::InvalidScope, token));
        }
        if let Some(&(_, tx_scope_depth)) = self.active_tx_ids.last() {
            if self.scope_stack.len() <= tx_scope_depth {
                return Err((SlotError::InvalidScope, token));
            }
        }
        let Some(frame) = self.scope_stack.pop() else {
            return Err((SlotError::InvalidScope, token));
        };
        while self.scope_saved.len() > frame.saved_start {
            if let Some((slot, prev_val, prev_scope, prev_occ)) = self.scope_saved.pop() {
                if let Ok(slot_idx) = usize::try_from(slot.0) {
                    if let Some(entry) = self.slots.get_mut(slot_idx) {
                        *entry = (prev_val, prev_scope, prev_occ);
                    }
                }
            }
        }
        self.occurs_index = frame.prev_occurs_index;
        Ok(())
    }

    /// Reads `slot` only if it was written in [`Self::current_scope`], returning [`SlotValue::Unavailable`]
    /// for slots populated only in outer/root scopes.
    ///
    /// # Errors
    /// Returns [`SlotError::InvalidSlot`] if `slot` is out of range.
    #[inline]
    pub fn read_slot_in_current_scope(&self, slot: ValueSlotId) -> Result<SlotValue, SlotError> {
        self.read_slot_scoped(slot, SlotScopeFilter::CurrentScopeOnly)
    }

    /// Writes `value` into `slot`, recording a bounded undo entry when inside a transaction and
    /// stamping `self.current_scope()` and `self.occurs_index` provenance atomically (`RT-02`, `RT-03`).
    ///
    /// # Errors
    /// Returns [`SlotError::InvalidSlot`] if `slot` is out of range, [`SlotError::JournalExhausted`]
    /// if the speculative undo journal is full, or [`SlotError::ScopeSavedExhausted`] if the scoped
    /// save buffer is full; no state is mutated when returning an error.
    #[inline]
    pub fn write(&mut self, slot: ValueSlotId, value: CompactScalar) -> Result<(), SlotError> {
        let Ok(slot_idx) = usize::try_from(slot.0) else {
            return Err(SlotError::InvalidSlot(slot));
        };
        let Some(&(prev_val, prev_scope, prev_occ)) = self.slots.get(slot_idx) else {
            return Err(SlotError::InvalidSlot(slot));
        };
        let cur_scope = self.current_scope();
        let in_tx = !self.active_tx_ids.is_empty();
        if in_tx && self.undo_log.len() >= self.limits.max_undo_entries {
            return Err(SlotError::JournalExhausted);
        }
        let needs_scope_save = cur_scope != ScopeId::ROOT && prev_scope != cur_scope;
        if needs_scope_save && self.scope_saved.len() >= self.limits.max_scope_saved {
            return Err(SlotError::ScopeSavedExhausted);
        }
        if needs_scope_save {
            self.scope_saved.push((slot, prev_val, prev_scope, prev_occ));
        }
        if in_tx {
            self.undo_log.push(UndoEntry::Write {
                slot,
                prev_value: prev_val,
                prev_scope,
                prev_occurs_index: prev_occ,
            });
        }
        if let Some(entry) = self.slots.get_mut(slot_idx) {
            *entry = (value, cur_scope, self.occurs_index);
        }
        Ok(())
    }

    /// Begins a speculative transaction frame and captures store identity, generation, transaction ID,
    /// undo watermark, scope depth, `occurs_index`, and `bit_pos` (`RT-01`, `RT-02`).
    ///
    /// # Errors
    /// Returns [`SlotError::TxDepthExhausted`] if `max_tx_depth` is already reached.
    #[inline]
    pub fn checkpoint(&mut self) -> Result<SemanticCheckpoint, SlotError> {
        if self.active_tx_ids.len() >= self.limits.max_tx_depth {
            return Err(SlotError::TxDepthExhausted);
        }
        let tx_id = self.next_tx_id;
        self.next_tx_id = self.next_tx_id.wrapping_add(1).max(1);
        let scope_depth = self.scope_stack.len();
        self.active_tx_ids.push((tx_id, scope_depth));
        Ok(SemanticCheckpoint {
            store_id: self.store_id,
            generation: self.generation,
            tx_id,
            undo_watermark: self.undo_log.len(),
            scope_depth,
            scope_saved_watermark: self.scope_saved.len(),
            occurs_index: self.occurs_index,
            bit_pos: self.bit_pos,
        })
    }

    /// Commits a speculative transaction frame matching the innermost active checkpoint `cp` (`RT-05`).
    ///
    /// Returns the unused checkpoint token on error without modifying store state so the caller
    /// can unwind nested frames cleanly.
    ///
    /// # Errors
    /// Returns `Err((SlotError::InvalidCheckpoint, cp))` if `cp` is from another store, predates
    /// [`Self::reset`], or is not the innermost active transaction; or `Err((SlotError::InvalidScope, cp))`
    /// if a scope opened inside `cp` was not popped before committing.
    #[inline]
    pub fn commit(&mut self, cp: SemanticCheckpoint) -> Result<(), (SlotError, SemanticCheckpoint)> {
        if cp.store_id != self.store_id
            || cp.generation != self.generation
            || self.active_tx_ids.last() != Some(&(cp.tx_id, cp.scope_depth))
        {
            return Err((SlotError::InvalidCheckpoint, cp));
        }
        if self.scope_stack.len() != cp.scope_depth {
            return Err((SlotError::InvalidScope, cp));
        }
        self.active_tx_ids.pop();
        if self.active_tx_ids.is_empty() {
            self.undo_log.clear();
        }
        Ok(())
    }

    /// Rolls back all slot writes, scopes, `occurs_index`, and `bit_pos` recorded after `cp` (`RT-05`).
    ///
    /// # Errors
    /// Returns `Err((SlotError::InvalidCheckpoint, cp))` without mutating state if `cp` is from
    /// another store, predates [`Self::reset`], or is not the innermost active transaction.
    #[inline]
    pub fn rollback(&mut self, cp: SemanticCheckpoint) -> Result<(), (SlotError, SemanticCheckpoint)> {
        if cp.store_id != self.store_id
            || cp.generation != self.generation
            || self.active_tx_ids.last() != Some(&(cp.tx_id, cp.scope_depth))
            || cp.undo_watermark > self.undo_log.len()
            || cp.scope_depth > self.scope_stack.len()
            || cp.scope_saved_watermark > self.scope_saved.len()
        {
            return Err((SlotError::InvalidCheckpoint, cp));
        }
        while self.undo_log.len() > cp.undo_watermark {
            if let Some(entry) = self.undo_log.pop() {
                match entry {
                    UndoEntry::Write {
                        slot,
                        prev_value,
                        prev_scope,
                        prev_occurs_index,
                    } => {
                        if let Ok(slot_idx) = usize::try_from(slot.0) {
                            if let Some(entry) = self.slots.get_mut(slot_idx) {
                                *entry = (prev_value, prev_scope, prev_occurs_index);
                            }
                        }
                    }
                    UndoEntry::PushScope {
                        prev_occurs_index,
                        saved_len,
                    } => {
                        if self.scope_stack.len() > cp.scope_depth {
                            self.scope_stack.pop();
                        }
                        self.scope_saved.truncate(saved_len);
                        self.occurs_index = prev_occurs_index;
                    }
                }
            }
        }
        self.scope_stack.truncate(cp.scope_depth);
        self.scope_saved.truncate(cp.scope_saved_watermark);
        self.occurs_index = cp.occurs_index;
        self.bit_pos = cp.bit_pos;
        self.active_tx_ids.pop();
        Ok(())
    }
}

impl SemanticValueView for IndexedValueStore {
    #[inline]
    fn read_slot(&self, slot: ValueSlotId) -> Result<SlotValue, SlotError> {
        self.read_slot_scoped(slot, SlotScopeFilter::AnyActive)
    }

    #[inline]
    fn read_slot_scoped(&self, slot: ValueSlotId, filter: SlotScopeFilter) -> Result<SlotValue, SlotError> {
        let Ok(slot_idx) = usize::try_from(slot.0) else {
            return Err(SlotError::InvalidSlot(slot));
        };
        let Some(&(scalar, slot_scope, _)) = self.slots.get(slot_idx) else {
            return Err(SlotError::InvalidSlot(slot));
        };
        if scalar == CompactScalar::Unset {
            return Ok(SlotValue::Unavailable);
        }
        if matches!(filter, SlotScopeFilter::CurrentScopeOnly) && slot_scope != self.current_scope()
        {
            return Ok(SlotValue::Unavailable);
        }
        Ok(SlotValue::Value(scalar))
    }

    #[inline]
    fn read_slot_with_provenance(&self, slot: ValueSlotId) -> Result<BoundSlotReading, SlotError> {
        let Ok(slot_idx) = usize::try_from(slot.0) else {
            return Err(SlotError::InvalidSlot(slot));
        };
        let Some(&(scalar, scope, occ_idx)) = self.slots.get(slot_idx) else {
            return Err(SlotError::InvalidSlot(slot));
        };
        let value = if scalar == CompactScalar::Unset {
            SlotValue::Unavailable
        } else {
            SlotValue::Value(scalar)
        };
        Ok(BoundSlotReading {
            value,
            scope,
            occurs_index: occ_idx,
        })
    }

    #[inline]
    fn current_scope(&self) -> ScopeId {
        self.scope_stack
            .last()
            .map_or(ScopeId::ROOT, |f| f.scope_id)
    }

    #[inline]
    fn occurs_index(&self) -> usize {
        self.occurs_index
    }

    #[inline]
    fn current_bit_pos(&self) -> usize {
        self.bit_pos
    }
}

/// Tree-path binding associating a [`ValueSlotId`] with a path inside [`InfosetBuilderView`].
#[derive(Debug, Clone, Copy)]
pub struct SlotBinding<'a> {
    /// Target path expression AST path (relative or absolute).
    pub path: &'a InfosetPath,
    /// Active evaluation context path in the document.
    pub current_path: &'a InfosetPath,
    /// In-scope `(prefix, uri)` bindings at the expression site.
    pub namespaces: &'a [(String, String)],
    /// Active schema policy for unqualified path steps.
    pub policy: UnqualifiedPathStepPolicy,
}

/// Functional tree-backed [`SemanticValueView`] adapter reading live scalars from [`InfosetBuilder`].
pub struct InfosetBuilderView<'a> {
    builder: &'a InfosetBuilder,
    bindings: &'a [SlotBinding<'a>],
    occurs_index: usize,
    bit_pos: usize,
}

impl<'a> InfosetBuilderView<'a> {
    /// Wraps `builder` with an empty binding slice (`read_slot` returns `InvalidSlot`).
    #[inline]
    #[must_use]
    pub const fn new(builder: &'a InfosetBuilder, occurs_index: usize, bit_pos: usize) -> Self {
        Self {
            builder,
            bindings: &[],
            occurs_index,
            bit_pos,
        }
    }

    /// Wraps `builder` alongside path bindings mapped by [`ValueSlotId`].
    #[inline]
    #[must_use]
    pub const fn with_bindings(
        builder: &'a InfosetBuilder,
        bindings: &'a [SlotBinding<'a>],
        occurs_index: usize,
        bit_pos: usize,
    ) -> Self {
        Self {
            builder,
            bindings,
            occurs_index,
            bit_pos,
        }
    }

    /// Returns the underlying [`InfosetBuilder`] reference for full-tree expression fallback.
    #[inline]
    #[must_use]
    pub const fn builder(&self) -> &'a InfosetBuilder {
        self.builder
    }
}

impl SemanticValueView for InfosetBuilderView<'_> {
    fn read_slot(&self, slot: ValueSlotId) -> Result<SlotValue, SlotError> {
        let slot_idx = usize::try_from(slot.0).map_err(|_| SlotError::InvalidSlot(slot))?;
        let binding = self
            .bindings
            .get(slot_idx)
            .ok_or(SlotError::InvalidSlot(slot))?;

        if binding
            .path
            .steps()
            .iter()
            .any(|s| s.predicate_expr.is_some() || s.index_predicate.is_some())
        {
            return Ok(SlotValue::UnsupportedRepresentation);
        }

        let norm = crate::expr::eval::navigation::normalize_plain_infoset_path(
            binding.path,
            binding.current_path,
            binding.namespaces,
            binding.policy,
        )
        .map_err(|_| SlotError::LookupError)?;
        let is_self_ref = binding.path.is_self_only()
            || norm == *binding.current_path
            || crate::expr::eval::navigation::paths_refer_to_same_node_with_ns(
                &norm,
                binding.current_path,
                binding.namespaces,
                self.occurs_index,
            );
        let found = self
            .builder
            .find_element_with_policy_checked(
                &norm,
                self.occurs_index,
                is_self_ref,
                binding.policy,
                binding.namespaces,
            )
            .map_err(|_| SlotError::LookupError)?;

        let Some(el) = found else {
            return Ok(SlotValue::Unavailable);
        };

        match &el.state {
            ElementState::Value(dv) => Ok(dfdl_value_to_slot_value(dv)),
            ElementState::Empty | ElementState::Nil | ElementState::NoValue | ElementState::Absent => {
                Ok(SlotValue::Unavailable)
            }
        }
    }

    #[inline]
    fn read_slot_scoped(&self, slot: ValueSlotId, _filter: SlotScopeFilter) -> Result<SlotValue, SlotError> {
        self.read_slot(slot)
    }

    #[inline]
    fn read_slot_with_provenance(&self, slot: ValueSlotId) -> Result<BoundSlotReading, SlotError> {
        let value = self.read_slot(slot)?;
        Ok(BoundSlotReading {
            value,
            scope: self.current_scope(),
            occurs_index: self.occurs_index,
        })
    }

    #[inline]
    fn current_scope(&self) -> ScopeId {
        ScopeId(u32::try_from(self.occurs_index).unwrap_or(u32::MAX))
    }

    #[inline]
    fn occurs_index(&self) -> usize {
        self.occurs_index
    }

    #[inline]
    fn current_bit_pos(&self) -> usize {
        self.bit_pos
    }
}

#[inline]
fn dfdl_value_to_slot_value(val: &DfdlValue) -> SlotValue {
    match val {
        DfdlValue::Byte(v) => SlotValue::Value(CompactScalar::Signed(i64::from(*v))),
        DfdlValue::UnsignedByte(v) => SlotValue::Value(CompactScalar::Unsigned(u64::from(*v))),
        DfdlValue::Short(v) => SlotValue::Value(CompactScalar::Signed(i64::from(*v))),
        DfdlValue::UnsignedShort(v) => SlotValue::Value(CompactScalar::Unsigned(u64::from(*v))),
        DfdlValue::Int(v) => SlotValue::Value(CompactScalar::Signed(i64::from(*v))),
        DfdlValue::UnsignedInt(v) => SlotValue::Value(CompactScalar::Unsigned(u64::from(*v))),
        DfdlValue::Long(v) => SlotValue::Value(CompactScalar::Signed(*v)),
        DfdlValue::UnsignedLong(v) => SlotValue::Value(CompactScalar::Unsigned(*v)),
        DfdlValue::Float(v) => SlotValue::Value(CompactScalar::Float32(*v)),
        DfdlValue::Double(v) => SlotValue::Value(CompactScalar::Float64(*v)),
        DfdlValue::Boolean(b) => SlotValue::Value(CompactScalar::Bool(*b)),
        _ => SlotValue::UnsupportedRepresentation,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::infoset::InfosetEvent;
    use crate::types::QName;

    #[test]
    fn test_indexed_value_store_transactions_errors_and_reset() {
        let mut store = IndexedValueStore::with_capacity_and_journal(3, 4);
        assert_eq!(store.slot_count(), 3);
        assert_eq!(store.max_undo_entries(), 4);
        assert_eq!(store.read_slot(ValueSlotId(0)), Ok(SlotValue::Unavailable));
        assert_eq!(
            store.read_slot(ValueSlotId(99)),
            Err(SlotError::InvalidSlot(ValueSlotId(99)))
        );
        assert_eq!(
            store.write(ValueSlotId(99), CompactScalar::Bool(true)),
            Err(SlotError::InvalidSlot(ValueSlotId(99)))
        );

        store.write(ValueSlotId(0), CompactScalar::Unsigned(42)).unwrap();
        store.set_occurs_index(2);
        store.set_bit_pos(32);

        let cp_outer = store.checkpoint().unwrap();
        store.write(ValueSlotId(0), CompactScalar::Signed(-7)).unwrap();
        store.write(ValueSlotId(1), CompactScalar::Bool(true)).unwrap();
        store.set_occurs_index(9);
        store.set_bit_pos(96);

        let cp_inner = store.checkpoint().unwrap();
        store.write(ValueSlotId(1), CompactScalar::Bool(false)).unwrap();
        store.commit(cp_inner).unwrap();
        assert_eq!(
            store.read_slot(ValueSlotId(1)),
            Ok(SlotValue::Value(CompactScalar::Bool(false)))
        );

        // Rolling back outer restores slot values (including committed inner change) AND cursor metadata.
        store.rollback(cp_outer).unwrap();
        assert_eq!(
            store.read_slot(ValueSlotId(0)),
            Ok(SlotValue::Value(CompactScalar::Unsigned(42)))
        );
        assert_eq!(store.read_slot(ValueSlotId(1)), Ok(SlotValue::Unavailable));
        assert_eq!(store.occurs_index(), 2);
        assert_eq!(store.current_bit_pos(), 32);

        // Out-of-order commit/rollback on outer checkpoint while inner transaction is open must fail
        // and return the unused checkpoint token intact (`RT-05`).
        let cp_out = store.checkpoint().unwrap();
        let cp_in = store.checkpoint().unwrap();
        let err = store.commit(cp_out).unwrap_err();
        assert_eq!(err.0, SlotError::InvalidCheckpoint);
        let cp_out_returned = err.1;
        store.rollback(cp_in).unwrap();
        store.rollback(cp_out_returned).unwrap();

        // Exhausting bounded undo journal returns JournalExhausted atomically without reallocating or mutating.
        let cp_bound = store.checkpoint().unwrap();
        let log_cap = store.undo_log.capacity();
        for _ in 0..4 {
            store.write(ValueSlotId(2), CompactScalar::Unsigned(1)).unwrap();
        }
        assert_eq!(
            store.write(ValueSlotId(2), CompactScalar::Unsigned(2)),
            Err(SlotError::JournalExhausted)
        );
        assert_eq!(
            store.read_slot(ValueSlotId(2)),
            Ok(SlotValue::Value(CompactScalar::Unsigned(1)))
        );
        assert_eq!(store.undo_log.capacity(), log_cap);
        assert!(store.push_scope(2).is_err());
        store.rollback(cp_bound).unwrap();

        // Same-depth stale token reproducer: old token after reset must fail against new generation.
        let cp_first = store.checkpoint().unwrap();
        store.commit(cp_first).unwrap();
        let cp_second = store.checkpoint().unwrap();
        store.commit(cp_second).unwrap();

        // Cross-store and cloned-store checkpoints must be rejected and return the unused token.
        let mut clone_store = store.clone();
        let cp_orig = store.checkpoint().unwrap();
        let cp_clone = clone_store.checkpoint().unwrap();
        let (err_cross, cp_clone_ret) = store.commit(cp_clone).unwrap_err();
        assert_eq!(err_cross, SlotError::InvalidCheckpoint);
        clone_store.commit(cp_clone_ret).unwrap();
        let (err_cross2, cp_orig_ret) = clone_store.rollback(cp_orig).unwrap_err();
        assert_eq!(err_cross2, SlotError::InvalidCheckpoint);
        store.commit(cp_orig_ret).unwrap();

        // Reset increments generation and invalidates prior tokens even if tx_id/depth align.
        let cp_pre_reset = store.checkpoint().unwrap();
        store.set_occurs_index(7);
        store.set_bit_pos(64);
        store.reset();
        let cp_post_reset = store.checkpoint().unwrap();
        let (err_reset, _) = store.rollback(cp_pre_reset).unwrap_err();
        assert_eq!(err_reset, SlotError::InvalidCheckpoint);
        store.commit(cp_post_reset).unwrap();

        let slots_cap = store.slots.capacity();
        store.reset();
        assert_eq!(store.slots.capacity(), slots_cap);
        assert_eq!(store.occurs_index(), 1);
        assert_eq!(store.current_bit_pos(), 0);
        assert_eq!(store.read_slot(ValueSlotId(0)), Ok(SlotValue::Unavailable));
    }

    #[test]
    fn test_indexed_value_store_occurrence_scoping_and_out_of_order_guards() {
        let mut store = IndexedValueStore::with_capacity(2);
        let outer_slot = ValueSlotId(0);
        let item_slot = ValueSlotId(1);
        store.write(outer_slot, CompactScalar::Unsigned(99)).unwrap();

        // Occurrence 1 writes item_slot inside scope 1; outer_slot remains visible with occurs_index=1.
        let sc1 = store.push_scope(1).unwrap();
        assert_ne!(sc1.scope_id(), ScopeId::ROOT);
        assert_eq!(store.current_scope(), sc1.scope_id());
        store.write(item_slot, CompactScalar::Unsigned(11)).unwrap();
        assert_eq!(
            store.read_slot(outer_slot),
            Ok(SlotValue::Value(CompactScalar::Unsigned(99)))
        );
        assert_eq!(
            store.read_slot_in_current_scope(outer_slot),
            Ok(SlotValue::Unavailable)
        );
        assert_eq!(
            store.read_slot_in_current_scope(item_slot),
            Ok(SlotValue::Value(CompactScalar::Unsigned(11)))
        );
        assert_eq!(read_non_negative_usize(&store, item_slot), Ok(Some(11)));

        // Nested scope 2 cannot pop outer scope 1 out of order; returned token still works in LIFO order.
        let sc2 = store.push_scope(2).unwrap();
        store.write(item_slot, CompactScalar::Unsigned(22)).unwrap();
        let prov2 = store.read_slot_with_provenance(item_slot).unwrap();
        assert_eq!(prov2.occurs_index, 2);
        assert_eq!(prov2.scope, sc2.scope_id());
        let (pop_err, sc1_returned) = store.pop_scope(sc1).unwrap_err();
        assert_eq!(pop_err, SlotError::InvalidScope);
        store.pop_scope(sc2).unwrap();
        let prov1 = store.read_slot_with_provenance(item_slot).unwrap();
        assert_eq!(prov1.value, SlotValue::Value(CompactScalar::Unsigned(11)));
        assert_eq!(prov1.occurs_index, 1);
        assert_eq!(prov1.scope, sc1_returned.scope_id());
        store.pop_scope(sc1_returned).unwrap();

        // Next occurrence starts cleanly with no stale item_slot from occurrence 1.
        let sc3 = store.push_scope(2).unwrap();
        assert_eq!(store.read_slot(item_slot), Ok(SlotValue::Unavailable));
        store.pop_scope(sc3).unwrap();

        // Scope opened inside transaction reverts on rollback even after mixed push/pop/writes.
        let cp = store.checkpoint().unwrap();
        let sc_inner = store.push_scope(3).unwrap();
        store.write(outer_slot, CompactScalar::Signed(-5)).unwrap();
        store.pop_scope(sc_inner).unwrap();
        store.write(outer_slot, CompactScalar::Signed(7)).unwrap();
        assert_eq!(read_non_negative_usize(&store, outer_slot), Ok(Some(7)));
        store.rollback(cp).unwrap();
        assert_eq!(store.current_scope(), ScopeId::ROOT);
        let restored = store.read_slot_with_provenance(outer_slot).unwrap();
        assert_eq!(restored.value, SlotValue::Value(CompactScalar::Unsigned(99)));
        assert_eq!(restored.occurs_index, 1);
        assert_eq!(restored.scope, ScopeId::ROOT);

        // Speculative writes inside an already-open scope must truncate `scope_saved` on rollback
        // so rolled-back writes do not leak stale `scope_saved` entries.
        let sc_open = store.push_scope(1).unwrap();
        let saved_before = store.scope_saved.len();
        let cp_inside_scope = store.checkpoint().unwrap();
        store.write(item_slot, CompactScalar::Unsigned(55)).unwrap();
        assert!(store.scope_saved.len() > saved_before);
        store.rollback(cp_inside_scope).unwrap();
        assert_eq!(store.scope_saved.len(), saved_before);
        assert_eq!(store.read_slot(item_slot), Ok(SlotValue::Unavailable));
        store.pop_scope(sc_open).unwrap();
    }

    #[test]
    fn test_rt_store_limits_generation_tokens_and_provenance() {
        let limits = StoreLimits {
            slot_count: 2,
            max_undo_entries: 2,
            max_scope_depth: 2,
            max_scope_saved: 1,
            max_tx_depth: 2,
        };
        let mut store = IndexedValueStore::with_limits(limits);
        assert_eq!(store.limits(), limits);
        let init_caps = (
            store.scope_stack.capacity(),
            store.scope_saved.capacity(),
            store.undo_log.capacity(),
            store.active_tx_ids.capacity(),
        );

        // ScopeDepthExhausted (RT-02): third push fails atomically without reallocating.
        let s1 = store.push_scope(1).unwrap();
        let s2 = store.push_scope(2).unwrap();
        assert_eq!(store.push_scope(3), Err(SlotError::ScopeDepthExhausted));

        // ScopeSavedExhausted (RT-02): second distinct slot write in non-root scope fails atomically.
        store.write(ValueSlotId(0), CompactScalar::Unsigned(10)).unwrap();
        assert_eq!(
            store.write(ValueSlotId(1), CompactScalar::Unsigned(20)),
            Err(SlotError::ScopeSavedExhausted)
        );
        assert_eq!(store.read_slot(ValueSlotId(1)), Ok(SlotValue::Unavailable));

        // Pop scopes and stale-token reset check (RT-01).
        store.pop_scope(s2).unwrap();
        let stale_scope = s1;
        store.reset();
        assert_eq!(store.pop_scope(stale_scope).unwrap_err().0, SlotError::InvalidScope);

        // TxDepthExhausted & commit with unclosed inner scope (RT-02, RT-05).
        let cp1 = store.checkpoint().unwrap();
        let sc_in_tx = store.push_scope(4).unwrap();
        assert_eq!(
            store.commit(cp1).unwrap_err().0,
            SlotError::InvalidScope
        );
        // Re-acquire after checking unclosed scope prevents silent commit: pop scope, test tx cap.
        let _ = store.pop_scope(sc_in_tx);
        store.reset();
        let cp_a = store.checkpoint().unwrap();
        let cp_b = store.checkpoint().unwrap();
        assert_eq!(store.checkpoint(), Err(SlotError::TxDepthExhausted));
        store.commit(cp_b).unwrap();
        store.commit(cp_a).unwrap();

        assert_eq!(
            (
                store.scope_stack.capacity(),
                store.scope_saved.capacity(),
                store.undo_log.capacity(),
                store.active_tx_ids.capacity(),
            ),
            init_caps
        );
    }

    #[test]
    fn test_infoset_builder_view_real_reads_and_validator_parity() {
        use crate::infoset::events::InfosetEventSink;

        let mut builder = InfosetBuilder::new();
        builder.push_event(InfosetEvent::StartDocument).unwrap();
        builder
            .push_event(InfosetEvent::StartElement {
                name: QName::local("pkt"),
                is_nil: false,
            })
            .unwrap();
        builder
            .push_event(InfosetEvent::SimpleValue {
                name: QName::local("tag"),
                value: DfdlValue::UnsignedByte(7),
            })
            .unwrap();
        builder
            .push_event(InfosetEvent::SimpleValue {
                name: QName::local("txt"),
                value: DfdlValue::String(String::from("hi")),
            })
            .unwrap();

        let cur = builder.try_current_path().unwrap();
        let tag_path = InfosetPath::parse("./tag");
        let missing_path = InfosetPath::parse("./missing");
        let txt_path = InfosetPath::parse("./txt");
        let ns = [];
        let bindings = [
            SlotBinding {
                path: &tag_path,
                current_path: &cur,
                namespaces: &ns,
                policy: UnqualifiedPathStepPolicy::NoNamespace,
            },
            SlotBinding {
                path: &missing_path,
                current_path: &cur,
                namespaces: &ns,
                policy: UnqualifiedPathStepPolicy::NoNamespace,
            },
            SlotBinding {
                path: &txt_path,
                current_path: &cur,
                namespaces: &ns,
                policy: UnqualifiedPathStepPolicy::NoNamespace,
            },
        ];

        let tree_view = InfosetBuilderView::with_bindings(&builder, &bindings, 1, 8);
        assert_eq!(
            tree_view.read_slot(ValueSlotId(0)),
            Ok(SlotValue::Value(CompactScalar::Unsigned(7)))
        );
        assert_eq!(tree_view.read_slot(ValueSlotId(1)), Ok(SlotValue::Unavailable));
        assert_eq!(
            tree_view.read_slot(ValueSlotId(2)),
            Ok(SlotValue::UnsupportedRepresentation)
        );
        assert_eq!(
            tree_view.read_slot(ValueSlotId(3)),
            Err(SlotError::InvalidSlot(ValueSlotId(3)))
        );

        let mut store = IndexedValueStore::with_capacity(1);
        store
            .write(ValueSlotId(0), CompactScalar::Unsigned(7))
            .unwrap();

        assert_eq!(
            read_dispatch_int_key(&tree_view, ValueSlotId(0)),
            read_dispatch_int_key(&store, ValueSlotId(0))
        );
        assert_eq!(read_dispatch_int_key(&tree_view, ValueSlotId(0)), Ok(Some(7)));

        // Axis/navigation errors preserve Err(SlotError::LookupError) instead of Unavailable.
        let bad_parent = InfosetPath::parse("parent::wrongRoot/tag");
        let past_root = InfosetPath::parse("../../tag");
        let err_bindings = [
            SlotBinding {
                path: &bad_parent,
                current_path: &cur,
                namespaces: &ns,
                policy: UnqualifiedPathStepPolicy::NoNamespace,
            },
            SlotBinding {
                path: &past_root,
                current_path: &cur,
                namespaces: &ns,
                policy: UnqualifiedPathStepPolicy::NoNamespace,
            },
        ];
        let err_view = InfosetBuilderView::with_bindings(&builder, &err_bindings, 1, 8);
        assert_eq!(err_view.read_slot(ValueSlotId(0)), Err(SlotError::LookupError));
        assert_eq!(err_view.read_slot(ValueSlotId(1)), Err(SlotError::LookupError));
    }
}
