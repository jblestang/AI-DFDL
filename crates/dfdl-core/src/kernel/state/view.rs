//! Core semantic value-slot types, read-only `SemanticValueView` trait, and shared consumers.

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
