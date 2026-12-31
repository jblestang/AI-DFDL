//! `ParseInfosetSink` implementation for tree-backed `InfosetBuilder`.

use super::{LastChildSummary, ParseInfosetSink, SinkCheckpoint};
use crate::error::DFDLResult;
use crate::infoset::events::InfosetEvent;
use crate::infoset::node_ref::InfosetNodeRef;
use crate::infoset::state::ElementState;
use crate::infoset::tree::{InfosetBuilder, InfosetBuilderQueryExt};
use crate::infoset::value::DfdlValue;
use crate::types::{InfosetPath, QName};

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
