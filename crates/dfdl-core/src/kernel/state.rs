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

use crate::infoset::{DfdlValue, ElementState, InfosetBuilder};
use crate::types::{InfosetPath, UnqualifiedPathStepPolicy};

/// Compiler-assigned dense index identifying a retained value slot in a runtime store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ValueSlotId(pub u32);

/// Typed invariant or capacity error surfaced by [`SemanticValueView`] and [`IndexedValueStore`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotError {
    /// Referenced [`ValueSlotId`] is out of bounds for the active slot binding table.
    InvalidSlot(ValueSlotId),
    /// Bounded speculative undo journal exhausted its preallocated capacity.
    JournalExhausted,
    /// Transaction checkpoint token was stale or mismatched active nesting depth.
    InvalidCheckpoint,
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

/// Opaque transaction token capturing undo-log watermark, nesting depth, and cursor state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SemanticCheckpoint {
    undo_watermark: usize,
    transaction_depth: usize,
    occurs_index: usize,
    bit_pos: usize,
}

/// Narrow read-only view over live semantic execution state independent of output trees.
pub trait SemanticValueView {
    /// Reads `slot`, distinguishing invalid slot identifiers, unavailable values, and
    /// unsupported scalar representations.
    ///
    /// # Errors
    /// Returns [`SlotError::InvalidSlot`] if `slot` is outside the view's binding range.
    fn read_slot(&self, slot: ValueSlotId) -> Result<SlotValue, SlotError>;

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
/// Propagates [`SlotError`] when `slot` is invalid in `view`.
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

/// Preallocated, zero-reallocation indexed slot store with bounded, checked undo-log rollback.
#[derive(Debug, Clone)]
pub struct IndexedValueStore {
    slots: Vec<CompactScalar>,
    undo_log: Vec<(ValueSlotId, CompactScalar)>,
    max_undo_entries: usize,
    undo_depth: usize,
    occurs_index: usize,
    bit_pos: usize,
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
            slots: vec![CompactScalar::Unset; slot_count],
            undo_log: Vec::with_capacity(max_undo_entries),
            max_undo_entries,
            undo_depth: 0,
            occurs_index: 1,
            bit_pos: 0,
        }
    }

    /// Resets all slots, cursor state, and undo frames between messages without freeing capacity.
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

    /// Writes `value` into `slot`, recording a bounded undo entry when inside a transaction.
    ///
    /// # Errors
    /// Returns [`SlotError::InvalidSlot`] if `slot` is out of range, or
    /// [`SlotError::JournalExhausted`] if a speculative write would exceed `max_undo_entries`.
    #[inline]
    pub fn write(&mut self, slot: ValueSlotId, value: CompactScalar) -> Result<(), SlotError> {
        let Some(entry) = self.slots.get_mut(slot.0 as usize) else {
            return Err(SlotError::InvalidSlot(slot));
        };
        if self.undo_depth > 0 {
            if self.undo_log.len() >= self.max_undo_entries {
                return Err(SlotError::JournalExhausted);
            }
            self.undo_log.push((slot, *entry));
        }
        *entry = value;
        Ok(())
    }

    /// Begins a speculative transaction frame and captures slots, `occurs_index`, and `bit_pos`.
    #[inline]
    #[must_use]
    pub fn checkpoint(&mut self) -> SemanticCheckpoint {
        self.undo_depth = self.undo_depth.saturating_add(1);
        SemanticCheckpoint {
            undo_watermark: self.undo_log.len(),
            transaction_depth: self.undo_depth,
            occurs_index: self.occurs_index,
            bit_pos: self.bit_pos,
        }
    }

    /// Commits a speculative transaction frame matching the innermost checkpoint `cp`.
    ///
    /// # Errors
    /// Returns [`SlotError::InvalidCheckpoint`] if `cp` does not match the active depth.
    #[inline]
    pub fn commit(&mut self, cp: SemanticCheckpoint) -> Result<(), SlotError> {
        if self.undo_depth == 0 || cp.transaction_depth != self.undo_depth {
            return Err(SlotError::InvalidCheckpoint);
        }
        self.undo_depth = self.undo_depth.saturating_sub(1);
        if self.undo_depth == 0 {
            self.undo_log.clear();
        }
        Ok(())
    }

    /// Rolls back all slot writes, `occurs_index`, and `bit_pos` recorded after `cp`.
    ///
    /// # Errors
    /// Returns [`SlotError::InvalidCheckpoint`] if `cp` is stale, out of order, or corrupt.
    #[inline]
    pub fn rollback(&mut self, cp: SemanticCheckpoint) -> Result<(), SlotError> {
        if self.undo_depth == 0
            || cp.transaction_depth != self.undo_depth
            || cp.undo_watermark > self.undo_log.len()
        {
            return Err(SlotError::InvalidCheckpoint);
        }
        while self.undo_log.len() > cp.undo_watermark {
            if let Some((slot, prev)) = self.undo_log.pop() {
                if let Some(entry) = self.slots.get_mut(slot.0 as usize) {
                    *entry = prev;
                }
            }
        }
        self.occurs_index = cp.occurs_index;
        self.bit_pos = cp.bit_pos;
        self.undo_depth = self.undo_depth.saturating_sub(1);
        Ok(())
    }
}

impl SemanticValueView for IndexedValueStore {
    #[inline]
    fn read_slot(&self, slot: ValueSlotId) -> Result<SlotValue, SlotError> {
        let Some(&scalar) = self.slots.get(slot.0 as usize) else {
            return Err(SlotError::InvalidSlot(slot));
        };
        if scalar == CompactScalar::Unset {
            Ok(SlotValue::Unavailable)
        } else {
            Ok(SlotValue::Value(scalar))
        }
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

        if !binding.path.is_absolute() {
            let mut depth = binding.current_path.steps().len();
            for step in binding.path.steps() {
                if step.is_parent() {
                    if depth <= 1 {
                        return Ok(SlotValue::Unavailable);
                    }
                    depth = depth.saturating_sub(1);
                } else if !step.is_self() {
                    depth = depth.saturating_add(1);
                }
            }
        }

        let norm = binding.path.normalized_against(binding.current_path);
        let found = match self.builder.find_element_with_policy_checked(
            &norm,
            self.occurs_index,
            false,
            binding.policy,
            binding.namespaces,
        ) {
            Ok(Some(el)) => el,
            Ok(None) | Err(_) => return Ok(SlotValue::Unavailable),
        };

        match &found.state {
            ElementState::Value(dv) => Ok(dfdl_value_to_slot_value(dv)),
            ElementState::Empty | ElementState::Nil | ElementState::NoValue | ElementState::Absent => {
                Ok(SlotValue::Unavailable)
            }
        }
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

        // Stale checkpoint must be rejected.
        assert_eq!(store.commit(cp_outer), Err(SlotError::InvalidCheckpoint));
        assert_eq!(store.rollback(cp_outer), Err(SlotError::InvalidCheckpoint));

        // Exhausting bounded undo journal returns JournalExhausted instead of reallocating.
        let cp_bound = store.checkpoint();
        let log_cap = store.undo_log.capacity();
        for _ in 0..4 {
            store.write(ValueSlotId(2), CompactScalar::Unsigned(1)).unwrap();
        }
        assert_eq!(
            store.write(ValueSlotId(2), CompactScalar::Unsigned(2)),
            Err(SlotError::JournalExhausted)
        );
        assert_eq!(store.undo_log.capacity(), log_cap);
        store.rollback(cp_bound).unwrap();

        let slots_cap = store.slots.capacity();
        store.reset();
        assert_eq!(store.slots.capacity(), slots_cap);
        assert_eq!(store.occurs_index(), 1);
        assert_eq!(store.current_bit_pos(), 0);
        assert_eq!(store.read_slot(ValueSlotId(0)), Ok(SlotValue::Unavailable));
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
    }
}
