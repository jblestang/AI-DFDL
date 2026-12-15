//! Runtime semantic value-state abstractions decoupling live semantic execution state
//! from output tree materialization (`InfosetBuilder` / `InfosetDocument`).
//!
//! Used by streaming validation and indexed execution plans so schemas can retain only the
//! compact scalar values needed for downstream structural decisions (such as `choiceDispatchKey`
//! tags) while still adapting cleanly to the general tree-backed parser (`InfosetBuilderView`).

extern crate alloc;
use alloc::vec;
use alloc::vec::Vec;

use crate::infoset::InfosetBuilder;

/// Compiler-assigned dense index identifying a retained value slot in a runtime store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ValueSlotId(pub u32);

/// Scoped runtime occurrence identifier within a single message execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OccurrenceId(pub u32);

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

/// Narrow read-only view over live semantic execution state independent of output trees.
pub trait SemanticValueView {
    /// Reads the compact scalar stored in `slot`, or [`CompactScalar::Unset`] if out of range.
    fn read_slot(&self, slot: ValueSlotId) -> CompactScalar;

    /// Returns the active 1-based `dfdl:occursIndex()` context.
    fn occurs_index(&self) -> usize;

    /// Returns the active 0-based bitstream bit position.
    fn current_bit_pos(&self) -> usize;
}

/// Preallocated, zero-steady-state-allocation indexed slot store with scoped undo-log rollback.
#[derive(Debug, Clone)]
pub struct IndexedValueStore {
    slots: Vec<CompactScalar>,
    undo_log: Vec<(ValueSlotId, CompactScalar)>,
    undo_depth: usize,
    occurs_index: usize,
    bit_pos: usize,
}

impl IndexedValueStore {
    /// Allocates fixed capacity for `slot_count` semantic slots upfront.
    #[must_use]
    pub fn with_capacity(slot_count: usize) -> Self {
        Self {
            slots: vec![CompactScalar::Unset; slot_count],
            undo_log: Vec::with_capacity(slot_count.min(32)),
            undo_depth: 0,
            occurs_index: 1,
            bit_pos: 0,
        }
    }

    /// Resets all slots and undo frames between messages without releasing buffer capacity.
    #[inline]
    pub fn reset(&mut self) {
        self.slots.fill(CompactScalar::Unset);
        self.undo_log.clear();
        self.undo_depth = 0;
        self.occurs_index = 1;
        self.bit_pos = 0;
    }

    /// Returns the allocated number of value slots.
    #[inline]
    #[must_use]
    pub fn slot_count(&self) -> usize {
        self.slots.len()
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

    /// Writes `value` into `slot`, recording the prior value when inside a speculative checkpoint.
    #[inline]
    pub fn write(&mut self, slot: ValueSlotId, value: CompactScalar) {
        let Some(entry) = self.slots.get_mut(slot.0 as usize) else {
            return;
        };
        if self.undo_depth > 0 {
            self.undo_log.push((slot, *entry));
        }
        *entry = value;
    }

    /// Begins a speculative transaction frame and returns an opaque undo-log watermark.
    #[inline]
    pub fn checkpoint(&mut self) -> usize {
        self.undo_depth = self.undo_depth.saturating_add(1);
        self.undo_log.len()
    }

    /// Commits a speculative transaction frame down to `cp`.
    #[inline]
    pub fn commit(&mut self, cp: usize) {
        self.undo_depth = self.undo_depth.saturating_sub(1);
        if self.undo_depth == 0 {
            self.undo_log.clear();
        } else {
            let _ = cp;
        }
    }

    /// Rolls back all slot writes recorded after `cp` in reverse chronological order.
    #[inline]
    pub fn rollback(&mut self, cp: usize) {
        while self.undo_log.len() > cp {
            if let Some((slot, prev)) = self.undo_log.pop() {
                if let Some(entry) = self.slots.get_mut(slot.0 as usize) {
                    *entry = prev;
                }
            }
        }
        self.undo_depth = self.undo_depth.saturating_sub(1);
    }
}

impl SemanticValueView for IndexedValueStore {
    #[inline]
    fn read_slot(&self, slot: ValueSlotId) -> CompactScalar {
        self.slots
            .get(slot.0 as usize)
            .copied()
            .unwrap_or(CompactScalar::Unset)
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

/// Narrow bridge exposing an active tree [`InfosetBuilder`] alongside [`SemanticValueView`].
pub struct InfosetBuilderView<'a> {
    builder: &'a InfosetBuilder,
    occurs_index: usize,
    bit_pos: usize,
}

impl<'a> InfosetBuilderView<'a> {
    /// Wraps `builder` at the given occurrence index and bit offset.
    #[inline]
    #[must_use]
    pub const fn new(builder: &'a InfosetBuilder, occurs_index: usize, bit_pos: usize) -> Self {
        Self {
            builder,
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
    #[inline]
    fn read_slot(&self, _slot: ValueSlotId) -> CompactScalar {
        CompactScalar::Unset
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_indexed_value_store_nested_transactions_and_reset() {
        let mut store = IndexedValueStore::with_capacity(4);
        assert_eq!(store.slot_count(), 4);
        assert_eq!(store.read_slot(ValueSlotId(0)), CompactScalar::Unset);

        store.write(ValueSlotId(0), CompactScalar::Unsigned(42));
        store.set_occurs_index(2);
        store.set_bit_pos(32);
        assert_eq!(store.read_slot(ValueSlotId(0)).as_i128(), Some(42));
        assert_eq!(store.occurs_index(), 2);
        assert_eq!(store.current_bit_pos(), 32);

        let cp_outer = store.checkpoint();
        store.write(ValueSlotId(0), CompactScalar::Signed(-7));
        store.write(ValueSlotId(1), CompactScalar::Bool(true));

        let cp_inner = store.checkpoint();
        store.write(ValueSlotId(1), CompactScalar::Bool(false));
        store.write(ValueSlotId(2), CompactScalar::Float64(1.5));
        assert_eq!(store.read_slot(ValueSlotId(2)), CompactScalar::Float64(1.5));

        store.rollback(cp_inner);
        assert_eq!(store.read_slot(ValueSlotId(1)), CompactScalar::Bool(true));
        assert_eq!(store.read_slot(ValueSlotId(2)), CompactScalar::Unset);

        store.rollback(cp_outer);
        assert_eq!(store.read_slot(ValueSlotId(0)), CompactScalar::Unsigned(42));
        assert_eq!(store.read_slot(ValueSlotId(1)), CompactScalar::Unset);

        let cp_commit = store.checkpoint();
        store.write(ValueSlotId(3), CompactScalar::ByteRange { start: 10, len: 4 });
        store.commit(cp_commit);
        assert_eq!(
            store.read_slot(ValueSlotId(3)),
            CompactScalar::ByteRange { start: 10, len: 4 }
        );

        let cap_before = store.slots.capacity();
        store.reset();
        assert_eq!(store.slots.capacity(), cap_before);
        assert_eq!(store.read_slot(ValueSlotId(0)), CompactScalar::Unset);
        assert_eq!(store.read_slot(ValueSlotId(3)), CompactScalar::Unset);
        assert_eq!(store.occurs_index(), 1);
        assert_eq!(store.current_bit_pos(), 0);
    }
}
