//! Streaming [`InfosetSource`] adapter flattening an [`InfosetDocument`].
//!
//! Normative reference: [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049), [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051), [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/).

extern crate alloc;
use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::events::{InfosetEvent, InfosetSource};
use crate::infoset::state::ElementState;
use crate::util::try_push;

use super::{InfosetDocument, InfosetElement, InfosetNode};

enum FlattenFrame<'a> {
    Enter(&'a InfosetElement),
    Exit(&'a InfosetElement),
}

fn try_enqueue_event(queue: &mut VecDeque<InfosetEvent>, event: InfosetEvent) -> DFDLResult<()> {
    queue.try_reserve(1).map_err(|_| {
        DFDLError::new(
            DFDLErrorKind::ImplementationLimit,
            "Out of memory buffering InfosetEvent",
        )
    })?;
    queue.push_back(event);
    Ok(())
}

/// Trait implementation for converting an [`InfosetDocument`] into an [`InfosetSource`] stream.
#[derive(Debug)]
pub struct InfosetTreeSource {
    events: VecDeque<InfosetEvent>,
}

impl InfosetTreeSource {
    /// Creates a streaming [`InfosetSource`] from an owned [`InfosetDocument`].
    pub fn from_document(doc: &InfosetDocument) -> DFDLResult<Self> {
        let mut events = VecDeque::new();
        try_enqueue_event(&mut events, InfosetEvent::StartDocument)?;

        if let Some(ref root) = doc.root {
            Self::flatten_element(root, &mut events)?;
        }

        try_enqueue_event(&mut events, InfosetEvent::EndDocument)?;

        Ok(Self { events })
    }

    /// Iteratively flattens an element subtree in pre-order DFS without recursion.
    fn flatten_element(
        root: &InfosetElement,
        events: &mut VecDeque<InfosetEvent>,
    ) -> DFDLResult<()> {
        let mut stack = Vec::new();
        try_push(&mut stack, FlattenFrame::Enter(root))?;

        while let Some(frame) = stack.pop() {
            match frame {
                FlattenFrame::Exit(elem) => {
                    try_enqueue_event(
                        events,
                        InfosetEvent::EndElement {
                            name: elem.name.clone(),
                        },
                    )?;
                }
                FlattenFrame::Enter(elem) => match elem.state {
                    ElementState::Value(ref val) => {
                        try_enqueue_event(
                            events,
                            InfosetEvent::SimpleValue {
                                name: elem.name.clone(),
                                value: val.clone(),
                            },
                        )?;
                    }
                    ElementState::Empty => {
                        try_enqueue_event(
                            events,
                            InfosetEvent::EmptyValue {
                                name: elem.name.clone(),
                            },
                        )?;
                    }
                    ElementState::Nil => {
                        try_enqueue_event(
                            events,
                            InfosetEvent::NilValue {
                                name: elem.name.clone(),
                            },
                        )?;
                    }
                    ElementState::Absent => {}
                    ElementState::NoValue => {
                        try_enqueue_event(
                            events,
                            InfosetEvent::StartElement {
                                name: elem.name.clone(),
                                is_nil: false,
                            },
                        )?;
                        try_push(&mut stack, FlattenFrame::Exit(elem))?;
                        for child in elem.children.iter().rev() {
                            match child {
                                InfosetNode::Element(ref sub) => {
                                    try_push(&mut stack, FlattenFrame::Enter(sub))?;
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

impl InfosetSource for InfosetTreeSource {
    fn next_event(&mut self) -> DFDLResult<Option<InfosetEvent>> {
        Ok(self.events.pop_front())
    }
}
