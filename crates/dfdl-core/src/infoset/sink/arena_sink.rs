//! `ParseInfosetSink` implementation for flat arena-backed `InfosetArena`.

use super::{LastChildSummary, ParseInfosetSink, SinkCheckpoint};
use crate::error::DFDLResult;
use crate::infoset::arena::{ArenaElementState, ArenaValue, InfosetArena};
use crate::infoset::events::InfosetEvent;
use crate::infoset::node_ref::InfosetNodeRef;
use crate::infoset::tree::{bare_local_name, path_step_from_qname};
use crate::infoset::value::DfdlValue;
use crate::types::{InfosetPath, PathStep, QName, StepTarget};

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
                    path.try_push_step(path_step_from_qname(name, None))?;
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
            path.try_push_step(path_step_from_qname(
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
                    path_step_from_qname(last_qn, (occ_count > 1).then_some(occ_count))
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
