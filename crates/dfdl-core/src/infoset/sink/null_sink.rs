//! Zero-DOM streaming `NullInfosetSink` implementation for validation fallback.

extern crate alloc;
use alloc::vec::Vec;

use super::{LastChildSummary, ParseInfosetSink, SinkCheckpoint};
use crate::error::{DFDLError, DFDLResult};
use crate::infoset::events::{InfosetEvent, InfosetEventSink};
use crate::infoset::tree::{bare_local_name, path_step_from_qname};
use crate::infoset::value::DfdlValue;
use crate::types::{InfosetPath, PathStep, QName, StepTarget};
use dfdl_types::limits::ResourceLimits;
use dfdl_types::util::try_push;
use dfdl_types::{LimitKind, ParseKind};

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
/// with [`InfosetBuilder`](crate::infoset::InfosetBuilder).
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
                path.try_push_step(path_step_from_qname(rn, None))?;
            }
            return Ok(path);
        }
        for frame in &self.stack {
            path.try_push_step(path_step_from_qname(&frame.name, None))?;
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
