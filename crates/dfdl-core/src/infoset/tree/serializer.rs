//! Streaming [`InfosetSource`] adapter flattening an [`InfosetDocument`].

extern crate alloc;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::events::{InfosetEvent, InfosetSource};
use crate::infoset::state::ElementState;
use crate::util::try_push;
use super::{InfosetDocument, InfosetElement, InfosetNode};

/// Trait implementation for converting an [`InfosetDocument`] into an [`InfosetSource`] stream.
#[derive(Debug)]
pub struct InfosetTreeSource {
    events: Vec<InfosetEvent>,
    position: usize,
}

impl InfosetTreeSource {
    /// Creates a streaming [`InfosetSource`] from an owned [`InfosetDocument`].
    pub fn from_document(doc: &InfosetDocument) -> DFDLResult<Self> {
        let mut events = Vec::new();
        try_push(&mut events, InfosetEvent::StartDocument)?;

        if let Some(ref root) = doc.root {
            Self::flatten_element(root, &mut events)?;
        }

        try_push(&mut events, InfosetEvent::EndDocument)?;

        Ok(Self {
            events,
            position: 0,
        })
    }

    fn flatten_element(elem: &InfosetElement, events: &mut Vec<InfosetEvent>) -> DFDLResult<()> {
        match elem.state {
            ElementState::Value(ref val) => {
                try_push(
                    events,
                    InfosetEvent::SimpleValue {
                        name: elem.name.clone(),
                        value: val.clone(),
                    },
                )?;
            }
            ElementState::Empty => {
                try_push(
                    events,
                    InfosetEvent::EmptyValue {
                        name: elem.name.clone(),
                    },
                )?;
            }
            ElementState::Nil => {
                try_push(
                    events,
                    InfosetEvent::NilValue {
                        name: elem.name.clone(),
                    },
                )?;
            }
            ElementState::NoValue | ElementState::Absent => {
                try_push(
                    events,
                    InfosetEvent::StartElement {
                        name: elem.name.clone(),
                        is_nil: false,
                    },
                )?;
                for child in &elem.children {
                    match child {
                        InfosetNode::Element(ref sub) => Self::flatten_element(sub, events)?,
                    }
                }
                try_push(
                    events,
                    InfosetEvent::EndElement {
                        name: elem.name.clone(),
                    },
                )?;
            }
        }
        Ok(())
    }
}

impl InfosetSource for InfosetTreeSource {
    fn next_event(&mut self) -> DFDLResult<Option<InfosetEvent>> {
        if self.position < self.events.len() {
            let ev = self.events.get(self.position).cloned().ok_or_else(|| {
                DFDLError::new(DFDLErrorKind::Parse, "Infoset event index out of bounds")
            })?;
            self.position = self.position.saturating_add(1);
            Ok(Some(ev))
        } else {
            Ok(None)
        }
    }
}

