//! Runtime semantic value-state abstractions decoupling live semantic execution state
//! from output tree materialization (`InfosetBuilder` / `InfosetDocument`).
//!
//! # Architecture Role
//!
//! During DFDL schema compilation and execution, expressions such as `dfdl:choiceDispatchKey`,
//! `dfdl:occursCount`, discriminators, and length expressions often depend only on scalar values
//! already parsed earlier in the input stream. Both `IndexedValueStore` (preallocated slot
//! storage with bounded undo-log rollback for fast streaming validation) and `InfosetBuilderView`
//! (a read-only tree-backed adapter for the general infoset parser) implement `SemanticValueView`.
//! Shared expression helpers such as `read_dispatch_int_key` and `read_non_negative_usize`
//! therefore execute identically across streaming validation and full infoset construction.
//!
//! # Key Invariants
//!
//! - **Zero heap reallocation (`RT-02`)**: `IndexedValueStore` preallocates all internal vectors
//!   from `StoreLimits` at construction time; mutations check capacity before writing so errors
//!   (`JournalExhausted`, `ScopeDepthExhausted`, `ScopeSavedExhausted`, `TxDepthExhausted`) leave
//!   state untouched without growing heap buffers.
//! - **Capability-token isolation (`RT-01`, `RT-05`)**: `ScopeToken` and `SemanticCheckpoint` are
//!   move-only tokens stamped with `(store_id, generation)` to reject stale post-reset tokens,
//!   cross-store tokens, and out-of-order (non-LIFO) pops, commits, or rollbacks.
//! - **Occurrence scope isolation (`RT-03`)**: `push_scope` / `pop_scope` isolate repeated array
//!   or group occurrences via `scope_saved`, preventing stale reads from an earlier occurrence
//!   while retaining `occursIndex` provenance in `BoundSlotReading`.
//! - **Speculative backtracking**: `checkpoint`, `commit`, and `rollback` manage nested DFDL
//!   Points of Uncertainty by journaling slot writes and scope pushes in a bounded undo log.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) — DFDL Infoset
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) — Points of Uncertainty
//! - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) — Choice Dispatch Key
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) — Arrays and Optional Elements
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) — DFDL Expression Language
//! - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) — DFDL Path Expressions

extern crate alloc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::infoset::{
    ArenaElementState, ArenaValue, DfdlValue, ElementState, InfosetArena, InfosetArenaQueryExt,
    InfosetBuilder, InfosetBuilderQueryExt,
};
use crate::types::{InfosetPath, UnqualifiedPathStepPolicy};

/// Monotonic process-wide counter used to assign distinct non-zero `store_id` tags
/// to every `IndexedValueStore` instance and clone.
static NEXT_STORE_ID: AtomicU32 = AtomicU32::new(1);

/// Allocates a unique non-zero `store_id` for a newly created or cloned `IndexedValueStore`.
///
/// # Returns
/// A non-zero `u32` store identifier; wraps past `0` if the 32-bit counter overflows.
#[inline]
fn alloc_store_id() -> u32 {
    loop {
        // Relaxed ordering suffices because uniqueness, not cross-thread happens-before, is required.
        let id = NEXT_STORE_ID.fetch_add(1, Ordering::Relaxed);
        // Reserve `0` as an uninitialized/sentinel value so valid store IDs are always non-zero.
        if id != 0 {
            return id;
        }
    }
}

/// Compiler-assigned 0-based dense index identifying a retained value slot in a runtime store.
///
/// In `IndexedValueStore`, `ValueSlotId(i)` indexes directly into the preallocated `slots` vector.
/// In `InfosetBuilderView`, it indexes into the slice of `SlotBinding` path descriptors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ValueSlotId(pub u32);

/// Runtime lexical or occurrence scope identifier isolating repeated occurrences of slots.
///
/// `ScopeId::ROOT` (`0`) represents the document root scope; each `push_scope` call allocates
/// a monotonically increasing non-zero `ScopeId` within the store's active generation.
///
/// # Normative References
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) — Arrays and Optional Elements
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ScopeId(pub u32);

impl ScopeId {
    /// Document root scope active outside pushed occurrence/group scopes.
    ///
    /// Slots written while `current_scope() == ScopeId::ROOT` persist across occurrence scope
    /// pushes/pops until overwritten or cleared by transaction rollback or `IndexedValueStore::reset`.
    pub const ROOT: Self = Self(0);
}

/// Typed invariant, scope, or capacity error surfaced by `SemanticValueView` and `IndexedValueStore`.
///
/// All mutating operations on `IndexedValueStore` check these conditions before modifying state,
/// guaranteeing atomic failure semantics with zero heap reallocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotError {
    /// Referenced `ValueSlotId` is out of bounds for the active slot table or binding slice.
    InvalidSlot(ValueSlotId),
    /// Bounded speculative undo journal exhausted `max_undo_entries` during a write or scope push.
    JournalExhausted,
    /// Bounded runtime scope stack reached `max_scope_depth`.
    ScopeDepthExhausted,
    /// Bounded scope-save buffer reached `max_scope_saved` when saving a prior outer-scope value.
    ScopeSavedExhausted,
    /// Bounded nested speculative transaction stack reached `max_tx_depth`.
    TxDepthExhausted,
    /// Transaction checkpoint token was stale, cross-store, post-reset, or out of LIFO order.
    InvalidCheckpoint,
    /// Runtime occurrence scope token was invalid, out of order, exhausted `u32` IDs, or predated an active checkpoint.
    InvalidScope,
    /// Path normalization or tree lookup in `InfosetBuilderView` failed with a structural/DFDL evaluation error.
    LookupError,
}

/// Hard preallocated capacity limits governing an `IndexedValueStore` (`RT-02`).
///
/// Every internal vector in `IndexedValueStore` is allocated once with these exact capacities
/// so execution-time operations never trigger heap reallocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreLimits {
    /// Fixed number of allocated value slots (0-based indices `0..slot_count`).
    pub slot_count: usize,
    /// Maximum speculative undo-log records permitted before raising `SlotError::JournalExhausted`.
    pub max_undo_entries: usize,
    /// Maximum nested runtime scope depth permitted before raising `SlotError::ScopeDepthExhausted`.
    pub max_scope_depth: usize,
    /// Maximum saved-slot records across active scopes before raising `SlotError::ScopeSavedExhausted`.
    pub max_scope_saved: usize,
    /// Maximum nested speculative transactions permitted before raising `SlotError::TxDepthExhausted`.
    pub max_tx_depth: usize,
}

impl StoreLimits {
    /// Computes balanced default preallocated limits for `slot_count` semantic slots.
    ///
    /// # Arguments
    /// - `slot_count`: Number of distinct semantic slots required by the compiled plan.
    ///
    /// # Returns
    /// A `StoreLimits` configuration with `max_undo_entries` and `max_scope_saved` scaled
    /// to `slot_count * 4` clamped to `[16..=1024]`, and fixed nesting depths of `64` for
    /// both occurrence scopes and speculative transactions.
    #[inline]
    #[must_use]
    pub fn for_slots(slot_count: usize) -> Self {
        // Scale undo and scope-save budgets linearly with slot count while bounding memory usage.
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

/// Controls scope visibility when reading a semantic slot through `SemanticValueView::read_slot_scoped`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotScopeFilter {
    /// Return the currently visible value regardless of which enclosing scope bound it.
    AnyActive,
    /// Return `SlotValue::Unavailable` unless the slot was bound in `SemanticValueView::current_scope`.
    CurrentScopeOnly,
}

/// Slot reading paired with its binding `ScopeId` and 1-based `occursIndex` provenance (`RT-03`, `RT-06`).
///
/// # Normative References
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) — `dfdl:occursIndex()`
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoundSlotReading {
    /// Value outcome for the slot (`Unavailable`, `UnsupportedRepresentation`, or `Value`).
    pub value: SlotValue,
    /// Runtime occurrence scope identifier in which the current value was bound.
    pub scope: ScopeId,
    /// 1-based `dfdl:occursIndex()` context active when the value was bound.
    pub occurs_index: usize,
}

/// Move-only runtime scope token binding an open scope to a specific `IndexedValueStore` generation (`RT-01`).
///
/// Because `ScopeToken` does not implement `Clone` or `Copy`, each `push_scope` call produces a
/// linear capability that must be returned to `pop_scope` in strict LIFO order.
#[derive(Debug, PartialEq, Eq)]
pub struct ScopeToken {
    /// Unique identifier of the `IndexedValueStore` that issued this token.
    store_id: u32,
    /// Store reset generation active when this scope was pushed.
    generation: u64,
    /// Unique non-zero `ScopeId` assigned to this scope frame.
    scope_id: ScopeId,
}

impl ScopeToken {
    /// Returns the underlying `ScopeId` carried by this move-only token.
    ///
    /// # Returns
    /// The `ScopeId` assigned when the corresponding scope was pushed.
    #[inline]
    #[must_use]
    pub const fn scope_id(&self) -> ScopeId {
        self.scope_id
    }
}

/// Outcome of reading a semantic value slot through `SemanticValueView`.
///
/// Distinguishes missing/unset runtime values (`Unavailable`) from values whose XML Schema / DFDL
/// representation requires full infoset expression evaluation (`UnsupportedRepresentation`).
///
/// # Normative References
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) — Element Information Items
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SlotValue {
    /// Target element/slot is valid in the plan but has no value in the current execution state.
    Unavailable,
    /// Target element holds a representation not representable as a `CompactScalar`
    /// (such as strings, decimals, or predicate-filtered paths requiring general infoset evaluation).
    UnsupportedRepresentation,
    /// Target element/slot contains a populated `CompactScalar` value.
    Value(CompactScalar),
}

/// Compact, allocation-free scalar value representation stored in indexed runtime slots.
///
/// Covers fixed-width integers, IEEE 754 floats, booleans, and input-buffer byte spans so
/// streaming validation and compiled predicates avoid heap-allocated `DfdlValue` enums.
///
/// # Normative References
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — Built-in Primitive and Derived Datatypes
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CompactScalar {
    /// Slot has not been populated in the current scope (or was reset).
    Unset,
    /// Unsigned integer value up to 64 bits (`xs:unsignedByte` through `xs:unsignedLong`).
    Unsigned(u64),
    /// Signed two's-complement integer value up to 64 bits (`xs:byte` through `xs:long`).
    Signed(i64),
    /// IEEE 754 single-precision 32-bit float (`xs:float`).
    Float32(f32),
    /// IEEE 754 double-precision 64-bit float (`xs:double`).
    Float64(f64),
    /// Logical boolean value (`xs:boolean`).
    Bool(bool),
    /// Byte slice span inside the input buffer (`[start .. start + len)`).
    ByteRange {
        /// 0-based starting byte offset in the active input buffer.
        start: usize,
        /// Byte length of the slice.
        len: usize,
    },
}

impl CompactScalar {
    /// Converts integer or boolean variants into `i128` for uniform range/key comparisons.
    ///
    /// # Returns
    /// `Some(i128)` for `Unsigned`, `Signed`, and `Bool` (`true` -> `1`, `false` -> `0`);
    /// `None` for `Unset`, floating-point variants, and `ByteRange`.
    #[inline]
    #[must_use]
    pub const fn as_i128(&self) -> Option<i128> {
        match *self {
            Self::Unsigned(v) => Some(v as i128),
            Self::Signed(v) => Some(v as i128),
            Self::Bool(b) => Some(if b { 1 } else { 0 }),
            // Floats, byte slices, and unset slots are not losslessly integral.
            Self::Unset | Self::Float32(_) | Self::Float64(_) | Self::ByteRange { .. } => None,
        }
    }

    /// Converts unsigned or non-negative signed/bool scalars into `u64`.
    ///
    /// # Returns
    /// `Some(u64)` for `Unsigned`, non-negative `Signed`, and `Bool` (`true` -> `1`, `false` -> `0`);
    /// `None` for negative `Signed`, `Unset`, floating-point variants, and `ByteRange`.
    #[inline]
    #[must_use]
    pub const fn as_u64(&self) -> Option<u64> {
        match *self {
            Self::Unsigned(v) => Some(v),
            // Reject negative signed values rather than wrapping two's-complement bits.
            Self::Signed(v) if v >= 0 => Some(v as u64),
            Self::Bool(b) => Some(if b { 1 } else { 0 }),
            _ => None,
        }
    }
}

/// Move-only opaque transaction token binding a transaction ID to a specific `IndexedValueStore`
/// generation, undo-log watermark, active scope depth, and cursor state (`RT-01`, `RT-05`).
///
/// Created by `IndexedValueStore::checkpoint` and consumed linearly by either `commit` or `rollback`
/// to bracket a DFDL Point of Uncertainty.
///
/// # Normative References
/// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) — Points of Uncertainty
#[derive(Debug, PartialEq, Eq)]
pub struct SemanticCheckpoint {
    /// Unique identifier of the `IndexedValueStore` that created this checkpoint.
    store_id: u32,
    /// Store reset generation active at checkpoint creation.
    generation: u64,
    /// Unique non-zero transaction identifier within the store.
    tx_id: u64,
    /// Length of `undo_log` at checkpoint entry; rollback replays down to this index.
    undo_watermark: usize,
    /// Number of active frames on `scope_stack` at checkpoint entry.
    scope_depth: usize,
    /// Length of `scope_saved` at checkpoint entry; rollback truncates back to this index.
    scope_saved_watermark: usize,
    /// Active 1-based `occurs_index` captured at checkpoint entry.
    occurs_index: usize,
    /// Active 0-based `bit_pos` captured at checkpoint entry.
    bit_pos: usize,
}

/// Narrow read-only view over live semantic execution state independent of output trees.
///
/// Implemented by both `IndexedValueStore` (slot-array runtime) and `InfosetBuilderView`
/// (infoset-tree adapter) so expression evaluators share a uniform interface.
pub trait SemanticValueView {
    /// Reads `slot`, distinguishing invalid slot identifiers, unavailable values, and
    /// unsupported scalar representations.
    ///
    /// # Arguments
    /// - `slot`: Dense 0-based `ValueSlotId` identifying the target semantic element.
    ///
    /// # Returns
    /// `Ok(SlotValue)` reflecting the current value or availability status.
    ///
    /// # Errors
    /// Returns `SlotError::InvalidSlot` if `slot` is outside the view's binding range, or
    /// `SlotError::LookupError` if tree-backed path resolution raises a DFDL error.
    fn read_slot(&self, slot: ValueSlotId) -> Result<SlotValue, SlotError>;

    /// Reads `slot` filtered according to `filter` (`AnyActive` vs `CurrentScopeOnly`).
    ///
    /// # Arguments
    /// - `slot`: Dense 0-based `ValueSlotId` to read.
    /// - `filter`: Whether values inherited from enclosing scopes are visible (`AnyActive`) or
    ///   masked out (`CurrentScopeOnly`).
    ///
    /// # Returns
    /// `Ok(SlotValue::Unavailable)` when masked by `CurrentScopeOnly` or unset; otherwise the slot value.
    ///
    /// # Errors
    /// Returns `SlotError::InvalidSlot` if `slot` is out of range, or `SlotError::LookupError`
    /// on tree lookup failures.
    fn read_slot_scoped(
        &self,
        slot: ValueSlotId,
        filter: SlotScopeFilter,
    ) -> Result<SlotValue, SlotError>;

    /// Reads `slot` together with its binding `ScopeId` and 1-based `occursIndex` provenance.
    ///
    /// # Arguments
    /// - `slot`: Dense 0-based `ValueSlotId` to inspect.
    ///
    /// # Returns
    /// A `BoundSlotReading` pairing the `SlotValue` with the binding `ScopeId` and `occurs_index`.
    ///
    /// # Errors
    /// Returns `SlotError::InvalidSlot` if `slot` is out of range, or `SlotError::LookupError`
    /// on tree lookup failures.
    fn read_slot_with_provenance(&self, slot: ValueSlotId) -> Result<BoundSlotReading, SlotError>;

    /// Returns the active runtime occurrence scope identifier (`ScopeId::ROOT` at document level).
    fn current_scope(&self) -> ScopeId;

    /// Returns the active 1-based `dfdl:occursIndex()` context.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) — `dfdl:occursIndex()`
    fn occurs_index(&self) -> usize;

    /// Returns the active 0-based bitstream bit position.
    fn current_bit_pos(&self) -> usize;
}

/// Shared consumer reading an integer `choiceDispatchKey` through any `SemanticValueView`.
///
/// Only integer scalars (`Unsigned` / `Signed`) are returned so booleans (`"true"`/`"false"`)
/// and strings preserve their canonical XPath string lexical formatting when matched against
/// `dfdl:choiceBranchKey` values.
///
/// # Arguments
/// - `view`: Active `SemanticValueView` providing live slot state.
/// - `slot`: Slot bound to the `dfdl:choiceDispatchKey` expression target.
///
/// # Returns
/// `Ok(Some(key))` for integral scalars, or `Ok(None)` when the slot is unset, non-integral,
/// or requires general XPath evaluation.
///
/// # Errors
/// Propagates `SlotError` when `slot` is invalid or path resolution fails in `view`.
///
/// # Normative References
/// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) — `dfdl:choiceDispatchKey`
#[inline]
pub fn read_dispatch_int_key<V: SemanticValueView>(
    view: &V,
    slot: ValueSlotId,
) -> Result<Option<i128>, SlotError> {
    match view.read_slot(slot)? {
        // Widen 64-bit unsigned and signed integers into i128 without precision loss.
        SlotValue::Value(CompactScalar::Unsigned(v)) => Ok(Some(i128::from(v))),
        SlotValue::Value(CompactScalar::Signed(v)) => Ok(Some(i128::from(v))),
        // Booleans, floats, byte ranges, and unset slots fall back to canonical string/XPath dispatch.
        SlotValue::Value(_) | SlotValue::Unavailable | SlotValue::UnsupportedRepresentation => {
            Ok(None)
        }
    }
}

/// Shared consumer reading a non-negative integer `dfdl:occursCount` through any `SemanticValueView`.
///
/// Only non-negative integer scalars (`Unsigned` / non-negative `Signed`) convertible to `usize`
/// are returned so booleans, floats, negative integers, and strings fall back to full XPath/coercion
/// handling.
///
/// # Arguments
/// - `view`: Active `SemanticValueView` providing live slot state.
/// - `slot`: Slot bound to the `dfdl:occursCount` expression target.
///
/// # Returns
/// `Ok(Some(count))` when the slot contains a non-negative integer fitting in `usize`, or
/// `Ok(None)` when unavailable, negative, overflowing `usize`, or non-integral.
///
/// # Errors
/// Propagates `SlotError` when `slot` is invalid or path resolution fails in `view`.
///
/// # Normative References
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — `dfdl:occursCount`
#[inline]
pub fn read_non_negative_usize<V: SemanticValueView>(
    view: &V,
    slot: ValueSlotId,
) -> Result<Option<usize>, SlotError> {
    match view.read_slot(slot)? {
        SlotValue::Value(CompactScalar::Unsigned(v)) => Ok(usize::try_from(v).ok()),
        // Guard against negative counts; DFDL requires non-negative integer occursCount values.
        SlotValue::Value(CompactScalar::Signed(v)) if v >= 0 => Ok(usize::try_from(v).ok()),
        // Non-integral, negative, unavailable, or unsupported values defer to general evaluation.
        SlotValue::Value(_) | SlotValue::Unavailable | SlotValue::UnsupportedRepresentation => {
            Ok(None)
        }
    }
}

/// Stack frame describing an active runtime occurrence scope in `IndexedValueStore::scope_stack`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ScopeFrame {
    /// Non-zero `ScopeId` allocated when this frame was pushed.
    scope_id: ScopeId,
    /// Previous 1-based `occurs_index` active before entering this scope.
    prev_occurs_index: usize,
    /// Watermark into `IndexedValueStore::scope_saved` marking entries owned by this frame.
    saved_start: usize,
}

/// Bounded undo-log journal record used by `IndexedValueStore::rollback`.
#[derive(Debug, Clone, Copy, PartialEq)]
enum UndoEntry {
    /// Captures the prior `(value, scope, occurs_index)` tuple overwritten by `write`.
    Write {
        /// Slot modified during the active speculative transaction.
        slot: ValueSlotId,
        /// Prior `CompactScalar` stored in `slot` before the write.
        prev_value: CompactScalar,
        /// Prior `ScopeId` provenance before the write.
        prev_scope: ScopeId,
        /// Prior 1-based `occurs_index` provenance before the write.
        prev_occurs_index: usize,
    },
    /// Captures a `push_scope` executed inside an active speculative transaction.
    PushScope {
        /// Previous 1-based `occurs_index` prior to pushing the scope.
        prev_occurs_index: usize,
        /// Watermark into `IndexedValueStore::scope_saved` prior to pushing the scope.
        saved_len: usize,
    },
}

/// Preallocated, zero-reallocation indexed slot store with scoped occurrences and bounded undo rollback.
///
/// Maintains a flat array of `CompactScalar` slots tagged with `(ScopeId, occurs_index)` provenance,
/// a bounded scope stack for array/group occurrence isolation, and a bounded speculative undo journal
/// for DFDL Point-of-Uncertainty backtracking.
///
/// # Normative References
/// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) — Points of Uncertainty
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) — Arrays and Optional Elements
#[derive(Debug)]
pub struct IndexedValueStore {
    /// Non-zero identity of this store instance, preventing cross-store token misuse.
    store_id: u32,
    /// Monotonic reset counter invalidating any `ScopeToken` or `SemanticCheckpoint` issued before `reset`.
    generation: u64,
    /// Hard preallocated vector capacities enforced across all mutating operations.
    limits: StoreLimits,
    /// Flat slot table storing `(scalar, binding_scope, binding_occurs_index)` per `ValueSlotId`.
    slots: Vec<(CompactScalar, ScopeId, usize)>,
    /// LIFO stack of currently open runtime occurrence scopes (empty when at `ScopeId::ROOT`).
    scope_stack: Vec<ScopeFrame>,
    /// Prior slot entries saved on first write inside a non-root scope, restored on `pop_scope`.
    scope_saved: Vec<(ValueSlotId, CompactScalar, ScopeId, usize)>,
    /// Next `ScopeId` numeric value to assign on `push_scope` (starts at `1`).
    next_scope_id: u32,
    /// Bounded journal of writes and scope pushes recorded while `active_tx_ids` is non-empty.
    undo_log: Vec<UndoEntry>,
    /// LIFO stack of open `(tx_id, scope_depth_at_checkpoint)` frames.
    active_tx_ids: Vec<(u64, usize)>,
    /// Next non-zero transaction ID to assign on `checkpoint`.
    next_tx_id: u64,
    /// Active 1-based `dfdl:occursIndex()` context (starts at `1`).
    occurs_index: usize,
    /// Active 0-based bitstream bit position (starts at `0`).
    bit_pos: usize,
}

impl Clone for IndexedValueStore {
    /// Clones live slot values and open scope state into an isolated store with fresh transaction state.
    ///
    /// Active transaction tokens and `ScopeToken`s from the source store cannot commit, roll back,
    /// or pop on the clone, so the clone receives a distinct `store_id`, `generation = 1`, and empty
    /// `undo_log` / `active_tx_ids` buffers while preserving `limits` preallocation capacities.
    fn clone(&self) -> Self {
        // Allocate a fresh bounded undo log without copying speculative journal entries from the source.
        let undo_log = Vec::with_capacity(self.limits.max_undo_entries);
        // Preserve preallocated scope capacities rather than shrinking via `Vec::clone`.
        let mut scope_stack = Vec::with_capacity(self.limits.max_scope_depth);
        scope_stack.extend_from_slice(&self.scope_stack);
        let mut scope_saved = Vec::with_capacity(self.limits.max_scope_saved);
        scope_saved.extend_from_slice(&self.scope_saved);
        Self {
            // Assign a fresh store_id so source tokens are rejected as cross-store on the clone.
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
    ///
    /// # Arguments
    /// - `slot_count`: Number of semantic value slots in the store.
    ///
    /// # Returns
    /// A freshly initialized `IndexedValueStore` at `ScopeId::ROOT`, `occurs_index = 1`, `bit_pos = 0`.
    #[must_use]
    pub fn with_capacity(slot_count: usize) -> Self {
        Self::with_limits(StoreLimits::for_slots(slot_count))
    }

    /// Allocates fixed capacity for `slot_count` semantic slots and at most `max_undo_entries`
    /// speculative undo-log records (preventing heap growth during execution).
    ///
    /// # Arguments
    /// - `slot_count`: Number of semantic value slots in the store.
    /// - `max_undo_entries`: Explicit upper bound on `undo_log` capacity.
    ///
    /// # Returns
    /// A freshly initialized `IndexedValueStore` using `StoreLimits::for_slots` with overridden `max_undo_entries`.
    #[must_use]
    pub fn with_capacity_and_journal(slot_count: usize, max_undo_entries: usize) -> Self {
        let mut limits = StoreLimits::for_slots(slot_count);
        limits.max_undo_entries = max_undo_entries;
        Self::with_limits(limits)
    }

    /// Preallocates all internal vectors up front according to `limits` (`RT-02`) so subsequent
    /// push/write/checkpoint/rollback calls never reallocate on the heap.
    ///
    /// # Arguments
    /// - `limits`: Exact capacity bounds for slots, scopes, scope-save buffer, undo log, and tx depth.
    ///
    /// # Returns
    /// An empty `IndexedValueStore` with every slot initialized to `(CompactScalar::Unset, ScopeId::ROOT, 1)`.
    #[must_use]
    pub fn with_limits(limits: StoreLimits) -> Self {
        Self {
            store_id: alloc_store_id(),
            generation: 1,
            limits,
            // Pre-populate fixed slot storage; capacity never grows after construction.
            slots: vec![(CompactScalar::Unset, ScopeId::ROOT, 1); limits.slot_count],
            scope_stack: Vec::with_capacity(limits.max_scope_depth),
            scope_saved: Vec::with_capacity(limits.max_scope_saved),
            // Start non-root scope IDs at `1` because `ScopeId::ROOT` reserves `0`.
            next_scope_id: 1,
            undo_log: Vec::with_capacity(limits.max_undo_entries),
            active_tx_ids: Vec::with_capacity(limits.max_tx_depth),
            next_tx_id: 1,
            occurs_index: 1,
            bit_pos: 0,
        }
    }

    /// Resets all slots, occurrence scopes, cursor state, and active transactions without freeing
    /// preallocated capacity, advancing `self` to a fresh generation (`RT-01`).
    ///
    /// Increments `generation` (wrapping away from `0`) so any previously issued `ScopeToken` or
    /// `SemanticCheckpoint` fails validation on subsequent use.
    #[inline]
    pub fn reset(&mut self) {
        // Clear slot contents in place without changing `slots.capacity()`.
        self.slots.fill((CompactScalar::Unset, ScopeId::ROOT, 1));
        self.scope_stack.clear();
        self.scope_saved.clear();
        self.next_scope_id = 1;
        self.undo_log.clear();
        self.active_tx_ids.clear();
        // Advance monotonic counters while clamping away from 0 to keep sentinel non-zero invariants.
        self.next_tx_id = self.next_tx_id.wrapping_add(1).max(1);
        self.generation = self.generation.wrapping_add(1).max(1);
        self.occurs_index = 1;
        self.bit_pos = 0;
    }

    /// Returns the hard capacity limits configured for this store.
    ///
    /// # Returns
    /// A copy of the `StoreLimits` enforced across slots, scopes, and transactions.
    #[inline]
    #[must_use]
    pub const fn limits(&self) -> StoreLimits {
        self.limits
    }

    /// Returns the active reset generation counter for stale-token validation.
    ///
    /// # Returns
    /// The current non-zero `u64` generation tag (starts at `1` and increments on `reset`).
    #[inline]
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// Returns the allocated number of value slots.
    ///
    /// # Returns
    /// Fixed slot capacity matching `self.limits().slot_count`.
    #[inline]
    #[must_use]
    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    /// Returns the configured hard cap on speculative undo journal entries.
    ///
    /// # Returns
    /// Maximum number of `UndoEntry` records permitted in `undo_log`.
    #[inline]
    #[must_use]
    pub const fn max_undo_entries(&self) -> usize {
        self.limits.max_undo_entries
    }

    /// Updates the current 1-based array occurrence index.
    ///
    /// Cursor metadata is captured at `checkpoint` boundaries and restored on `rollback`;
    /// individual `set_occurs_index` calls outside `push_scope` are not logged separately.
    ///
    /// # Arguments
    /// - `occurs_index`: Active 1-based `dfdl:occursIndex()` value for subsequent writes and provenance queries.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) — `dfdl:occursIndex()`
    #[inline]
    pub fn set_occurs_index(&mut self, occurs_index: usize) {
        self.occurs_index = occurs_index;
    }

    /// Updates the current 0-based bitstream bit position.
    ///
    /// Captured at `checkpoint` boundaries and restored on `rollback`.
    ///
    /// # Arguments
    /// - `bit_pos`: Active 0-based bit offset in the input stream.
    #[inline]
    pub fn set_bit_pos(&mut self, bit_pos: usize) {
        self.bit_pos = bit_pos;
    }

    /// Pushes a nested runtime occurrence/group scope, saving previous occurrence state
    /// and updating `occurs_index`. Slots modified within this scope automatically revert
    /// upon `pop_scope`, preventing stale reads across repeated occurrences.
    ///
    /// # Arguments
    /// - `occurs_index`: 1-based occurrence index active inside the pushed scope.
    ///
    /// # Returns
    /// A move-only `ScopeToken` bound to `(store_id, generation, scope_id)` that must be
    /// passed back to `pop_scope`.
    ///
    /// # Errors
    /// Returns `SlotError::ScopeDepthExhausted` if `max_scope_depth` would be exceeded,
    /// `SlotError::JournalExhausted` inside a transaction if recording the scope push
    /// would exceed `max_undo_entries`, or `SlotError::InvalidScope` if `u32` scope IDs wrap around.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) — Arrays and Optional Elements
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) — `dfdl:occursIndex()`
    #[inline]
    pub fn push_scope(&mut self, occurs_index: usize) -> Result<ScopeToken, SlotError> {
        // Enforce bounded scope-stack depth before mutating state or allocating an ID.
        if self.scope_stack.len() >= self.limits.max_scope_depth {
            return Err(SlotError::ScopeDepthExhausted);
        }
        // Prevent u32 ScopeId wraparound so scope IDs remain unique within a generation.
        let Some(next_id) = self.next_scope_id.checked_add(1) else {
            return Err(SlotError::InvalidScope);
        };
        // Inside an active transaction, record the scope push so rollback can unwind it.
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
        // Record the `scope_saved` watermark so `pop_scope` restores only this frame's writes.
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
    /// # Arguments
    /// - `token`: Move-only `ScopeToken` returned by the matching innermost `push_scope`.
    ///
    /// # Errors
    /// Returns `Err((SlotError::InvalidScope, token))` without mutating state if `token` belongs
    /// to another store, predates `reset`, is not the innermost scope, or predates the
    /// innermost active transaction checkpoint.
    #[inline]
    pub fn pop_scope(&mut self, token: ScopeToken) -> Result<(), (SlotError, ScopeToken)> {
        // Reject tokens originating from another store/clone or a previous reset generation.
        if token.store_id != self.store_id || token.generation != self.generation {
            return Err((SlotError::InvalidScope, token));
        }
        let Some(top) = self.scope_stack.last() else {
            return Err((SlotError::InvalidScope, token));
        };
        // Enforce strict LIFO scope nesting.
        if top.scope_id != token.scope_id {
            return Err((SlotError::InvalidScope, token));
        }
        // Prevent popping a scope opened before the innermost active transaction checkpoint,
        // which would corrupt the checkpoint's `scope_depth` invariant on commit/rollback.
        if let Some(&(_, tx_scope_depth)) = self.active_tx_ids.last() {
            if self.scope_stack.len() <= tx_scope_depth {
                return Err((SlotError::InvalidScope, token));
            }
        }
        let Some(frame) = self.scope_stack.pop() else {
            return Err((SlotError::InvalidScope, token));
        };
        // Replay saved outer-scope values in reverse LIFO order back to `frame.saved_start`.
        // Because each slot is saved at most once per scope (when `prev_scope != cur_scope`),
        // popping restores the pre-scope `(value, scope, occurs_index)` triple without drift.
        while self.scope_saved.len() > frame.saved_start {
            if let Some((slot, prev_val, prev_scope, prev_occ)) = self.scope_saved.pop() {
                if let Ok(slot_idx) = usize::try_from(slot.0) {
                    if let Some(entry) = self.slots.get_mut(slot_idx) {
                        *entry = (prev_val, prev_scope, prev_occ);
                    }
                }
            }
        }
        // Restore the enclosing occurrence's 1-based `occurs_index`.
        self.occurs_index = frame.prev_occurs_index;
        Ok(())
    }

    /// Reads `slot` only if it was written in `current_scope`, returning `SlotValue::Unavailable`
    /// for slots populated only in outer/root scopes.
    ///
    /// # Arguments
    /// - `slot`: Dense 0-based `ValueSlotId` to inspect.
    ///
    /// # Returns
    /// `Ok(SlotValue::Value(..))` only if `slot` is populated and bound to the current scope;
    /// `Ok(SlotValue::Unavailable)` otherwise.
    ///
    /// # Errors
    /// Returns `SlotError::InvalidSlot` if `slot` is out of range.
    #[inline]
    pub fn read_slot_in_current_scope(&self, slot: ValueSlotId) -> Result<SlotValue, SlotError> {
        self.read_slot_scoped(slot, SlotScopeFilter::CurrentScopeOnly)
    }

    /// Writes `value` into `slot`, recording a bounded undo entry when inside a transaction and
    /// stamping `self.current_scope()` and `self.occurs_index` provenance atomically (`RT-02`, `RT-03`).
    ///
    /// # Arguments
    /// - `slot`: Target `ValueSlotId` (`0..slot_count`).
    /// - `value`: `CompactScalar` value to store.
    ///
    /// # Errors
    /// Returns `SlotError::InvalidSlot` if `slot` is out of range, `SlotError::JournalExhausted`
    /// if the speculative undo journal is full, or `SlotError::ScopeSavedExhausted` if the scoped
    /// save buffer is full; no state is mutated when returning an error.
    #[inline]
    pub fn write(&mut self, slot: ValueSlotId, value: CompactScalar) -> Result<(), SlotError> {
        // Convert u32 slot index safely on all pointer widths and bounds-check against `slots`.
        let Ok(slot_idx) = usize::try_from(slot.0) else {
            return Err(SlotError::InvalidSlot(slot));
        };
        let Some(&(prev_val, prev_scope, prev_occ)) = self.slots.get(slot_idx) else {
            return Err(SlotError::InvalidSlot(slot));
        };
        let cur_scope = self.current_scope();
        let in_tx = !self.active_tx_ids.is_empty();
        // Pre-check both `undo_log` and `scope_saved` bounds before performing any mutation so
        // capacity errors remain strictly atomic.
        if in_tx && self.undo_log.len() >= self.limits.max_undo_entries {
            return Err(SlotError::JournalExhausted);
        }
        // Save the prior outer-scope tuple only on the first write to `slot` in `cur_scope`,
        // avoiding duplicate `scope_saved` entries on repeated overwrites within the same scope.
        let needs_scope_save = cur_scope != ScopeId::ROOT && prev_scope != cur_scope;
        if needs_scope_save && self.scope_saved.len() >= self.limits.max_scope_saved {
            return Err(SlotError::ScopeSavedExhausted);
        }
        if needs_scope_save {
            self.scope_saved
                .push((slot, prev_val, prev_scope, prev_occ));
        }
        // Record the pre-write tuple in `undo_log` whenever any speculative transaction is open.
        if in_tx {
            self.undo_log.push(UndoEntry::Write {
                slot,
                prev_value: prev_val,
                prev_scope,
                prev_occurs_index: prev_occ,
            });
        }
        // Commit the new scalar along with its active scope and 1-based occurs_index provenance.
        if let Some(entry) = self.slots.get_mut(slot_idx) {
            *entry = (value, cur_scope, self.occurs_index);
        }
        Ok(())
    }

    /// Begins a speculative transaction frame and captures store identity, generation, transaction ID,
    /// undo watermark, scope depth, `occurs_index`, and `bit_pos` (`RT-01`, `RT-02`).
    ///
    /// # Returns
    /// A move-only `SemanticCheckpoint` token representing the Point of Uncertainty boundary.
    ///
    /// # Errors
    /// Returns `SlotError::TxDepthExhausted` if `max_tx_depth` is already reached.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) — Points of Uncertainty
    #[inline]
    pub fn checkpoint(&mut self) -> Result<SemanticCheckpoint, SlotError> {
        // Enforce bounded speculative transaction nesting depth.
        if self.active_tx_ids.len() >= self.limits.max_tx_depth {
            return Err(SlotError::TxDepthExhausted);
        }
        let tx_id = self.next_tx_id;
        // Wrap away from 0 to keep transaction IDs non-zero.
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
    /// # Arguments
    /// - `cp`: Move-only `SemanticCheckpoint` for the innermost open transaction.
    ///
    /// # Errors
    /// Returns `Err((SlotError::InvalidCheckpoint, cp))` if `cp` is from another store, predates
    /// `reset`, or is not the innermost active transaction; or `Err((SlotError::InvalidScope, cp))`
    /// if a scope opened inside `cp` was not popped before committing.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) — Points of Uncertainty
    #[inline]
    pub fn commit(
        &mut self,
        cp: SemanticCheckpoint,
    ) -> Result<(), (SlotError, SemanticCheckpoint)> {
        // Validate store ownership, active generation, and strict LIFO transaction ordering.
        if cp.store_id != self.store_id
            || cp.generation != self.generation
            || self.active_tx_ids.last() != Some(&(cp.tx_id, cp.scope_depth))
        {
            return Err((SlotError::InvalidCheckpoint, cp));
        }
        // Require any occurrence scopes opened during the speculative branch to be closed first.
        if self.scope_stack.len() != cp.scope_depth {
            return Err((SlotError::InvalidScope, cp));
        }
        self.active_tx_ids.pop();
        // Once the outermost transaction commits, retained undo records are no longer needed.
        if self.active_tx_ids.is_empty() {
            self.undo_log.clear();
        }
        Ok(())
    }

    /// Rolls back all slot writes, scopes, `occurs_index`, and `bit_pos` recorded after `cp` (`RT-05`).
    ///
    /// # Arguments
    /// - `cp`: Move-only `SemanticCheckpoint` for the innermost open transaction.
    ///
    /// # Errors
    /// Returns `Err((SlotError::InvalidCheckpoint, cp))` without mutating state if `cp` is from
    /// another store, predates `reset`, or is not the innermost active transaction.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) — Points of Uncertainty
    #[inline]
    pub fn rollback(
        &mut self,
        cp: SemanticCheckpoint,
    ) -> Result<(), (SlotError, SemanticCheckpoint)> {
        // Verify token provenance, LIFO order, and monotonic watermarks before mutating state.
        if cp.store_id != self.store_id
            || cp.generation != self.generation
            || self.active_tx_ids.last() != Some(&(cp.tx_id, cp.scope_depth))
            || cp.undo_watermark > self.undo_log.len()
            || cp.scope_depth > self.scope_stack.len()
            || cp.scope_saved_watermark > self.scope_saved.len()
        {
            return Err((SlotError::InvalidCheckpoint, cp));
        }
        // Replay undo records in reverse chronological order down to the checkpoint watermark.
        while self.undo_log.len() > cp.undo_watermark {
            if let Some(entry) = self.undo_log.pop() {
                match entry {
                    UndoEntry::Write {
                        slot,
                        prev_value,
                        prev_scope,
                        prev_occurs_index,
                    } => {
                        // Restore the exact `(value, scope, occurs_index)` triple overwritten by `write`.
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
                        // Unwind a scope opened after `cp` without dropping frames below `cp.scope_depth`.
                        if self.scope_stack.len() > cp.scope_depth {
                            self.scope_stack.pop();
                        }
                        self.scope_saved.truncate(saved_len);
                        self.occurs_index = prev_occurs_index;
                    }
                }
            }
        }
        // Truncate `scope_saved` to `cp.scope_saved_watermark` as well so speculative writes inside
        // an already-open pre-checkpoint scope do not leave orphaned save entries behind.
        self.scope_stack.truncate(cp.scope_depth);
        self.scope_saved.truncate(cp.scope_saved_watermark);
        self.occurs_index = cp.occurs_index;
        self.bit_pos = cp.bit_pos;
        self.active_tx_ids.pop();
        Ok(())
    }
}

impl SemanticValueView for IndexedValueStore {
    /// Reads `slot` under `SlotScopeFilter::AnyActive`.
    ///
    /// # Errors
    /// Returns `SlotError::InvalidSlot` if `slot` exceeds `slot_count()`.
    #[inline]
    fn read_slot(&self, slot: ValueSlotId) -> Result<SlotValue, SlotError> {
        self.read_slot_scoped(slot, SlotScopeFilter::AnyActive)
    }

    /// Reads `slot` from the flat slot array, applying `filter` against `self.current_scope()`.
    ///
    /// # Errors
    /// Returns `SlotError::InvalidSlot` if `slot` exceeds `slot_count()`.
    #[inline]
    fn read_slot_scoped(
        &self,
        slot: ValueSlotId,
        filter: SlotScopeFilter,
    ) -> Result<SlotValue, SlotError> {
        // Bounds-check the slot index against the preallocated flat table.
        let Ok(slot_idx) = usize::try_from(slot.0) else {
            return Err(SlotError::InvalidSlot(slot));
        };
        let Some(&(scalar, slot_scope, _)) = self.slots.get(slot_idx) else {
            return Err(SlotError::InvalidSlot(slot));
        };
        // Distinguish an unpopulated slot (`CompactScalar::Unset`) from a valid zero/false value.
        if scalar == CompactScalar::Unset {
            return Ok(SlotValue::Unavailable);
        }
        // Mask values bound in enclosing scopes when `CurrentScopeOnly` isolation is requested.
        if matches!(filter, SlotScopeFilter::CurrentScopeOnly) && slot_scope != self.current_scope()
        {
            return Ok(SlotValue::Unavailable);
        }
        Ok(SlotValue::Value(scalar))
    }

    /// Reads `slot` alongside the `ScopeId` and 1-based `occurs_index` active when it was written.
    ///
    /// # Errors
    /// Returns `SlotError::InvalidSlot` if `slot` exceeds `slot_count()`.
    #[inline]
    fn read_slot_with_provenance(&self, slot: ValueSlotId) -> Result<BoundSlotReading, SlotError> {
        // Bounds-check the slot index and fetch the stored `(scalar, scope, occurs_index)` triple.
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

    /// Returns the innermost pushed `ScopeId`, or `ScopeId::ROOT` when `scope_stack` is empty.
    #[inline]
    fn current_scope(&self) -> ScopeId {
        self.scope_stack
            .last()
            .map_or(ScopeId::ROOT, |f| f.scope_id)
    }

    /// Returns the current 1-based `dfdl:occursIndex()` context.
    #[inline]
    fn occurs_index(&self) -> usize {
        self.occurs_index
    }

    /// Returns the current 0-based bitstream bit position.
    #[inline]
    fn current_bit_pos(&self) -> usize {
        self.bit_pos
    }
}

/// Tree-path binding associating a `ValueSlotId` with a path inside `InfosetBuilderView`.
///
/// Captures the compiled path expression along with the schema namespace context and
/// unqualified step resolution policy needed to evaluate it against an `InfosetBuilder`.
///
/// # Normative References
/// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) — Path Expressions
#[derive(Debug, Clone, Copy)]
pub struct SlotBinding<'a> {
    /// Target path expression AST path (relative or absolute).
    pub path: &'a InfosetPath,
    /// Active evaluation context path in the document.
    pub current_path: &'a InfosetPath,
    /// In-scope `(prefix, uri)` bindings at the expression site.
    pub namespaces: &'a [(String, String)],
    /// Active schema policy (`UnqualifiedPathStepPolicy`) for unqualified path steps.
    pub policy: UnqualifiedPathStepPolicy,
}

/// Functional tree-backed `SemanticValueView` adapter reading live scalars from `InfosetBuilder`.
///
/// Bridges the general infoset-constructing parser with slot-based consumers (`read_dispatch_int_key`,
/// `read_non_negative_usize`) without requiring dual code paths.
pub struct InfosetBuilderView<'a> {
    /// Borrowed live infoset builder holding partially materialized document state.
    builder: &'a InfosetBuilder,
    /// Slice of path descriptors indexed by `ValueSlotId`.
    bindings: &'a [SlotBinding<'a>],
    /// Active 1-based `dfdl:occursIndex()` context at the expression site.
    occurs_index: usize,
    /// Active 0-based bitstream bit position at the expression site.
    bit_pos: usize,
}

impl<'a> InfosetBuilderView<'a> {
    /// Wraps `builder` with an empty binding slice (`read_slot` always returns `SlotError::InvalidSlot`).
    ///
    /// # Arguments
    /// - `builder`: Live `InfosetBuilder` being populated by the parser.
    /// - `occurs_index`: Active 1-based `dfdl:occursIndex()`.
    /// - `bit_pos`: Active 0-based bitstream bit offset.
    ///
    /// # Returns
    /// An `InfosetBuilderView` exposing cursor state and fallback builder access without slot bindings.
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

    /// Wraps `builder` alongside path bindings mapped by `ValueSlotId`.
    ///
    /// # Arguments
    /// - `builder`: Live `InfosetBuilder` being populated by the parser.
    /// - `bindings`: Slice of `SlotBinding` descriptors where index `i` corresponds to `ValueSlotId(i)`.
    /// - `occurs_index`: Active 1-based `dfdl:occursIndex()`.
    /// - `bit_pos`: Active 0-based bitstream bit offset.
    ///
    /// # Returns
    /// An `InfosetBuilderView` resolving slot reads against `builder` via `bindings`.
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

    /// Returns the underlying `InfosetBuilder` reference for full-tree expression fallback.
    ///
    /// # Returns
    /// Borrowed reference to the backing `InfosetBuilder`.
    #[inline]
    #[must_use]
    pub const fn builder(&self) -> &'a InfosetBuilder {
        self.builder
    }
}

impl SemanticValueView for InfosetBuilderView<'_> {
    /// Resolves `slot` by normalizing its `SlotBinding` path and looking up the target element
    /// in `self.builder`.
    ///
    /// Paths containing predicate expressions or index predicates return
    /// `Ok(SlotValue::UnsupportedRepresentation)` so full XPath evaluation handles them.
    ///
    /// # Errors
    /// Returns `SlotError::InvalidSlot` if `slot` is outside `self.bindings`, or
    /// `SlotError::LookupError` if path normalization or axis navigation raises a DFDL error.
    fn read_slot(&self, slot: ValueSlotId) -> Result<SlotValue, SlotError> {
        // Resolve the dense `ValueSlotId` against the compiled `SlotBinding` slice.
        let slot_idx = usize::try_from(slot.0).map_err(|_| SlotError::InvalidSlot(slot))?;
        let binding = self
            .bindings
            .get(slot_idx)
            .ok_or(SlotError::InvalidSlot(slot))?;

        // Predicate-bearing steps (e.g. `item[1]` or `item[@k='v']`) require general XPath evaluation.
        if binding
            .path
            .steps()
            .iter()
            .any(|s| s.predicate_expr.is_some() || s.index_predicate.is_some())
        {
            return Ok(SlotValue::UnsupportedRepresentation);
        }

        // Resolve relative steps against `current_path`, validating axis bounds (e.g. past root).
        let norm = crate::types::normalize_plain_infoset_path(
            binding.path,
            binding.current_path,
            binding.namespaces,
            binding.policy,
        )
        .map_err(|_| SlotError::LookupError)?;
        // Self-references require special handling during element lookup so the current element
        // can be matched even before its closing event is emitted.
        let is_self_ref = binding.path.is_self_only()
            || norm == *binding.current_path
            || crate::types::paths_refer_to_same_node_with_ns(
                &norm,
                binding.current_path,
                binding.namespaces,
                self.occurs_index,
            );
        // Perform policy- and namespace-aware tree lookup; structural errors propagate as `LookupError`.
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

        // Absent optional or not-yet-parsed elements are reported as `Unavailable` rather than errors.
        let Some(el) = found else {
            return Ok(SlotValue::Unavailable);
        };

        // Map populated simple values to `CompactScalar`; nil/empty/absent elements are unavailable.
        match &el.state {
            ElementState::Value(dv) => Ok(dfdl_value_to_slot_value(dv)),
            ElementState::Empty
            | ElementState::Nil
            | ElementState::NoValue
            | ElementState::Absent => Ok(SlotValue::Unavailable),
        }
    }

    /// Delegates to `read_slot`; tree-backed lookup already respects the active infoset path context.
    ///
    /// # Errors
    /// Propagates any `SlotError` returned by `read_slot`.
    #[inline]
    fn read_slot_scoped(
        &self,
        slot: ValueSlotId,
        _filter: SlotScopeFilter,
    ) -> Result<SlotValue, SlotError> {
        self.read_slot(slot)
    }

    /// Reads `slot` and synthesizes provenance from the view's active `current_scope()` and `occurs_index`.
    ///
    /// # Errors
    /// Propagates any `SlotError` returned by `read_slot`.
    #[inline]
    fn read_slot_with_provenance(&self, slot: ValueSlotId) -> Result<BoundSlotReading, SlotError> {
        let value = self.read_slot(slot)?;
        Ok(BoundSlotReading {
            value,
            scope: self.current_scope(),
            occurs_index: self.occurs_index,
        })
    }

    /// Synthesizes a `ScopeId` from the active `occurs_index` (saturating to `u32::MAX`).
    ///
    /// Because the infoset tree encodes lexical nesting structurally, `occurs_index` serves
    /// as the occurrence-level discriminator for `BoundSlotReading` provenance.
    #[inline]
    fn current_scope(&self) -> ScopeId {
        ScopeId(u32::try_from(self.occurs_index).unwrap_or(u32::MAX))
    }

    /// Returns the active 1-based `dfdl:occursIndex()` context.
    #[inline]
    fn occurs_index(&self) -> usize {
        self.occurs_index
    }

    /// Returns the active 0-based bitstream bit position.
    #[inline]
    fn current_bit_pos(&self) -> usize {
        self.bit_pos
    }
}

/// Converts a boxed/typed infoset `DfdlValue` into a `SlotValue` when representable as a `CompactScalar`.
///
/// # Arguments
/// - `val`: Reference to an infoset element's `DfdlValue`.
///
/// # Returns
/// `SlotValue::Value(CompactScalar::...)` for fixed-width integers (`Byte`..`Long`,
/// `UnsignedByte`..`UnsignedLong`), `Float`, `Double`, and `Boolean`;
/// `SlotValue::UnsupportedRepresentation` for strings, decimals, big integers, hexBinary, and date/time types.
///
/// # Normative References
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — Built-in Datatypes
#[inline]
fn dfdl_value_to_slot_value(val: &DfdlValue) -> SlotValue {
    match val {
        // Widen sub-64-bit signed and unsigned integers into canonical 64-bit compact scalars.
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
        // Strings, arbitrary-precision integers/decimals, blobs, and temporal values fall back to XPath.
        _ => SlotValue::UnsupportedRepresentation,
    }
}

/// Converts a flat [`ArenaValue`] into a compact [`SlotValue`] with zero allocation.
#[inline]
fn arena_value_to_slot_value(val: ArenaValue) -> SlotValue {
    match val {
        ArenaValue::Byte(v) => SlotValue::Value(CompactScalar::Signed(i64::from(v))),
        ArenaValue::UnsignedByte(v) => SlotValue::Value(CompactScalar::Unsigned(u64::from(v))),
        ArenaValue::Short(v) => SlotValue::Value(CompactScalar::Signed(i64::from(v))),
        ArenaValue::UnsignedShort(v) => SlotValue::Value(CompactScalar::Unsigned(u64::from(v))),
        ArenaValue::Int(v) => SlotValue::Value(CompactScalar::Signed(i64::from(v))),
        ArenaValue::UnsignedInt(v) => SlotValue::Value(CompactScalar::Unsigned(u64::from(v))),
        ArenaValue::Long(v) => SlotValue::Value(CompactScalar::Signed(v)),
        ArenaValue::UnsignedLong(v) => SlotValue::Value(CompactScalar::Unsigned(v)),
        ArenaValue::Float(v) => SlotValue::Value(CompactScalar::Float32(v)),
        ArenaValue::Double(v) => SlotValue::Value(CompactScalar::Float64(v)),
        ArenaValue::Boolean(b) => SlotValue::Value(CompactScalar::Bool(b)),
        _ => SlotValue::UnsupportedRepresentation,
    }
}

/// Arena-backed [`SemanticValueView`] adapter reading live scalars directly from [`InfosetArena`].
pub struct InfosetArenaView<'a> {
    arena: &'a InfosetArena,
    bindings: &'a [SlotBinding<'a>],
    occurs_index: usize,
    bit_pos: usize,
}

impl<'a> InfosetArenaView<'a> {
    /// Wraps `arena` alongside path bindings mapped by `ValueSlotId`.
    #[inline]
    #[must_use]
    pub const fn with_bindings(
        arena: &'a InfosetArena,
        bindings: &'a [SlotBinding<'a>],
        occurs_index: usize,
        bit_pos: usize,
    ) -> Self {
        Self {
            arena,
            bindings,
            occurs_index,
            bit_pos,
        }
    }
}

impl SemanticValueView for InfosetArenaView<'_> {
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
        let norm = crate::types::normalize_plain_infoset_path(
            binding.path,
            binding.current_path,
            binding.namespaces,
            binding.policy,
        )
        .map_err(|_| SlotError::LookupError)?;
        let is_self_ref = binding.path.is_self_only()
            || norm == *binding.current_path
            || crate::types::paths_refer_to_same_node_with_ns(
                &norm,
                binding.current_path,
                binding.namespaces,
                self.occurs_index,
            );
        let found = self
            .arena
            .find_node_with_policy_checked(
                &norm,
                self.occurs_index,
                is_self_ref,
                binding.policy,
                binding.namespaces,
            )
            .map_err(|_| SlotError::LookupError)?;
        let Some(nid) = found else {
            return Ok(SlotValue::Unavailable);
        };
        let Some(node) = self.arena.node(nid) else {
            return Ok(SlotValue::Unavailable);
        };
        match node.state {
            ArenaElementState::Value(av) => Ok(arena_value_to_slot_value(av)),
            ArenaElementState::Empty
            | ArenaElementState::Nil
            | ArenaElementState::NoValue
            | ArenaElementState::Absent => Ok(SlotValue::Unavailable),
        }
    }

    #[inline]
    fn read_slot_scoped(
        &self,
        slot: ValueSlotId,
        _filter: SlotScopeFilter,
    ) -> Result<SlotValue, SlotError> {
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

/// Unit tests verifying `IndexedValueStore` transactional rollback, occurrence scope isolation,
/// hard capacity limits (`RT-02`), capability-token validation (`RT-01`, `RT-05`), and
/// `InfosetBuilderView` / `SemanticValueView` parity with the general infoset parser.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::infoset::InfosetEvent;
    use crate::types::QName;

    /// Verifies slot bounds checking, nested checkpoint commit/rollback, LIFO token enforcement,
    /// bounded undo journal exhaustion without heap reallocation, cross-store rejection, and
    /// generation invalidation across `reset()`.
    #[test]
    fn test_indexed_value_store_transactions_errors_and_reset() {
        // Arrange: create a 3-slot store capped at 4 undo records and verify initial bounds.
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

        // Seed baseline slot and cursor state outside any speculative transaction.
        store
            .write(ValueSlotId(0), CompactScalar::Unsigned(42))
            .unwrap();
        store.set_occurs_index(2);
        store.set_bit_pos(32);

        // Act: open outer and inner checkpoints, commit inner, then roll back outer.
        // Committing the inner checkpoint merges its writes into the outer transaction's undo log
        // without discarding records until the outermost transaction commits.
        let cp_outer = store.checkpoint().unwrap();
        store
            .write(ValueSlotId(0), CompactScalar::Signed(-7))
            .unwrap();
        store
            .write(ValueSlotId(1), CompactScalar::Bool(true))
            .unwrap();
        store.set_occurs_index(9);
        store.set_bit_pos(96);

        // Open nested inner checkpoint and overwrite slot 1, then commit inner.
        let cp_inner = store.checkpoint().unwrap();
        store
            .write(ValueSlotId(1), CompactScalar::Bool(false))
            .unwrap();
        store.commit(cp_inner).unwrap();
        assert_eq!(
            store.read_slot(ValueSlotId(1)),
            Ok(SlotValue::Value(CompactScalar::Bool(false)))
        );

        // Assert: rolling back outer restores slot values (including committed inner change) AND cursor metadata.
        store.rollback(cp_outer).unwrap();
        assert_eq!(
            store.read_slot(ValueSlotId(0)),
            Ok(SlotValue::Value(CompactScalar::Unsigned(42)))
        );
        assert_eq!(store.read_slot(ValueSlotId(1)), Ok(SlotValue::Unavailable));
        assert_eq!(store.occurs_index(), 2);
        assert_eq!(store.current_bit_pos(), 32);

        // Assert: out-of-order commit on outer checkpoint while inner transaction is open must fail
        // and return the unused checkpoint token intact (`RT-05`) so both frames can unwind cleanly.
        let cp_out = store.checkpoint().unwrap();
        let cp_in = store.checkpoint().unwrap();
        let err = store.commit(cp_out).unwrap_err();
        assert_eq!(err.0, SlotError::InvalidCheckpoint);
        let cp_out_returned = err.1;
        store.rollback(cp_in).unwrap();
        store.rollback(cp_out_returned).unwrap();

        // Assert: exhausting bounded undo journal returns JournalExhausted atomically without reallocating or mutating.
        // Four writes consume the entire 4-entry undo journal; the fifth write and any nested push_scope fail.
        let cp_bound = store.checkpoint().unwrap();
        let log_cap = store.undo_log.capacity();
        for _ in 0..4 {
            store
                .write(ValueSlotId(2), CompactScalar::Unsigned(1))
                .unwrap();
        }
        assert_eq!(
            store.write(ValueSlotId(2), CompactScalar::Unsigned(2)),
            Err(SlotError::JournalExhausted)
        );
        // Verify the failed 5th write left slot 2 at its 4th value and did not grow `undo_log`.
        assert_eq!(
            store.read_slot(ValueSlotId(2)),
            Ok(SlotValue::Value(CompactScalar::Unsigned(1)))
        );
        assert_eq!(store.undo_log.capacity(), log_cap);
        assert!(store.push_scope(2).is_err());
        store.rollback(cp_bound).unwrap();

        // Advance transaction ID counter before cloning to test stale/cross-store token checks.
        let cp_first = store.checkpoint().unwrap();
        store.commit(cp_first).unwrap();
        let cp_second = store.checkpoint().unwrap();
        store.commit(cp_second).unwrap();

        // Assert: cross-store and cloned-store checkpoints must be rejected and return the unused token.
        // Clones receive a distinct `store_id` and fresh transaction state, preventing cross-contamination.
        let mut clone_store = store.clone();
        let cp_orig = store.checkpoint().unwrap();
        let cp_clone = clone_store.checkpoint().unwrap();
        let (err_cross, cp_clone_ret) = store.commit(cp_clone).unwrap_err();
        assert_eq!(err_cross, SlotError::InvalidCheckpoint);
        clone_store.commit(cp_clone_ret).unwrap();
        let (err_cross2, cp_orig_ret) = clone_store.rollback(cp_orig).unwrap_err();
        assert_eq!(err_cross2, SlotError::InvalidCheckpoint);
        store.commit(cp_orig_ret).unwrap();

        // Assert: reset increments generation and invalidates prior tokens even if tx_id/depth align.
        let cp_pre_reset = store.checkpoint().unwrap();
        store.set_occurs_index(7);
        store.set_bit_pos(64);
        store.reset();
        let cp_post_reset = store.checkpoint().unwrap();
        let (err_reset, _) = store.rollback(cp_pre_reset).unwrap_err();
        assert_eq!(err_reset, SlotError::InvalidCheckpoint);
        store.commit(cp_post_reset).unwrap();

        // Assert: final reset clears slots and cursor state while preserving slot vector capacity.
        let slots_cap = store.slots.capacity();
        store.reset();
        assert_eq!(store.slots.capacity(), slots_cap);
        assert_eq!(store.occurs_index(), 1);
        assert_eq!(store.current_bit_pos(), 0);
        assert_eq!(store.read_slot(ValueSlotId(0)), Ok(SlotValue::Unavailable));
    }

    /// Verifies runtime occurrence scoping (`push_scope`/`pop_scope`), `CurrentScopeOnly` vs
    /// `AnyActive` visibility, provenance tracking (`ScopeId`, `occurs_index`), LIFO scope-pop
    /// guards, and transactional rollback of scopes and `scope_saved` entries.
    #[test]
    fn test_indexed_value_store_occurrence_scoping_and_out_of_order_guards() {
        // Arrange: populate an outer root-scoped slot before entering occurrence scopes.
        let mut store = IndexedValueStore::with_capacity(2);
        let outer_slot = ValueSlotId(0);
        let item_slot = ValueSlotId(1);
        store
            .write(outer_slot, CompactScalar::Unsigned(99))
            .unwrap();

        // Act & Assert: occurrence 1 writes item_slot inside scope 1; outer_slot remains visible
        // under `AnyActive` but hidden under `CurrentScopeOnly`.
        let sc1 = store.push_scope(1).unwrap();
        assert_ne!(sc1.scope_id(), ScopeId::ROOT);
        assert_eq!(store.current_scope(), sc1.scope_id());
        store.write(item_slot, CompactScalar::Unsigned(11)).unwrap();
        // Root-scoped slot remains visible globally via `read_slot`, but masked in `read_slot_in_current_scope`.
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
        // Verify shared consumer `read_non_negative_usize` reads the scoped slot seamlessly.
        assert_eq!(read_non_negative_usize(&store, item_slot), Ok(Some(11)));

        // Assert: nested scope 2 cannot pop outer scope 1 out of order; returned token still works in LIFO order.
        let sc2 = store.push_scope(2).unwrap();
        store.write(item_slot, CompactScalar::Unsigned(22)).unwrap();
        let prov2 = store.read_slot_with_provenance(item_slot).unwrap();
        assert_eq!(prov2.occurs_index, 2);
        assert_eq!(prov2.scope, sc2.scope_id());
        // Attempting to pop outer token `sc1` while `sc2` is active fails and preserves `sc1`.
        let (pop_err, sc1_returned) = store.pop_scope(sc1).unwrap_err();
        assert_eq!(pop_err, SlotError::InvalidScope);
        store.pop_scope(sc2).unwrap();
        // Popping scope 2 restores occurrence 1's value and provenance.
        let prov1 = store.read_slot_with_provenance(item_slot).unwrap();
        assert_eq!(prov1.value, SlotValue::Value(CompactScalar::Unsigned(11)));
        assert_eq!(prov1.occurs_index, 1);
        assert_eq!(prov1.scope, sc1_returned.scope_id());
        store.pop_scope(sc1_returned).unwrap();

        // Assert: next occurrence starts cleanly with no stale item_slot from occurrence 1.
        let sc3 = store.push_scope(2).unwrap();
        assert_eq!(store.read_slot(item_slot), Ok(SlotValue::Unavailable));
        store.pop_scope(sc3).unwrap();

        // Assert: scope opened inside transaction reverts on rollback even after mixed push/pop/writes.
        // Even though `sc_inner` was already popped before the rollback, the outer_slot overwrite
        // after popping is undone and root provenance is restored cleanly.
        let cp = store.checkpoint().unwrap();
        let sc_inner = store.push_scope(3).unwrap();
        store.write(outer_slot, CompactScalar::Signed(-5)).unwrap();
        store.pop_scope(sc_inner).unwrap();
        store.write(outer_slot, CompactScalar::Signed(7)).unwrap();
        assert_eq!(read_non_negative_usize(&store, outer_slot), Ok(Some(7)));
        store.rollback(cp).unwrap();
        assert_eq!(store.current_scope(), ScopeId::ROOT);
        let restored = store.read_slot_with_provenance(outer_slot).unwrap();
        assert_eq!(
            restored.value,
            SlotValue::Value(CompactScalar::Unsigned(99))
        );
        assert_eq!(restored.occurs_index, 1);
        assert_eq!(restored.scope, ScopeId::ROOT);

        // Assert: speculative writes inside an already-open scope truncate `scope_saved` on rollback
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

    /// Verifies every hard `StoreLimits` cap (`max_scope_depth`, `max_scope_saved`, `max_tx_depth`)
    /// fails atomically with zero heap reallocation, stale scope tokens fail post-reset, and
    /// committing a transaction with an unclosed inner scope returns `SlotError::InvalidScope`.
    #[test]
    fn test_rt_store_limits_generation_tokens_and_provenance() {
        // Arrange: construct a tightly bounded store and capture initial buffer capacities.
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

        // Act & Assert: ScopeDepthExhausted (RT-02): third push fails atomically without reallocating.
        let s1 = store.push_scope(1).unwrap();
        let s2 = store.push_scope(2).unwrap();
        assert_eq!(store.push_scope(3), Err(SlotError::ScopeDepthExhausted));

        // Act & Assert: ScopeSavedExhausted (RT-02): second distinct slot write in non-root scope fails atomically.
        // Slot 0 consumes the single `max_scope_saved = 1` entry, so slot 1 cannot be saved and remains `Unavailable`.
        store
            .write(ValueSlotId(0), CompactScalar::Unsigned(10))
            .unwrap();
        assert_eq!(
            store.write(ValueSlotId(1), CompactScalar::Unsigned(20)),
            Err(SlotError::ScopeSavedExhausted)
        );
        assert_eq!(store.read_slot(ValueSlotId(1)), Ok(SlotValue::Unavailable));

        // Act & Assert: pop innermost scope and verify stale outer scope token fails post-reset (RT-01).
        store.pop_scope(s2).unwrap();
        let stale_scope = s1;
        store.reset();
        assert_eq!(
            store.pop_scope(stale_scope).unwrap_err().0,
            SlotError::InvalidScope
        );

        // Act & Assert: commit with unclosed inner scope fails with InvalidScope, and tx depth cap is enforced (RT-02, RT-05).
        // `sc_in_tx` remains open on the scope stack, preventing premature commit of `cp1`.
        let cp1 = store.checkpoint().unwrap();
        let sc_in_tx = store.push_scope(4).unwrap();
        assert_eq!(store.commit(cp1).unwrap_err().0, SlotError::InvalidScope);
        // Clean up inner scope and reset before exercising the `max_tx_depth` cap.
        let _ = store.pop_scope(sc_in_tx);
        store.reset();
        let cp_a = store.checkpoint().unwrap();
        let cp_b = store.checkpoint().unwrap();
        assert_eq!(store.checkpoint(), Err(SlotError::TxDepthExhausted));
        store.commit(cp_b).unwrap();
        store.commit(cp_a).unwrap();

        // Assert: zero heap reallocations occurred across all boundary and error paths.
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

    /// Verifies `InfosetBuilderView` scalar extraction, `UnsupportedRepresentation` fallback for
    /// string elements, `Unavailable` for missing elements, parity between `InfosetBuilderView`
    /// and `IndexedValueStore` on `read_dispatch_int_key`, and propagation of `SlotError::LookupError`
    /// on invalid axis/parent navigation.
    #[test]
    fn test_infoset_builder_view_real_reads_and_validator_parity() {
        use crate::infoset::events::InfosetEventSink;

        // Arrange: build a minimal infoset `<pkt><tag>7</tag><txt>hi</txt></pkt>`.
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

        // Bind `./tag` (slot 0), `./missing` (slot 1), and `./txt` (slot 2) relative to `/pkt`.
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

        // Act & Assert: check scalar, missing, string fallback, and out-of-bounds slot reads.
        // `tag` maps to `Unsigned(7)`, `missing` to `Unavailable`, `txt` to `UnsupportedRepresentation`,
        // and slot 3 (beyond `bindings.len()`) to `InvalidSlot`.
        let tree_view = InfosetBuilderView::with_bindings(&builder, &bindings, 1, 8);
        assert_eq!(
            tree_view.read_slot(ValueSlotId(0)),
            Ok(SlotValue::Value(CompactScalar::Unsigned(7)))
        );
        assert_eq!(
            tree_view.read_slot(ValueSlotId(1)),
            Ok(SlotValue::Unavailable)
        );
        assert_eq!(
            tree_view.read_slot(ValueSlotId(2)),
            Ok(SlotValue::UnsupportedRepresentation)
        );
        assert_eq!(
            tree_view.read_slot(ValueSlotId(3)),
            Err(SlotError::InvalidSlot(ValueSlotId(3)))
        );

        // Act & Assert: verify validator store and tree view yield identical dispatch keys.
        let mut store = IndexedValueStore::with_capacity(1);
        store
            .write(ValueSlotId(0), CompactScalar::Unsigned(7))
            .unwrap();

        assert_eq!(
            read_dispatch_int_key(&tree_view, ValueSlotId(0)),
            read_dispatch_int_key(&store, ValueSlotId(0))
        );
        assert_eq!(
            read_dispatch_int_key(&tree_view, ValueSlotId(0)),
            Ok(Some(7))
        );

        // Assert: axis/navigation errors preserve Err(SlotError::LookupError) instead of Unavailable.
        // Both `parent::wrongRoot/tag` (mismatched parent name) and `../../tag` (above root) are invalid paths.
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
        assert_eq!(
            err_view.read_slot(ValueSlotId(0)),
            Err(SlotError::LookupError)
        );
        assert_eq!(
            err_view.read_slot(ValueSlotId(1)),
            Err(SlotError::LookupError)
        );
    }
}
