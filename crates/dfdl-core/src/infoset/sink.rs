//! Unified streaming infoset sink abstraction (`ParseInfosetSink`) for `ParserEngine`.
//!
//! # Architecture Role
//!
//! Decouples `ParserEngine` from concrete infoset storage backends (inspired by Apache
//! Daffodil's `InfosetOutputter`), supporting three interchangeable `#![no_std]` backends
//! without duplicating parser framing, delimiter, nil, calendar, or backtracking semantics:
//!
//! - [`InfosetBuilder`] (**TreeSink**): full in-memory `InfosetDocument` supporting XPath
//!   expression evaluation and `dfdl:occursStopValue`.
//! - [`InfosetArena`] (**ArenaSink**): flat reusable arena with zero `InfosetDocument <-> Arena`
//!   conversion for expression-free general schemas (e.g., delimited CSV, escape schemes,
//!   unordered sequences, hidden groups, nils, and calendars).
//! - [`NullInfosetSink`] (**NullSink**): zero-DOM streaming sink discarding scalar payloads
//!   immediately while enforcing node/depth limits, rollback, and structural pairing — used as
//!   the 100% DFDL fallback backend for `ProtocolInspector`.
//!
//! # Normative References
//! - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (Infoset Information Items)
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Points of Uncertainty)
//! - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (Unordered Sequences)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)

extern crate alloc;
use alloc::vec::Vec;

use super::arena::{ArenaCheckpoint, ArenaElementState, ArenaValue, InfosetArena};
use super::events::{InfosetEvent, InfosetEventSink};
use super::node_ref::InfosetNodeRef;
use super::state::ElementState;
use super::tree::{bare_local_name, InfosetBuilder, InfosetBuilderQueryExt, InfosetCheckpoint};
use super::value::DfdlValue;
use crate::error::{DFDLError, DFDLResult};
use crate::types::{InfosetPath, PathStep, QName, StepTarget};
use dfdl_types::limits::ResourceLimits;
use dfdl_types::util::try_push;
use dfdl_types::{LimitKind, ParseKind};

/// Compact summary of the most recently pushed child element under the active parent container.
///
/// Captures only the structural flags inspected by `ParserEngine`'s `TreatAsAbsent`,
/// `TrailingEmptyStrict`, and empty-optional-complex checks so `ArenaSink` and `NullSink` never
/// materialize an `InfosetElement`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LastChildSummary {
    /// `true` when the element's state is `ElementState::Nil` (`ArenaElementState::Nil`).
    pub is_nil: bool,
    /// `true` when an explicit `xsi:nil` attribute is attached (`nil_attribute.is_some()`).
    pub has_nil_attribute: bool,
    /// `true` when the element has zero direct children.
    pub is_empty_children: bool,
    /// `true` when the element's state is `NoValue` or `Empty`.
    pub is_no_value_or_empty: bool,
    /// `true` when the element is a non-nil, un-nilled, zero-length empty `xs:string` or
    /// `xs:hexBinary` value (eligible for `emptyElementParsePolicy="treatAsAbsent"`).
    pub is_zero_len_empty_scalar: bool,
}

/// Snapshot watermark for [`NullInfosetSink`] backtracking across Points of Uncertainty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NullSinkCheckpoint {
    /// Open frame stack depth at checkpoint creation.
    stack_depth: usize,
    /// Child tag log length at checkpoint creation.
    tags_len: usize,
    /// Saved `child_count` of the innermost open parent (`0` if stack was empty).
    parent_child_count: usize,
    /// Saved `last_child` summary of the innermost open parent (or root slot if empty).
    last_child: Option<LastChildSummary>,
    /// Whether `has_root` was set at checkpoint creation.
    has_root: bool,
    /// Total node count accounted at checkpoint creation.
    total_nodes: usize,
    /// Last recorded `child_count` of the completed root element when closed.
    root_child_count: usize,
}

/// Unified `Copy` checkpoint handle covering every [`ParseInfosetSink`] backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SinkCheckpoint {
    /// Checkpoint from [`InfosetBuilder`].
    Tree(InfosetCheckpoint),
    /// Checkpoint from [`InfosetArena`].
    Arena(ArenaCheckpoint),
    /// Checkpoint from [`NullInfosetSink`].
    Null(NullSinkCheckpoint),
}

/// Open container frame tracked inside [`NullInfosetSink`].
#[derive(Debug, Clone)]
struct NullFrame {
    name: QName,
    child_count: usize,
    last_child: Option<LastChildSummary>,
}

/// Lightweight child tag stored solely for `count_child_occurrences_qname` parity inside
/// [`NullInfosetSink`] (no `DfdlValue`, `String`, or `InfosetElement` payload is retained).
#[derive(Debug, Clone)]
struct NullChildTag {
    depth: usize,
    name: QName,
    is_hidden: bool,
}

/// Zero-DOM streaming [`ParseInfosetSink`] for IPS/DPI validation fallback.
///
/// Discards all scalar `DfdlValue` payloads immediately while preserving exact `ResourceLimits`,
/// PoU checkpoint/rollback, `LastChildSummary`, `EndElement` pairing, and child-count parity
/// with [`InfosetBuilder`].
#[derive(Debug, Clone)]
pub struct NullInfosetSink {
    limits: ResourceLimits,
    stack: Vec<NullFrame>,
    child_tags: Vec<NullChildTag>,
    has_root: bool,
    root_name: Option<QName>,
    root_is_hidden: bool,
    root_child_count: usize,
    root_last_child: Option<LastChildSummary>,
    total_nodes: usize,
}

impl Default for NullInfosetSink {
    fn default() -> Self {
        Self::new()
    }
}

impl NullInfosetSink {
    /// Creates an empty `NullInfosetSink` with `ResourceLimits::default()`.
    #[inline]
    #[must_use]
    pub fn new() -> Self {
        Self::with_limits(ResourceLimits::default())
    }

    /// Creates an empty `NullInfosetSink` enforcing explicit `ResourceLimits`.
    #[inline]
    #[must_use]
    pub const fn with_limits(limits: ResourceLimits) -> Self {
        Self {
            limits,
            stack: Vec::new(),
            child_tags: Vec::new(),
            has_root: false,
            root_name: None,
            root_is_hidden: false,
            root_child_count: 0,
            root_last_child: None,
            total_nodes: 0,
        }
    }

    /// Returns total surviving nodes recorded during the current parse.
    #[inline]
    #[must_use]
    pub const fn node_count(&self) -> usize {
        self.total_nodes
    }

    /// Updates `child_count`, `last_child`, and `child_tags` for a newly inserted element.
    fn record_child(
        &mut self,
        name: &QName,
        is_hidden: bool,
        summary: LastChildSummary,
    ) -> DFDLResult<()> {
        let next_total = self.total_nodes.saturating_add(1);
        if !self.limits.check_infoset_nodes(next_total) {
            return Err(DFDLError::limit_static(
                LimitKind::InfosetNodes,
                "Infoset node count limit exceeded",
            ));
        }
        let depth = self.stack.len();
        if depth == 0 {
            if self.has_root {
                return Err(DFDLError::parse_static(
                    ParseKind::InputSourceError,
                    "NullInfosetSink already has a root element",
                ));
            }
            self.has_root = true;
            self.root_name = Some(name.clone());
            self.root_is_hidden = is_hidden;
            self.root_child_count = 0;
            self.root_last_child = Some(summary);
        } else {
            try_push(
                &mut self.child_tags,
                NullChildTag {
                    depth,
                    name: name.clone(),
                    is_hidden,
                },
            )?;
            if let Some(parent) = self.stack.last_mut() {
                parent.child_count = parent.child_count.saturating_add(1);
                parent.last_child = Some(summary);
            }
        }
        self.total_nodes = next_total;
        Ok(())
    }

    /// Updates the `last_child` location-length flag when `set_last_element_location` reports
    /// a non-zero bit length (disqualifying `TreatAsAbsent`).
    fn mark_last_non_zero_len(&mut self) {
        let target = if let Some(parent) = self.stack.last_mut() {
            parent.last_child.as_mut()
        } else {
            self.root_last_child.as_mut()
        };
        if let Some(last) = target {
            last.is_zero_len_empty_scalar = false;
        }
    }
}

impl InfosetEventSink for NullInfosetSink {
    #[inline]
    fn push_event(&mut self, event: InfosetEvent) -> DFDLResult<()> {
        ParseInfosetSink::push_event_with_hidden(self, event, false)
    }
}

/// Builds a `LastChildSummary` from a `DfdlValue` before discarding it.
#[inline]
fn summary_for_value(value: &DfdlValue, location: Option<(usize, usize)>) -> LastChildSummary {
    let is_empty_payload = match value {
        DfdlValue::String(s) => s.is_empty(),
        DfdlValue::HexBinary(b) => b.is_empty(),
        _ => false,
    };
    let is_zero_len = is_empty_payload && location.is_none_or(|(_, len)| len == 0);
    LastChildSummary {
        is_nil: false,
        has_nil_attribute: false,
        is_empty_children: true,
        is_no_value_or_empty: false,
        is_zero_len_empty_scalar: is_zero_len,
    }
}

/// Builds a `PathStep` from a `QName` matching `dfdl-core`'s `path_step_for_elem`.
fn step_from_qname(name: &QName, index_predicate: Option<usize>) -> PathStep {
    let clean_local = bare_local_name(&name.local_name);
    let target = if clean_local.len() == name.local_name.len() {
        StepTarget::QName(name.clone())
    } else if let Some(ref ns) = name.namespace {
        StepTarget::Clark {
            raw: alloc::format!("{{{}}}{}", ns.as_str(), clean_local),
            uri: alloc::string::String::from(ns.as_str()),
            local: alloc::string::String::from(clean_local),
        }
    } else {
        StepTarget::Unprefixed(alloc::string::String::from(clean_local))
    };
    PathStep {
        axis: crate::types::PathAxis::Child,
        target,
        index_predicate,
        predicate_expr: None,
        predicate_ast: None,
    }
}

/// Unified streaming sink trait driven by `ParserEngine` for tree, arena, and null validation.
pub trait ParseInfosetSink: InfosetEventSink {
    /// Resets sink contents in-place while retaining allocated capacities.
    fn sink_reset(&mut self);

    /// Captures a `Copy` checkpoint watermark for speculative backtracking (§9.2).
    fn sink_checkpoint(&self) -> SinkCheckpoint;

    /// Restores sink state to a checkpoint previously captured from the same sink type.
    fn sink_rollback(&mut self, cp: SinkCheckpoint);

    /// Opens a container element using a compiled `term_id` so schema-bound arenas keep
    /// `schema_uid` intact and skip `QName` cloning/interning.
    #[inline]
    fn start_element_term(
        &mut self,
        _term_id: u32,
        name: &QName,
        is_nil: bool,
        is_hidden: bool,
    ) -> DFDLResult<()> {
        self.push_event_with_hidden(
            InfosetEvent::StartElement {
                name: name.clone(),
                is_nil,
            },
            is_hidden,
        )
    }

    /// Closes the currently open container element using a compiled `term_id`.
    #[inline]
    fn end_element_term(&mut self, _term_id: u32, expected_name: &QName) -> DFDLResult<()> {
        self.sink_end_element(expected_name)
    }

    /// Appends a simple value element using a compiled `term_id` so schema-bound arenas keep
    /// `schema_uid` intact and skip `QName` cloning/interning.
    #[inline]
    fn push_simple_value_term(
        &mut self,
        _term_id: u32,
        name: &QName,
        value: DfdlValue,
        is_hidden: bool,
        location: Option<(usize, usize)>,
    ) -> DFDLResult<()> {
        self.push_simple_value_with_location(name.clone(), value, is_hidden, location)
    }

    /// Pushes a streaming [`InfosetEvent`] tagged with hidden-group origin (§14.5).
    fn push_event_with_hidden(&mut self, event: InfosetEvent, is_hidden: bool) -> DFDLResult<()>;

    /// Pushes a simple value element together with its optional `(start_bit, bit_length)` span.
    fn push_simple_value_with_location(
        &mut self,
        name: QName,
        value: DfdlValue,
        is_hidden: bool,
        location: Option<(usize, usize)>,
    ) -> DFDLResult<()>;

    /// Closes the currently open container element, validating `expected_name`.
    fn sink_end_element(&mut self, expected_name: &QName) -> DFDLResult<()>;

    /// Attaches `(start_bit, bit_length)` to the most recently inserted element.
    fn set_last_element_location(&mut self, start_bit: usize, bit_length: usize);

    /// Hints capacity for `additional` upcoming direct children under the active parent.
    fn reserve_current_children(&mut self, additional: usize);

    /// Returns the number of direct children under the active parent (or root when closed).
    fn current_child_count(&self) -> usize;

    /// Counts direct children matching `name` (namespace + bare local name) and `is_hidden`.
    fn count_child_occurrences_qname(&self, name: &QName, is_hidden: bool) -> usize;

    /// Returns structural metadata for the most recently appended element under the active parent.
    fn last_child_summary(&self) -> Option<LastChildSummary>;

    /// Stably reorders direct children from `start_index..` into `schema_names` order (§14.3).
    fn reorder_children_qname_from(
        &mut self,
        start_index: usize,
        schema_names: &[(Option<&str>, &str)],
    ) -> DFDLResult<()>;

    /// Strips all hidden-group (`is_hidden == true`) nodes in place (§14.5).
    fn try_strip_hidden_in_place(&mut self) -> DFDLResult<()>;

    /// Fallibly constructs the [`InfosetPath`] to the currently open element.
    fn try_current_path(&self) -> DFDLResult<InfosetPath>;

    /// Fallibly constructs the [`InfosetPath`], optionally appending `elem_name`.
    fn try_current_path_for_element(&self, elem_name: Option<&str>) -> DFDLResult<InfosetPath>;

    /// Returns the underlying [`InfosetBuilder`] when backed by a full tree (for XPath / stopValue).
    #[inline]
    fn as_tree_builder(&self) -> Option<&InfosetBuilder> {
        None
    }

    /// Returns the underlying [`InfosetArena`] when backed by a flat arena.
    #[inline]
    fn as_arena(&self) -> Option<&InfosetArena> {
        None
    }

    /// Returns a mutable reference to the underlying [`InfosetArena`] when backed by a flat arena.
    #[inline]
    fn as_arena_mut(&mut self) -> Option<&mut InfosetArena> {
        None
    }

    /// Returns a unified zero-copy [`InfosetNodeRef`] to the most recently appended child element.
    #[inline]
    fn last_child_node_ref(&self) -> Option<InfosetNodeRef<'_>> {
        None
    }
}

impl ParseInfosetSink for InfosetBuilder {
    #[inline]
    fn sink_reset(&mut self) {
        self.reset();
    }

    #[inline]
    fn sink_checkpoint(&self) -> SinkCheckpoint {
        SinkCheckpoint::Tree(self.checkpoint())
    }

    #[inline]
    fn sink_rollback(&mut self, cp: SinkCheckpoint) {
        if let SinkCheckpoint::Tree(inner) = cp {
            self.rollback(inner);
        }
    }

    #[inline]
    fn push_event_with_hidden(&mut self, event: InfosetEvent, is_hidden: bool) -> DFDLResult<()> {
        InfosetBuilder::push_event_with_hidden(self, event, is_hidden)
    }

    #[inline]
    fn push_simple_value_with_location(
        &mut self,
        name: QName,
        value: DfdlValue,
        is_hidden: bool,
        location: Option<(usize, usize)>,
    ) -> DFDLResult<()> {
        InfosetBuilder::push_simple_value_with_location(self, name, value, is_hidden, location)
    }

    #[inline]
    fn sink_end_element(&mut self, expected_name: &QName) -> DFDLResult<()> {
        self.end_element(expected_name)
    }

    #[inline]
    fn set_last_element_location(&mut self, start_bit: usize, bit_length: usize) {
        InfosetBuilder::set_last_element_location(self, start_bit, bit_length);
    }

    #[inline]
    fn reserve_current_children(&mut self, additional: usize) {
        InfosetBuilder::reserve_current_children(self, additional);
    }

    #[inline]
    fn current_child_count(&self) -> usize {
        InfosetBuilder::current_child_count(self)
    }

    #[inline]
    fn count_child_occurrences_qname(&self, name: &QName, is_hidden: bool) -> usize {
        InfosetBuilder::count_child_occurrences_qname(self, name, is_hidden)
    }

    #[inline]
    fn last_child_summary(&self) -> Option<LastChildSummary> {
        let e = self.last_child_element()?;
        let is_zero_len = !e.state.is_nil()
            && e.nil_attribute.is_none()
            && e.location.is_none_or(|(_, len)| len == 0)
            && (matches!(
                e.state,
                ElementState::Value(DfdlValue::String(ref s)) if s.is_empty()
            ) || matches!(
                e.state,
                ElementState::Value(DfdlValue::HexBinary(ref b)) if b.is_empty()
            ));
        Some(LastChildSummary {
            is_nil: e.state.is_nil(),
            has_nil_attribute: e.nil_attribute.is_some(),
            is_empty_children: e.children.is_empty(),
            is_no_value_or_empty: matches!(e.state, ElementState::NoValue | ElementState::Empty),
            is_zero_len_empty_scalar: is_zero_len,
        })
    }

    #[inline]
    fn reorder_children_qname_from(
        &mut self,
        start_index: usize,
        schema_names: &[(Option<&str>, &str)],
    ) -> DFDLResult<()> {
        InfosetBuilder::reorder_children_qname_from(self, start_index, schema_names);
        Ok(())
    }

    #[inline]
    fn try_strip_hidden_in_place(&mut self) -> DFDLResult<()> {
        InfosetBuilder::try_strip_hidden_in_place(self)
    }

    #[inline]
    fn try_current_path(&self) -> DFDLResult<InfosetPath> {
        InfosetBuilderQueryExt::try_current_path(self)
    }

    #[inline]
    fn try_current_path_for_element(&self, elem_name: Option<&str>) -> DFDLResult<InfosetPath> {
        InfosetBuilderQueryExt::try_current_path_for_element(self, elem_name)
    }

    #[inline]
    fn as_tree_builder(&self) -> Option<&InfosetBuilder> {
        Some(self)
    }

    #[inline]
    fn last_child_node_ref(&self) -> Option<InfosetNodeRef<'_>> {
        self.last_child_element().map(InfosetNodeRef::Tree)
    }
}

impl ParseInfosetSink for InfosetArena {
    #[inline]
    fn sink_reset(&mut self) {
        self.reset();
    }

    #[inline]
    fn sink_checkpoint(&self) -> SinkCheckpoint {
        SinkCheckpoint::Arena(self.checkpoint())
    }

    #[inline]
    fn sink_rollback(&mut self, cp: SinkCheckpoint) {
        if let SinkCheckpoint::Arena(inner) = cp {
            self.rollback(inner);
        }
    }

    #[inline]
    fn start_element_term(
        &mut self,
        term_id: u32,
        name: &QName,
        is_nil: bool,
        is_hidden: bool,
    ) -> DFDLResult<()> {
        let name_id = crate::infoset::ArenaNameId(term_id);
        if self.schema_uid() != 0 && self.name(name_id).is_some() {
            self.start_element_id(name_id, is_hidden, is_nil.then_some(true))?;
            Ok(())
        } else {
            self.start_element(name.clone(), is_hidden, is_nil.then_some(true))?;
            Ok(())
        }
    }

    #[inline]
    fn end_element_term(&mut self, term_id: u32, expected_name: &QName) -> DFDLResult<()> {
        let name_id = crate::infoset::ArenaNameId(term_id);
        if self.schema_uid() != 0 && self.name(name_id).is_some() {
            self.end_element_id(name_id)?;
            Ok(())
        } else {
            self.end_element(expected_name)?;
            Ok(())
        }
    }

    #[inline]
    fn push_simple_value_term(
        &mut self,
        term_id: u32,
        name: &QName,
        value: DfdlValue,
        is_hidden: bool,
        location: Option<(usize, usize)>,
    ) -> DFDLResult<()> {
        let name_id = crate::infoset::ArenaNameId(term_id);
        if self.schema_uid() != 0 && self.name(name_id).is_some() {
            self.push_simple_value_id(name_id, &value, is_hidden, location)?;
            Ok(())
        } else {
            self.push_simple_value(name.clone(), &value, is_hidden, location)?;
            Ok(())
        }
    }

    #[inline]
    fn push_event_with_hidden(&mut self, event: InfosetEvent, is_hidden: bool) -> DFDLResult<()> {
        InfosetArena::push_event_with_hidden(self, event, is_hidden)
    }

    #[inline]
    fn push_simple_value_with_location(
        &mut self,
        name: QName,
        value: DfdlValue,
        is_hidden: bool,
        location: Option<(usize, usize)>,
    ) -> DFDLResult<()> {
        self.push_simple_value(name, &value, is_hidden, location)?;
        Ok(())
    }

    #[inline]
    fn sink_end_element(&mut self, expected_name: &QName) -> DFDLResult<()> {
        self.end_element(expected_name)?;
        Ok(())
    }

    #[inline]
    fn set_last_element_location(&mut self, start_bit: usize, bit_length: usize) {
        InfosetArena::set_last_element_location(self, start_bit, bit_length);
    }

    #[inline]
    fn reserve_current_children(&mut self, additional: usize) {
        let _ = self.reserve_additional(additional, 0);
    }

    #[inline]
    fn current_child_count(&self) -> usize {
        InfosetArena::current_child_count(self)
    }

    #[inline]
    fn count_child_occurrences_qname(&self, name: &QName, is_hidden: bool) -> usize {
        InfosetArena::count_child_occurrences_qname(self, name, is_hidden)
    }

    #[inline]
    fn last_child_summary(&self) -> Option<LastChildSummary> {
        let id = self.last_child_id()?;
        let n = self.node(id)?;
        let is_nil = matches!(n.state, ArenaElementState::Nil);
        let has_nil_attribute = n.nil_attribute().is_some();
        let is_zero_len = !is_nil
            && !has_nil_attribute
            && n.location().is_none_or(|(_, len)| len == 0)
            && matches!(
                n.state,
                ArenaElementState::Value(ArenaValue::String(sp))
                    | ArenaElementState::Value(ArenaValue::HexBinary(sp))
                    if sp.len == 0
            );
        Some(LastChildSummary {
            is_nil,
            has_nil_attribute,
            is_empty_children: n.child_count == 0,
            is_no_value_or_empty: matches!(
                n.state,
                ArenaElementState::NoValue | ArenaElementState::Empty
            ),
            is_zero_len_empty_scalar: is_zero_len,
        })
    }

    #[inline]
    fn reorder_children_qname_from(
        &mut self,
        start_index: usize,
        schema_names: &[(Option<&str>, &str)],
    ) -> DFDLResult<()> {
        InfosetArena::reorder_children_qname_from(self, start_index, schema_names)
    }

    #[inline]
    fn try_strip_hidden_in_place(&mut self) -> DFDLResult<()> {
        InfosetArena::try_strip_hidden_in_place(self)
    }

    fn try_current_path(&self) -> DFDLResult<InfosetPath> {
        let stack = self.open_stack();
        let mut path = InfosetPath::with_capacity(stack.len().saturating_add(1), true);
        if stack.is_empty() {
            if let Some(root_id) = self.root() {
                if let Some(name) = self.node(root_id).and_then(|n| self.node_name(n)) {
                    path.try_push_step(step_from_qname(name, None))?;
                }
            }
            return Ok(path);
        }
        for (i, &nid) in stack.iter().enumerate() {
            let Some(node) = self.node(nid) else {
                break;
            };
            let Some(name) = self.node_name(node) else {
                break;
            };
            let prev_count = if i > 0 {
                stack.get(i.saturating_sub(1)).map_or(0, |&pid| {
                    self.children(pid)
                        .take_while(|&(cid, _)| cid != nid)
                        .filter(|(_, c)| {
                            self.node_name(c).is_some_and(|cq| {
                                cq.local_name == name.local_name && cq.namespace == name.namespace
                            })
                        })
                        .count()
                })
            } else {
                0
            };
            path.try_push_step(step_from_qname(
                name,
                (prev_count > 0).then_some(prev_count.saturating_add(1)),
            ))?;
        }
        Ok(path)
    }

    fn try_current_path_for_element(&self, elem_name: Option<&str>) -> DFDLResult<InfosetPath> {
        let mut path = self.try_current_path()?;
        let root_closed = self.root().is_some() && self.open_stack().is_empty();
        if !root_closed {
            if let Some(name) = elem_name {
                let clean = bare_local_name(name);
                let matched_last = self.last_child_id().and_then(|id| {
                    let n = self.node(id)?;
                    let qn = self.node_name(n)?;
                    (bare_local_name(&qn.local_name) == clean).then_some(qn)
                });
                let step = if let Some(last_qn) = matched_last {
                    let occ_count = self.open_stack().last().map_or(1, |&pid| {
                        self.children(pid)
                            .filter(|(_, c)| {
                                self.node_name(c).is_some_and(|cq| {
                                    bare_local_name(&cq.local_name) == clean
                                        && cq.namespace == last_qn.namespace
                                })
                            })
                            .count()
                    });
                    step_from_qname(last_qn, (occ_count > 1).then_some(occ_count))
                } else {
                    PathStep {
                        axis: crate::types::PathAxis::Child,
                        target: StepTarget::Unprefixed(alloc::string::String::from(clean)),
                        index_predicate: None,
                        predicate_expr: None,
                        predicate_ast: None,
                    }
                };
                path.try_push_step(step)?;
            }
        }
        Ok(path)
    }

    #[inline]
    fn as_arena(&self) -> Option<&InfosetArena> {
        Some(self)
    }

    #[inline]
    fn as_arena_mut(&mut self) -> Option<&mut InfosetArena> {
        Some(self)
    }

    #[inline]
    fn last_child_node_ref(&self) -> Option<InfosetNodeRef<'_>> {
        self.last_child_id()
            .map(|id| InfosetNodeRef::Arena { arena: self, id })
    }
}

impl ParseInfosetSink for NullInfosetSink {
    #[inline]
    fn sink_reset(&mut self) {
        self.stack.clear();
        self.child_tags.clear();
        self.has_root = false;
        self.root_name = None;
        self.root_is_hidden = false;
        self.root_child_count = 0;
        self.root_last_child = None;
        self.total_nodes = 0;
    }

    #[inline]
    fn sink_checkpoint(&self) -> SinkCheckpoint {
        let (parent_child_count, last_child) = match self.stack.last() {
            Some(p) => (p.child_count, p.last_child),
            None => (self.root_child_count, self.root_last_child),
        };
        SinkCheckpoint::Null(NullSinkCheckpoint {
            stack_depth: self.stack.len(),
            tags_len: self.child_tags.len(),
            parent_child_count,
            last_child,
            has_root: self.has_root,
            total_nodes: self.total_nodes,
            root_child_count: self.root_child_count,
        })
    }

    #[inline]
    fn sink_rollback(&mut self, cp: SinkCheckpoint) {
        let SinkCheckpoint::Null(inner) = cp else {
            return;
        };
        self.stack.truncate(inner.stack_depth);
        self.child_tags.truncate(inner.tags_len);
        if let Some(p) = self.stack.last_mut() {
            p.child_count = inner.parent_child_count;
            p.last_child = inner.last_child;
        } else {
            self.root_last_child = inner.last_child;
            self.root_child_count = inner.root_child_count;
        }
        if !inner.has_root {
            self.has_root = false;
            self.root_name = None;
            self.root_is_hidden = false;
            self.root_child_count = 0;
            self.root_last_child = None;
        }
        self.total_nodes = inner.total_nodes;
    }

    fn push_event_with_hidden(&mut self, event: InfosetEvent, is_hidden: bool) -> DFDLResult<()> {
        match event {
            InfosetEvent::StartDocument | InfosetEvent::EndDocument => Ok(()),
            InfosetEvent::StartElement { name, is_nil } => {
                let next_depth = self.stack.len().saturating_add(1);
                if !self.limits.check_nesting(next_depth) {
                    return Err(DFDLError::limit_static(
                        LimitKind::NestingDepth,
                        "Infoset nesting depth limit exceeded",
                    ));
                }
                let summary = LastChildSummary {
                    is_nil,
                    has_nil_attribute: is_nil,
                    is_empty_children: true,
                    is_no_value_or_empty: !is_nil,
                    is_zero_len_empty_scalar: false,
                };
                self.record_child(&name, is_hidden, summary)?;
                try_push(
                    &mut self.stack,
                    NullFrame {
                        name,
                        child_count: 0,
                        last_child: None,
                    },
                )
            }
            InfosetEvent::EndElement { name } => self.sink_end_element(&name),
            InfosetEvent::SimpleValue { name, value } => {
                let summary = summary_for_value(&value, None);
                self.record_child(&name, is_hidden, summary)
            }
            InfosetEvent::EmptyValue { name } => {
                let summary = LastChildSummary {
                    is_nil: false,
                    has_nil_attribute: false,
                    is_empty_children: true,
                    is_no_value_or_empty: true,
                    is_zero_len_empty_scalar: false,
                };
                self.record_child(&name, is_hidden, summary)
            }
            InfosetEvent::NilValue { name } => {
                let summary = LastChildSummary {
                    is_nil: true,
                    has_nil_attribute: false,
                    is_empty_children: true,
                    is_no_value_or_empty: false,
                    is_zero_len_empty_scalar: false,
                };
                self.record_child(&name, is_hidden, summary)
            }
        }
    }

    #[inline]
    fn push_simple_value_with_location(
        &mut self,
        name: QName,
        value: DfdlValue,
        is_hidden: bool,
        location: Option<(usize, usize)>,
    ) -> DFDLResult<()> {
        let summary = summary_for_value(&value, location);
        self.record_child(&name, is_hidden, summary)
    }

    #[inline]
    fn sink_end_element(&mut self, expected_name: &QName) -> DFDLResult<()> {
        let closed = self.stack.pop().ok_or_else(|| {
            DFDLError::parse_static(ParseKind::InputSourceError, "Unexpected EndElement event")
        })?;
        if &closed.name != expected_name {
            return Err(DFDLError::parse_static(
                ParseKind::InputSourceError,
                "Mismatched EndElement event QName",
            ));
        }
        let closed_depth = self.stack.len().saturating_add(1);
        while self
            .child_tags
            .last()
            .is_some_and(|t| t.depth >= closed_depth)
        {
            self.child_tags.pop();
        }
        if self.stack.is_empty() {
            self.root_child_count = closed.child_count;
        }
        Ok(())
    }

    #[inline]
    fn set_last_element_location(&mut self, _start_bit: usize, bit_length: usize) {
        if bit_length > 0 {
            self.mark_last_non_zero_len();
        }
    }

    #[inline]
    fn reserve_current_children(&mut self, _additional: usize) {}

    #[inline]
    fn current_child_count(&self) -> usize {
        if let Some(p) = self.stack.last() {
            p.child_count
        } else if self.has_root {
            self.root_child_count
        } else {
            0
        }
    }

    fn count_child_occurrences_qname(&self, name: &QName, is_hidden: bool) -> usize {
        let target_local = bare_local_name(&name.local_name);
        if self.stack.is_empty() {
            return usize::from(
                self.has_root
                    && self.root_is_hidden == is_hidden
                    && self.root_name.as_ref().is_some_and(|rn| {
                        rn.namespace == name.namespace
                            && bare_local_name(&rn.local_name) == target_local
                    }),
            );
        }
        let cur_depth = self.stack.len();
        self.child_tags
            .iter()
            .filter(|t| {
                t.depth == cur_depth
                    && t.is_hidden == is_hidden
                    && t.name.namespace == name.namespace
                    && bare_local_name(&t.name.local_name) == target_local
            })
            .count()
    }

    #[inline]
    fn last_child_summary(&self) -> Option<LastChildSummary> {
        if let Some(p) = self.stack.last() {
            p.last_child
        } else {
            self.root_last_child
        }
    }

    #[inline]
    fn reorder_children_qname_from(
        &mut self,
        _start_index: usize,
        _schema_names: &[(Option<&str>, &str)],
    ) -> DFDLResult<()> {
        Ok(())
    }

    #[inline]
    fn try_strip_hidden_in_place(&mut self) -> DFDLResult<()> {
        Ok(())
    }

    fn try_current_path(&self) -> DFDLResult<InfosetPath> {
        let mut path = InfosetPath::with_capacity(self.stack.len().saturating_add(1), true);
        if self.stack.is_empty() {
            if let Some(ref rn) = self.root_name {
                path.try_push_step(step_from_qname(rn, None))?;
            }
            return Ok(path);
        }
        for frame in &self.stack {
            path.try_push_step(step_from_qname(&frame.name, None))?;
        }
        Ok(path)
    }

    fn try_current_path_for_element(&self, elem_name: Option<&str>) -> DFDLResult<InfosetPath> {
        let mut path = self.try_current_path()?;
        if !(self.has_root && self.stack.is_empty()) {
            if let Some(name) = elem_name {
                path.try_push_step(PathStep {
                    axis: crate::types::PathAxis::Child,
                    target: StepTarget::Unprefixed(alloc::string::String::from(bare_local_name(
                        name,
                    ))),
                    index_predicate: None,
                    predicate_expr: None,
                    predicate_ast: None,
                })?;
            }
        }
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::String;

    #[test]
    fn test_null_sink_limits_rollback_and_last_child_summary_parity() -> DFDLResult<()> {
        let q_root = QName::local("root");
        let q_s = QName::local("s");
        let q_n = QName::local("n");

        let mut tree = InfosetBuilder::new();
        let mut arena = InfosetArena::new();
        let mut null_sink = NullInfosetSink::new();

        for s in [
            &mut tree as &mut dyn ParseInfosetSink,
            &mut arena as &mut dyn ParseInfosetSink,
            &mut null_sink as &mut dyn ParseInfosetSink,
        ] {
            s.sink_reset();
            s.push_event(InfosetEvent::StartDocument)?;
            s.push_event_with_hidden(
                InfosetEvent::StartElement {
                    name: q_root.clone(),
                    is_nil: false,
                },
                false,
            )?;
            s.push_simple_value_with_location(
                q_s.clone(),
                DfdlValue::String(String::new()),
                false,
                Some((0, 0)),
            )?;
            assert!(s
                .last_child_summary()
                .is_some_and(|sum| sum.is_zero_len_empty_scalar));
            let cp = s.sink_checkpoint();
            s.push_event_with_hidden(InfosetEvent::NilValue { name: q_n.clone() }, false)?;
            assert!(s.last_child_summary().is_some_and(|sum| sum.is_nil));
            assert!(s
                .last_child_summary()
                .is_some_and(|sum| !sum.has_nil_attribute));
            assert_eq!(s.current_child_count(), 2);
            s.sink_rollback(cp);
            s.push_event_with_hidden(
                InfosetEvent::StartElement {
                    name: q_n.clone(),
                    is_nil: true,
                },
                false,
            )?;
            s.sink_end_element(&q_n)?;
            assert!(s.last_child_summary().is_some_and(|sum| sum.is_nil));
            assert!(s
                .last_child_summary()
                .is_some_and(|sum| sum.has_nil_attribute));
            s.sink_rollback(cp);
            assert_eq!(s.current_child_count(), 1);
            assert_eq!(s.count_child_occurrences_qname(&q_s, false), 1);
            assert!(s
                .last_child_summary()
                .is_some_and(|sum| sum.is_zero_len_empty_scalar));
            s.sink_end_element(&q_root)?;
            s.push_event(InfosetEvent::EndDocument)?;
        }

        // Limits enforced cleanly on `NullInfosetSink`.
        let mut limited = NullInfosetSink::with_limits(ResourceLimits {
            max_infoset_nodes: 1,
            ..ResourceLimits::default()
        });
        limited.push_event(InfosetEvent::StartElement {
            name: q_root.clone(),
            is_nil: false,
        })?;
        assert_eq!(
            limited
                .push_simple_value_with_location(q_s, DfdlValue::Int(1), false, None)
                .err()
                .map(|e| e.kind),
            Some(dfdl_types::error::DFDLErrorKind::ImplementationLimit)
        );
        Ok(())
    }

    #[test]
    fn test_arena_try_current_path_matches_builder_for_open_array_items() -> DFDLResult<()> {
        let q_root = QName::local("root");
        let q_item = QName::local("item");
        let q_child = QName::local("child");
        let mut tree = InfosetBuilder::new();
        let mut arena = InfosetArena::new();

        tree.push_event_with_hidden(
            InfosetEvent::StartElement {
                name: q_root.clone(),
                is_nil: false,
            },
            false,
        )?;
        arena.push_event_with_hidden(
            InfosetEvent::StartElement {
                name: q_root.clone(),
                is_nil: false,
            },
            false,
        )?;
        assert_eq!(
            ParseInfosetSink::try_current_path(&tree)?,
            ParseInfosetSink::try_current_path(&arena)?
        );

        for expected_idx in [None, Some(2usize), Some(3usize)] {
            tree.push_event_with_hidden(
                InfosetEvent::StartElement {
                    name: q_item.clone(),
                    is_nil: false,
                },
                false,
            )?;
            arena.push_event_with_hidden(
                InfosetEvent::StartElement {
                    name: q_item.clone(),
                    is_nil: false,
                },
                false,
            )?;
            let tp = ParseInfosetSink::try_current_path(&tree)?;
            let ap = ParseInfosetSink::try_current_path(&arena)?;
            assert_eq!(tp, ap);
            assert_eq!(
                ap.last_step().and_then(|s| s.index_predicate),
                expected_idx,
                "open array occurrence predicate mismatch"
            );

            tree.push_simple_value_with_location(q_child.clone(), DfdlValue::Int(1), false, None)?;
            arena.push_simple_value_with_location(
                q_child.clone(),
                DfdlValue::Int(1),
                false,
                None,
            )?;
            assert_eq!(
                ParseInfosetSink::try_current_path_for_element(&tree, Some("child"))?,
                ParseInfosetSink::try_current_path_for_element(&arena, Some("child"))?
            );
            tree.sink_end_element(&q_item)?;
            arena.sink_end_element(&q_item)?;
        }
        tree.sink_end_element(&q_root)?;
        arena.sink_end_element(&q_root)?;
        Ok(())
    }
}
