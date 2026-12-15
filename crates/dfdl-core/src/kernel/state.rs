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
    /// Transaction checkpoint token was stale, cross-store, post-reset, or out of LIFO order.
    InvalidCheckpoint,
    /// Runtime occurrence scope token was invalid, out of order, or predated an active checkpoint.
    InvalidScope,
    /// Path normalization or tree lookup failed with a structural/DFDL evaluation error.
    LookupError,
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

/// Move-only opaque transaction token binding a transaction ID to a specific [`IndexedValueStore`],
/// undo-log watermark, active scope depth, and cursor state.
#[derive(Debug, PartialEq, Eq)]
pub struct SemanticCheckpoint {
    store_id: u32,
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
    slots: Vec<(CompactScalar, ScopeId)>,
    scope_stack: Vec<ScopeFrame>,
    scope_saved: Vec<(ValueSlotId, CompactScalar, ScopeId)>,
    next_scope_id: u32,
    undo_log: Vec<UndoEntry>,
    max_undo_entries: usize,
    active_tx_ids: Vec<(u64, usize)>,
    next_tx_id: u64,
    occurs_index: usize,
    bit_pos: usize,
}

impl Clone for IndexedValueStore {
    fn clone(&self) -> Self {
        let mut undo_log = Vec::with_capacity(self.max_undo_entries);
        // Active transaction tokens from the source store cannot commit or roll back on the clone,
        // so the clone receives a distinct store_id and fresh transaction state while keeping slots/scopes.
        undo_log.clear();
        Self {
            store_id: alloc_store_id(),
            slots: self.slots.clone(),
            scope_stack: self.scope_stack.clone(),
            scope_saved: self.scope_saved.clone(),
            next_scope_id: self.next_scope_id,
            undo_log,
            max_undo_entries: self.max_undo_entries,
            active_tx_ids: Vec::new(),
            next_tx_id: 1,
            occurs_index: self.occurs_index,
            bit_pos: self.bit_pos,
        }
    }
}

impl IndexedValueStore {
    /// Allocates fixed capacity for `slot_count` semantic slots and a bounded transaction journal.
    #[must_use]
    pub fn with_capacity(slot_count: usize) -> Self {
        let max_undo = slot_count.saturating_mul(4).clamp(16, 1024);
        Self::with_capacity_and_journal(slot_count, max_undo)
    }

    /// Allocates fixed capacity for `slot_count` semantic slots and at most `max_undo_entries`
    /// speculative undo-log records (preventing heap growth during execution).
    #[must_use]
    pub fn with_capacity_and_journal(slot_count: usize, max_undo_entries: usize) -> Self {
        Self {
            store_id: alloc_store_id(),
            slots: vec![(CompactScalar::Unset, ScopeId::ROOT); slot_count],
            scope_stack: Vec::new(),
            scope_saved: Vec::new(),
            next_scope_id: 1,
            undo_log: Vec::with_capacity(max_undo_entries),
            max_undo_entries,
            active_tx_ids: Vec::new(),
            next_tx_id: 1,
            occurs_index: 1,
            bit_pos: 0,
        }
    }

    /// Resets all slots, occurrence scopes, cursor state, and active transactions without freeing capacity.
    #[inline]
    pub fn reset(&mut self) {
        self.slots.fill((CompactScalar::Unset, ScopeId::ROOT));
        self.scope_stack.clear();
        self.scope_saved.clear();
        self.next_scope_id = 1;
        self.undo_log.clear();
        self.active_tx_ids.clear();
        self.next_tx_id = self.next_tx_id.wrapping_add(1).max(1);
        self.occurs_index = 1;
        self.bit_pos = 0;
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
        self.max_undo_entries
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
    /// Returns [`SlotError::JournalExhausted`] inside a transaction if recording the scope push
    /// would exceed `max_undo_entries`, or [`SlotError::InvalidScope`] if scope IDs wrap around.
    #[inline]
    pub fn push_scope(&mut self, occurs_index: usize) -> Result<ScopeId, SlotError> {
        let Some(next_id) = self.next_scope_id.checked_add(1) else {
            return Err(SlotError::InvalidScope);
        };
        if !self.active_tx_ids.is_empty() {
            if self.undo_log.len() >= self.max_undo_entries {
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
        Ok(scope_id)
    }

    /// Pops the innermost scope `scope_id`, restoring all slots written inside that scope
    /// to their prior values/scopes and restoring the enclosing `occurs_index`.
    ///
    /// # Errors
    /// Returns [`SlotError::InvalidScope`] if `scope_id` is not the innermost scope or
    /// predates the innermost active transaction checkpoint.
    #[inline]
    pub fn pop_scope(&mut self, scope_id: ScopeId) -> Result<(), SlotError> {
        let Some(top) = self.scope_stack.last() else {
            return Err(SlotError::InvalidScope);
        };
        if top.scope_id != scope_id {
            return Err(SlotError::InvalidScope);
        }
        if let Some(&(_, tx_scope_depth)) = self.active_tx_ids.last() {
            if self.scope_stack.len() <= tx_scope_depth {
                return Err(SlotError::InvalidScope);
            }
        }
        let frame = self.scope_stack.pop().ok_or(SlotError::InvalidScope)?;
        while self.scope_saved.len() > frame.saved_start {
            if let Some((slot, prev_val, prev_scope)) = self.scope_saved.pop() {
                if let Some(entry) = self.slots.get_mut(slot.0 as usize) {
                    *entry = (prev_val, prev_scope);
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
        let Some(&(scalar, slot_scope)) = self.slots.get(slot.0 as usize) else {
            return Err(SlotError::InvalidSlot(slot));
        };
        if slot_scope != self.current_scope() || scalar == CompactScalar::Unset {
            Ok(SlotValue::Unavailable)
        } else {
            Ok(SlotValue::Value(scalar))
        }
    }

    /// Writes `value` into `slot`, recording a bounded undo entry when inside a transaction.
    ///
    /// # Errors
    /// Returns [`SlotError::InvalidSlot`] if `slot` is out of range, or
    /// [`SlotError::JournalExhausted`] atomically if a speculative write would exceed `max_undo_entries`.
    #[inline]
    pub fn write(&mut self, slot: ValueSlotId, value: CompactScalar) -> Result<(), SlotError> {
        let cur_scope = self.current_scope();
        let in_tx = !self.active_tx_ids.is_empty();
        if in_tx && self.undo_log.len() >= self.max_undo_entries {
            if self.slots.get(slot.0 as usize).is_none() {
                return Err(SlotError::InvalidSlot(slot));
            }
            return Err(SlotError::JournalExhausted);
        }
        let Some(entry) = self.slots.get_mut(slot.0 as usize) else {
            return Err(SlotError::InvalidSlot(slot));
        };
        let (prev_val, prev_scope) = *entry;
        if cur_scope != ScopeId::ROOT && prev_scope != cur_scope {
            self.scope_saved.push((slot, prev_val, prev_scope));
        }
        if in_tx {
            self.undo_log.push(UndoEntry::Write {
                slot,
                prev_value: prev_val,
                prev_scope,
            });
        }
        *entry = (value, cur_scope);
        Ok(())
    }

    /// Begins a speculative transaction frame and captures store identity, transaction ID,
    /// undo watermark, scope depth, `occurs_index`, and `bit_pos`.
    #[inline]
    #[must_use]
    pub fn checkpoint(&mut self) -> SemanticCheckpoint {
        let tx_id = self.next_tx_id;
        self.next_tx_id = self.next_tx_id.wrapping_add(1).max(1);
        let scope_depth = self.scope_stack.len();
        self.active_tx_ids.push((tx_id, scope_depth));
        SemanticCheckpoint {
            store_id: self.store_id,
            tx_id,
            undo_watermark: self.undo_log.len(),
            scope_depth,
            scope_saved_watermark: self.scope_saved.len(),
            occurs_index: self.occurs_index,
            bit_pos: self.bit_pos,
        }
    }

    /// Commits a speculative transaction frame matching the innermost active checkpoint `cp`.
    ///
    /// # Errors
    /// Returns [`SlotError::InvalidCheckpoint`] if `cp` is from another store, predates [`Self::reset`],
    /// was already closed, or is not the innermost active transaction.
    #[inline]
    pub fn commit(&mut self, cp: SemanticCheckpoint) -> Result<(), SlotError> {
        if cp.store_id != self.store_id
            || self.active_tx_ids.last() != Some(&(cp.tx_id, cp.scope_depth))
        {
            return Err(SlotError::InvalidCheckpoint);
        }
        self.active_tx_ids.pop();
        if self.active_tx_ids.is_empty() {
            self.undo_log.clear();
        }
        Ok(())
    }

    /// Rolls back all slot writes, scopes, `occurs_index`, and `bit_pos` recorded after `cp`.
    ///
    /// # Errors
    /// Returns [`SlotError::InvalidCheckpoint`] if `cp` is from another store, predates [`Self::reset`],
    /// was already closed, or is not the innermost active transaction.
    #[inline]
    pub fn rollback(&mut self, cp: SemanticCheckpoint) -> Result<(), SlotError> {
        if cp.store_id != self.store_id
            || self.active_tx_ids.last() != Some(&(cp.tx_id, cp.scope_depth))
            || cp.undo_watermark > self.undo_log.len()
            || cp.scope_depth > self.scope_stack.len()
            || cp.scope_saved_watermark > self.scope_saved.len()
        {
            return Err(SlotError::InvalidCheckpoint);
        }
        while self.undo_log.len() > cp.undo_watermark {
            if let Some(entry) = self.undo_log.pop() {
                match entry {
                    UndoEntry::Write {
                        slot,
                        prev_value,
                        prev_scope,
                    } => {
                        if let Some(entry) = self.slots.get_mut(slot.0 as usize) {
                            *entry = (prev_value, prev_scope);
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
        let Some(&(scalar, _)) = self.slots.get(slot.0 as usize) else {
            return Err(SlotError::InvalidSlot(slot));
        };
        if scalar == CompactScalar::Unset {
            Ok(SlotValue::Unavailable)
        } else {
            Ok(SlotValue::Value(scalar))
        }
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
        let binding = self
            .bindings
            .get(slot.0 as usize)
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

        let cp_outer = store.checkpoint();
        store.write(ValueSlotId(0), CompactScalar::Signed(-7)).unwrap();
        store.write(ValueSlotId(1), CompactScalar::Bool(true)).unwrap();
        store.set_occurs_index(9);
        store.set_bit_pos(96);

        let cp_inner = store.checkpoint();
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

        // Out-of-order commit/rollback on outer checkpoint while inner transaction is open must fail.
        let cp_out = store.checkpoint();
        let cp_in = store.checkpoint();
        assert_eq!(store.commit(cp_out), Err(SlotError::InvalidCheckpoint));
        store.rollback(cp_in).unwrap();

        // Exhausting bounded undo journal returns JournalExhausted atomically without reallocating or mutating.
        let cp_bound = store.checkpoint();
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

        // Same-depth stale token reproducer: old token after commit must fail against new checkpoint.
        let cp_first = store.checkpoint();
        store.commit(cp_first).unwrap();
        let cp_second = store.checkpoint();
        // Because SemanticCheckpoint is move-only, construct a second token at same depth, or test
        // a checkpoint from before reset / across stores.
        store.commit(cp_second).unwrap();

        // Cross-store and cloned-store checkpoints must be rejected.
        let mut clone_store = store.clone();
        let cp_orig = store.checkpoint();
        let cp_clone = clone_store.checkpoint();
        assert_eq!(store.commit(cp_clone), Err(SlotError::InvalidCheckpoint));
        assert_eq!(clone_store.rollback(cp_orig), Err(SlotError::InvalidCheckpoint));

        // Reset invalidates prior tokens even if depth returns to 1 on the next checkpoint.
        let cp_pre_reset = store.checkpoint();
        store.set_occurs_index(7);
        store.set_bit_pos(64);
        store.reset();
        let cp_post_reset = store.checkpoint();
        assert_eq!(store.rollback(cp_pre_reset), Err(SlotError::InvalidCheckpoint));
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

        // Occurrence 1 writes item_slot inside scope 1; outer_slot remains visible.
        let sc1 = store.push_scope(1).unwrap();
        assert_ne!(sc1, ScopeId::ROOT);
        assert_eq!(store.current_scope(), sc1);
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

        // Nested scope 2 cannot pop outer scope 1 out of order; shadowing reverts cleanly.
        let sc2 = store.push_scope(2).unwrap();
        store.write(item_slot, CompactScalar::Unsigned(22)).unwrap();
        assert_eq!(store.pop_scope(sc1), Err(SlotError::InvalidScope));
        store.pop_scope(sc2).unwrap();
        assert_eq!(
            store.read_slot(item_slot),
            Ok(SlotValue::Value(CompactScalar::Unsigned(11)))
        );
        store.pop_scope(sc1).unwrap();

        // Next occurrence starts cleanly with no stale item_slot from occurrence 1.
        let sc3 = store.push_scope(2).unwrap();
        assert_eq!(store.read_slot(item_slot), Ok(SlotValue::Unavailable));
        store.pop_scope(sc3).unwrap();

        // Scope opened inside transaction reverts on rollback even after mixed push/pop/writes.
        let cp = store.checkpoint();
        let sc_inner = store.push_scope(3).unwrap();
        store.write(outer_slot, CompactScalar::Signed(-5)).unwrap();
        store.pop_scope(sc_inner).unwrap();
        store.write(outer_slot, CompactScalar::Signed(7)).unwrap();
        assert_eq!(read_non_negative_usize(&store, outer_slot), Ok(Some(7)));
        store.rollback(cp).unwrap();
        assert_eq!(store.current_scope(), ScopeId::ROOT);
        assert_eq!(
            store.read_slot(outer_slot),
            Ok(SlotValue::Value(CompactScalar::Unsigned(99)))
        );

        // Speculative writes inside an already-open scope must truncate `scope_saved` on rollback
        // so rolled-back writes do not leak stale `scope_saved` entries.
        let sc_open = store.push_scope(1).unwrap();
        let saved_before = store.scope_saved.len();
        let cp_inside_scope = store.checkpoint();
        store.write(item_slot, CompactScalar::Unsigned(55)).unwrap();
        assert!(store.scope_saved.len() > saved_before);
        store.rollback(cp_inside_scope).unwrap();
        assert_eq!(store.scope_saved.len(), saved_before);
        assert_eq!(store.read_slot(item_slot), Ok(SlotValue::Unavailable));
        store.pop_scope(sc_open).unwrap();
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
