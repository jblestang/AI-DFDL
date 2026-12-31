//! Tree-backed and arena-backed `SemanticValueView` adapters.

extern crate alloc;
use alloc::string::String;

use super::view::{
    BoundSlotReading, CompactScalar, ScopeId, SemanticValueView, SlotError, SlotScopeFilter,
    SlotValue, ValueSlotId,
};
use crate::infoset::{
    ArenaElementState, ArenaValue, DfdlValue, ElementState, InfosetArena, InfosetArenaQueryExt,
    InfosetBuilder, InfosetBuilderQueryExt,
};
use crate::types::{InfosetPath, UnqualifiedPathStepPolicy};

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

/// Shared slot-resolution pipeline shared by [`InfosetBuilderView`] and [`InfosetArenaView`].
///
/// Validates `slot` bounds, rejects predicated paths with [`SlotValue::UnsupportedRepresentation`],
/// normalizes plain relative steps against `current_path`, detects self-references, and invokes
/// `lookup` with `(normalized_path, is_self_ref, binding)`.
#[inline]
fn resolve_bound_slot<F>(
    bindings: &[SlotBinding<'_>],
    slot: ValueSlotId,
    occurs_index: usize,
    lookup: F,
) -> Result<SlotValue, SlotError>
where
    F: FnOnce(&InfosetPath, bool, &SlotBinding<'_>) -> Result<SlotValue, SlotError>,
{
    let slot_idx = usize::try_from(slot.0).map_err(|_| SlotError::InvalidSlot(slot))?;
    let binding = bindings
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
            occurs_index,
        );
    lookup(&norm, is_self_ref, binding)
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
        resolve_bound_slot(
            self.bindings,
            slot,
            self.occurs_index,
            |norm, is_self_ref, binding| {
                let found = self
                    .builder
                    .find_element_with_policy_checked(
                        norm,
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
                    ElementState::Empty
                    | ElementState::Nil
                    | ElementState::NoValue
                    | ElementState::Absent => Ok(SlotValue::Unavailable),
                }
            },
        )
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
        resolve_bound_slot(
            self.bindings,
            slot,
            self.occurs_index,
            |norm, is_self_ref, binding| {
                let found = self
                    .arena
                    .find_node_with_policy_checked(
                        norm,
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
            },
        )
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

#[cfg(all(test, feature = "expr-parser"))]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::infoset::InfosetEvent;
    use crate::kernel::state::indexed_store::IndexedValueStore;
    use crate::kernel::state::view::read_dispatch_int_key;
    use crate::types::QName;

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
