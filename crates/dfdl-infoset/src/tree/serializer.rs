//! Streaming `InfosetSource` adapter that flattens an owned `InfosetDocument` tree.
//!
//! # Architecture Role
//!
//! `InfosetTreeSource` bridges the materialized DOM-style `InfosetDocument` tree produced by
//! `InfosetBuilder` (or constructed in tests) back into the pull-based `InfosetSource` event
//! stream consumed by the DFDL unparser and XML/JSON infoset writers.
//!
//! # Key Invariants
//!
//! - **Pre-order DFS emission**: Events are emitted in document order wrapped by
//!   `InfosetEvent::StartDocument` and `InfosetEvent::EndDocument` (even when `doc.root` is
//!   `None`).
//! - **Iterative traversal**: Tree flattening uses an explicit LIFO work stack (`FlattenFrame`)
//!   rather than call-stack recursion, preventing stack overflow on deeply nested documents.
//! - **Owned event buffer**: `InfosetTreeSource::from_document` eagerly clones element names and
//!   scalar payloads into an owned `VecDeque<InfosetEvent>` so the resulting stream carries no
//!   lifetime borrow on the source `InfosetDocument`.
//! - **Panic-free allocation**: Queue and stack growth use `try_reserve` (`try_enqueue_event`
//!   and `try_push`), surfacing `DFDLErrorKind::ImplementationLimit` on OOM instead of panicking.
//! - **Infoset state mapping**: `ElementState::Absent` nodes emit no events; `Value`, `Empty`,
//!   and `Nil` emit leaf value events; and `NoValue` emits `StartElement` (setting `is_nil` from
//!   `elem.nil_attribute == Some(true)` and suppressing children when nilled per GFD-R-P.240 §4.2),
//!   child subtrees in occurrence order, and `EndElement`. Hidden-group filtering is not
//!   performed here—callers requiring stripped output should call
//!   `InfosetDocument::strip_hidden_in_place` prior to serialization.
//!
//! # Normative References (GFD-R-P.240)
//!
//! - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (The DFDL Information Set)
//! - [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050) ("No Value")
//! - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (Information Items: Document & Element)
//! - [DFDL 1.0 §4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570054) (DFDL Information Item Order)
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Element representation states)
//! - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nil value properties)
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)

extern crate alloc;
use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::events::{InfosetEvent, InfosetSource};
use crate::state::ElementState;
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_types::util::try_push;

use super::{InfosetDocument, InfosetElement, InfosetNode};

/// Explicit LIFO traversal frame used by `InfosetTreeSource::flatten_element`.
///
/// Represents the two-phase visit lifecycle of a node in iterative pre-order depth-first
/// traversal, replacing recursive call-stack frames with heap-allocated `FlattenFrame` entries.
enum FlattenFrame<'a> {
    /// Schedules inspection and opening emission for the borrowed `InfosetElement`.
    Enter(&'a InfosetElement),
    /// Schedules the closing `InfosetEvent::EndElement` after all descendants finish.
    Exit(&'a InfosetElement),
}

/// Fallibly appends a single `InfosetEvent` to the back of the FIFO queue.
///
/// Reserves capacity before pushing so out-of-memory conditions surface as a typed
/// `DFDLErrorKind::ImplementationLimit` rather than aborting in `no_std` + `alloc` builds.
///
/// # Arguments
///
/// - `queue`: Mutable `VecDeque<InfosetEvent>` buffer receiving the serialized event.
/// - `event`: Owned `InfosetEvent` to append at the tail of `queue`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::ImplementationLimit` if `VecDeque::try_reserve(1)` fails.
///
/// # Normative References
///
/// - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234)
fn try_enqueue_event(queue: &mut VecDeque<InfosetEvent>, event: InfosetEvent) -> DFDLResult<()> {
    // Enforce panic-free growth: reserve one slot before pushing to the deque.
    queue.try_reserve(1).map_err(|_| {
        DFDLError::new(
            DFDLErrorKind::ImplementationLimit,
            "Out of memory buffering InfosetEvent",
        )
    })?;
    queue.push_back(event);
    Ok(())
}

/// Pull-based `InfosetSource` adapter that streams events flattened from an `InfosetDocument`.
///
/// Materializes the entire document into an internal FIFO `VecDeque<InfosetEvent>` at
/// construction time (`InfosetTreeSource::from_document`), decoupling stream consumers from any
/// borrow of the original tree.
///
/// # Normative References
///
/// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049)
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
/// - [DFDL 1.0 §4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570054)
#[derive(Debug)]
pub struct InfosetTreeSource {
    /// Pre-flattened FIFO buffer of pending `InfosetEvent` items drained by `next_event`.
    events: VecDeque<InfosetEvent>,
}

impl InfosetTreeSource {
    /// Creates a streaming `InfosetTreeSource` by flattening a borrowed `InfosetDocument`.
    ///
    /// Always emits `InfosetEvent::StartDocument` followed by the pre-order DFS events of
    /// `doc.root` (if `Some`) and terminates with `InfosetEvent::EndDocument`. Elements with
    /// `ElementState::Absent` are omitted; `InfosetElement::is_hidden` is preserved as-is unless
    /// stripped on `doc` beforehand.
    ///
    /// # Arguments
    ///
    /// - `doc`: Borrowed `InfosetDocument` whose tree structure will be cloned into events.
    ///
    /// # Returns
    ///
    /// A populated `InfosetTreeSource` holding the complete event sequence ready for pull-based
    /// iteration via `InfosetSource::next_event`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::ImplementationLimit` if allocating space in the event queue or
    /// iterative traversal stack fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
    /// - [DFDL 1.0 §4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570054)
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
    pub fn from_document(doc: &InfosetDocument) -> DFDLResult<Self> {
        let mut events = VecDeque::new();
        // Every Infoset stream begins with `StartDocument`, even for an empty document (`root == None`).
        try_enqueue_event(&mut events, InfosetEvent::StartDocument)?;

        // Flatten the root element subtree when present; an unpopulated document emits only doc markers.
        if let Some(ref root) = doc.root {
            Self::flatten_element(root, &mut events)?;
        }

        // Terminate the event sequence with the matching `EndDocument` marker.
        try_enqueue_event(&mut events, InfosetEvent::EndDocument)?;

        Ok(Self { events })
    }

    /// Iteratively flattens an element subtree in pre-order DFS without call-stack recursion.
    ///
    /// Walks `root` and its descendants using a LIFO `Vec<FlattenFrame>` stack, mapping each
    /// element's `ElementState` to its streaming `InfosetEvent` representation in occurrence
    /// order.
    ///
    /// # Arguments
    ///
    /// - `root`: Root `InfosetElement` of the subtree to serialize.
    /// - `events`: Output FIFO `VecDeque<InfosetEvent>` appended in document traversal order.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::ImplementationLimit` if either the LIFO traversal stack (`try_push`)
    /// or the event queue (`try_enqueue_event`) fails to allocate.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
    /// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108)
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179)
    fn flatten_element(
        root: &InfosetElement,
        events: &mut VecDeque<InfosetEvent>,
    ) -> DFDLResult<()> {
        let mut stack = Vec::new();
        // Seed the explicit traversal stack with entry into the subtree root.
        try_push(&mut stack, FlattenFrame::Enter(root))?;

        // Drain frames in LIFO order until the entire subtree has been emitted.
        while let Some(frame) = stack.pop() {
            match frame {
                FlattenFrame::Exit(elem) => {
                    // All children of this complex container have been processed; emit closing tag.
                    try_enqueue_event(
                        events,
                        InfosetEvent::EndElement {
                            name: elem.name.clone(),
                        },
                    )?;
                }
                FlattenFrame::Enter(elem) => match elem.state {
                    ElementState::Value(ref val) => {
                        // Simple element with a concrete typed scalar payload.
                        try_enqueue_event(
                            events,
                            InfosetEvent::SimpleValue {
                                name: elem.name.clone(),
                                value: val.clone(),
                            },
                        )?;
                    }
                    ElementState::Empty => {
                        // Present simple element whose physical representation was empty.
                        try_enqueue_event(
                            events,
                            InfosetEvent::EmptyValue {
                                name: elem.name.clone(),
                            },
                        )?;
                    }
                    ElementState::Nil => {
                        // Explicitly nilled element (`xsi:nil="true"`); emits a leaf `NilValue`.
                        try_enqueue_event(
                            events,
                            InfosetEvent::NilValue {
                                name: elem.name.clone(),
                            },
                        )?;
                    }
                    // Absent occurrences are omitted from the serialized Infoset event stream.
                    ElementState::Absent => {}
                    ElementState::NoValue => {
                        // Complex container: propagate `xsi:nil="true"` and omit children when nilled
                        // per GFD-R-P.240 §4.2 (p. 21).
                        let is_nil = elem.nil_attribute == Some(true);
                        try_enqueue_event(
                            events,
                            InfosetEvent::StartElement {
                                name: elem.name.clone(),
                                is_nil,
                            },
                        )?;
                        // Push `Exit` before children so `EndElement` pops after the last child completes.
                        try_push(&mut stack, FlattenFrame::Exit(elem))?;
                        if !is_nil {
                            // Push children in reverse order so LIFO `pop()` visits them left-to-right.
                            for child in elem.children.iter().rev() {
                                match child {
                                    InfosetNode::Element(ref sub) => {
                                        try_push(&mut stack, FlattenFrame::Enter(sub))?;
                                    }
                                }
                            }
                        }
                    }
                },
            }
        }
        Ok(())
    }
}

/// Pull-based `InfosetSource` implementation draining the pre-flattened event buffer.
impl InfosetSource for InfosetTreeSource {
    /// Pops and yields the next `InfosetEvent` in pre-order document sequence.
    ///
    /// # Arguments
    ///
    /// - `&mut self`: Mutable reference to the buffered `InfosetTreeSource`.
    ///
    /// # Returns
    ///
    /// `Ok(Some(event))` while events remain in the FIFO queue, or `Ok(None)` once the stream
    /// is exhausted. Never returns `Err` because flattening already validated allocations in
    /// `InfosetTreeSource::from_document`.
    fn next_event(&mut self) -> DFDLResult<Option<InfosetEvent>> {
        // Consume from the front of the deque to preserve FIFO pre-order emission.
        Ok(self.events.pop_front())
    }
}
