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

mod arena_sink;
mod builder_sink;
pub mod null_sink;

pub use null_sink::{NullInfosetSink, NullSinkCheckpoint};

use crate::error::DFDLResult;
use crate::infoset::arena::{ArenaCheckpoint, InfosetArena};
use crate::infoset::events::{InfosetEvent, InfosetEventSink};
use crate::infoset::node_ref::InfosetNodeRef;
use crate::infoset::tree::{InfosetBuilder, InfosetCheckpoint};
use crate::infoset::value::DfdlValue;
use crate::types::{InfosetPath, QName};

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

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::String;
    use dfdl_types::limits::ResourceLimits;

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
