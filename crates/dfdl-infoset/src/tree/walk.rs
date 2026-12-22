//! Iterative traversal, node-counting, and hidden-element stripping for `InfosetDocument`.
//!
//! # Architecture Role
//! Implements tree-wide structural operations on `InfosetDocument` within `dfdl_infoset::tree`
//! (`#![no_std]` + `alloc`). During parsing, elements instantiated via `dfdl:hiddenGroupRef` are
//! tagged with `is_hidden = true` and retained in the internal Infoset so DFDL/XPath
//! expressions can reference them. Before emitting the public DFDL Infoset, the stripping
//! helpers here remove hidden subtrees and keep `InfosetDocument::total_nodes` synchronized.
//!
//! # Key Invariants
//! - All traversals use explicit heap-allocated work stacks with fallible `try_push` growth
//!   (zero call-stack recursion, preventing stack overflow on deeply nested Infosets).
//! - `count_nodes_in_elem` counts every reachable `InfosetElement` (visible or hidden) using
//!   saturating arithmetic so deep or huge trees cannot overflow `usize`.
//! - `has_hidden_elements` detects any `is_hidden == true` element in depth-first pre-order,
//!   enabling zero-work fast paths when no hidden groups are present.
//! - `strip_hidden_from_elem` clones only scalar element metadata (never recursive `children`),
//!   guaranteeing **O(N)** time and memory (eliminating the prior $\Theta(2^D)$ cloning bug).
//! - Stripping an element with `is_hidden == true` prunes its entire descendant subtree and
//!   preserves schema occurrence order among surviving siblings.
//!
//! # Normative References (GFD-R-P.240)
//! - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (Information Items: Document & Element)
//! - [DFDL 1.0 §4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570054) (DFDL Information Item Order)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_types::util::{try_extend_from_slice, try_push};

use crate::calendar::{CalendarDate, CalendarDateTime, CalendarTime};
use crate::state::ElementState;
use crate::value::DfdlValue;

use super::{InfosetDocument, InfosetElement, InfosetNode};

/// Fallibly clones a UTF-8 string into a new `String` without aborting on OOM.
#[inline]
fn try_clone_string(s: &str) -> DFDLResult<String> {
    let mut out = String::new();
    out.try_reserve(s.len()).map_err(|_| {
        DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Out of memory cloning Infoset string",
        )
    })?;
    out.push_str(s);
    Ok(out)
}

/// Fallibly clones an `ElementState` without aborting on OOM.
fn try_clone_element_state(state: &ElementState) -> DFDLResult<ElementState> {
    Ok(match state {
        ElementState::Value(v) => ElementState::Value(match v {
            DfdlValue::String(s) => DfdlValue::String(try_clone_string(s)?),
            DfdlValue::Int(x) => DfdlValue::Int(*x),
            DfdlValue::Long(x) => DfdlValue::Long(*x),
            DfdlValue::Short(x) => DfdlValue::Short(*x),
            DfdlValue::Byte(x) => DfdlValue::Byte(*x),
            DfdlValue::UnsignedLong(x) => DfdlValue::UnsignedLong(*x),
            DfdlValue::UnsignedInt(x) => DfdlValue::UnsignedInt(*x),
            DfdlValue::UnsignedShort(x) => DfdlValue::UnsignedShort(*x),
            DfdlValue::UnsignedByte(x) => DfdlValue::UnsignedByte(*x),
            DfdlValue::Boolean(x) => DfdlValue::Boolean(*x),
            DfdlValue::Float(x) => DfdlValue::Float(*x),
            DfdlValue::Double(x) => DfdlValue::Double(*x),
            DfdlValue::HexBinary(b) => {
                let mut out = Vec::new();
                try_extend_from_slice(&mut out, b)?;
                DfdlValue::HexBinary(out)
            }
            DfdlValue::DateTime(dt) => DfdlValue::DateTime(match dt {
                CalendarDateTime::Binary(b) => CalendarDateTime::Binary(*b),
                CalendarDateTime::Raw(r) => CalendarDateTime::try_parse_or_raw(r)?,
            }),
            DfdlValue::Date(d) => DfdlValue::Date(match d {
                CalendarDate::Binary(b) => CalendarDate::Binary(*b),
                CalendarDate::Raw(r) => CalendarDate::try_parse_or_raw(r)?,
            }),
            DfdlValue::Time(t) => DfdlValue::Time(match t {
                CalendarTime::Binary(b) => CalendarTime::Binary(*b),
                CalendarTime::Raw(r) => CalendarTime::try_parse_or_raw(r)?,
            }),
            DfdlValue::Decimal(s) => DfdlValue::Decimal(try_clone_string(s)?),
        }),
        ElementState::Empty => ElementState::Empty,
        ElementState::Nil => ElementState::Nil,
        ElementState::NoValue => ElementState::NoValue,
        ElementState::Absent => ElementState::Absent,
    })
}

/// Fallibly clones only an element's metadata and scalar state, starting with an empty `children` vector.
///
/// Avoids cloning `elem.children` so iterative tree projection runs in O(N) instead of $\Theta(2^D)$.
#[inline]
fn try_clone_elem_shallow(elem: &InfosetElement) -> DFDLResult<InfosetElement> {
    Ok(InfosetElement {
        name: elem.name.clone(),
        state: try_clone_element_state(&elem.state)?,
        children: Vec::new(),
        is_hidden: elem.is_hidden,
        nil_attribute: elem.nil_attribute,
        location: elem.location,
    })
}

/// Frame for iterative two-phase projection in `strip_hidden_from_elem`.
enum StripFrame<'a> {
    /// Schedules entry into a non-hidden source element.
    Enter(&'a InfosetElement),
    /// Marks completion of the top projected element on the `built` stack,
    /// attaching it to the enclosing projected parent if one exists.
    Exit,
}

impl InfosetDocument {
    /// Counts all `InfosetElement` nodes in the subtree rooted at `elem` (inclusive) iteratively.
    ///
    /// Traverses all child nodes regardless of `is_hidden` status using an explicit work stack
    /// (zero call-stack recursion) and `saturating_add` to prevent overflow.
    ///
    /// # Arguments
    /// - `elem`: Root `InfosetElement` of the subtree to count.
    ///
    /// # Returns
    /// Total number of element nodes in `elem`'s subtree (at least `1`, saturated at `usize::MAX`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
    #[doc(hidden)]
    pub fn count_nodes_in_elem(elem: &InfosetElement) -> usize {
        let mut count: usize = 0;
        let mut stack: Vec<&InfosetElement> = Vec::new();
        if try_push(&mut stack, elem).is_err() {
            return 1;
        }
        while let Some(curr) = stack.pop() {
            count = count.saturating_add(1);
            for child in &curr.children {
                match child {
                    InfosetNode::Element(ref sub) => {
                        if try_push(&mut stack, sub).is_err() {
                            return count;
                        }
                    }
                }
            }
        }
        count
    }

    /// Fallibly counts all `InfosetElement` nodes in `elem`'s subtree iteratively.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if the traversal stack fails to allocate.
    fn try_count_nodes_in_elem(elem: &InfosetElement) -> DFDLResult<usize> {
        let mut count: usize = 0;
        let mut stack: Vec<&InfosetElement> = Vec::new();
        try_push(&mut stack, elem)?;
        while let Some(curr) = stack.pop() {
            count = count.saturating_add(1);
            for child in &curr.children {
                match child {
                    InfosetNode::Element(ref sub) => {
                        try_push(&mut stack, sub)?;
                    }
                }
            }
        }
        Ok(count)
    }

    /// Iteratively checks whether `elem` or any of its descendants has `is_hidden == true`.
    ///
    /// Short-circuits in depth-first pre-order on the first hidden element found without using
    /// call-stack recursion. Fails closed (returns `true`) if traversal stack allocation fails
    /// so hidden-group elements are never leaked into public Infosets (DFDL 1.0 §14.5).
    ///
    /// # Arguments
    /// - `elem`: Root `InfosetElement` of the subtree to inspect.
    ///
    /// # Returns
    /// `true` if `elem` or any descendant has `is_hidden == true` (or on OOM); `false` otherwise.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
    #[must_use]
    pub fn has_hidden_elements(elem: &InfosetElement) -> bool {
        let mut stack: Vec<&InfosetElement> = Vec::new();
        if try_push(&mut stack, elem).is_err() {
            return elem.is_hidden || !elem.children.is_empty();
        }
        while let Some(curr) = stack.pop() {
            if curr.is_hidden {
                return true;
            }
            for child in curr.children.iter().rev() {
                match child {
                    InfosetNode::Element(ref sub) => {
                        if sub.is_hidden {
                            return true;
                        }
                        if try_push(&mut stack, sub).is_err() {
                            // Fail closed so hidden descendants cannot leak on OOM.
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    /// Fallibly strips all elements marked `is_hidden == true` from `self` in-place.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if the explicit traversal stack fails to grow.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
    pub fn try_strip_hidden_in_place(&mut self) -> DFDLResult<()> {
        // Fast path: if no node in the document is hidden, leave `self` untouched.
        if let Some(ref root) = self.root {
            if !Self::has_hidden_elements(root) {
                return Ok(());
            }
        }
        // Temporarily take `root` to inspect/mutate it and update `total_nodes` cleanly.
        if let Some(mut root) = self.root.take() {
            if root.is_hidden {
                // A hidden root removes the entire document subtree and resets `total_nodes`.
                self.root = None;
                self.total_nodes = 0;
            } else {
                // Prune hidden descendants iteratively in-place; restore root on OOM.
                if let Err(e) = Self::try_strip_hidden_from_elem_in_place(&mut root) {
                    self.root = Some(root);
                    return Err(e);
                }
                let count = Self::try_count_nodes_in_elem(&root)
                    .unwrap_or_else(|_| Self::count_nodes_in_elem(&root));
                self.root = Some(root);
                self.total_nodes = count;
            }
        }
        Ok(())
    }

    /// Strips all elements marked `is_hidden == true` from `self` in-place.
    ///
    /// Best-effort wrapper around [`Self::try_strip_hidden_in_place`].
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
    pub fn strip_hidden_in_place(&mut self) {
        let _ = self.try_strip_hidden_in_place();
    }

    /// Fallibly and iteratively prunes hidden child elements (`is_hidden == true`) from `root` in-place.
    fn try_strip_hidden_from_elem_in_place(root: &mut InfosetElement) -> DFDLResult<()> {
        let mut stack: Vec<&mut InfosetElement> = Vec::new();
        try_push(&mut stack, root)?;
        while let Some(curr) = stack.pop() {
            curr.children.retain_mut(|child| match child {
                InfosetNode::Element(ref sub) => !sub.is_hidden,
            });
            for child in &mut curr.children {
                match child {
                    InfosetNode::Element(ref mut sub) => {
                        if !sub.children.is_empty() {
                            try_push(&mut stack, sub)?;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Consumes `self`, strips all hidden elements in-place, and returns the public document.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
    #[must_use]
    pub fn into_stripped_hidden(mut self) -> Self {
        self.strip_hidden_in_place();
        self
    }

    /// Fallibly produces a cloned public `InfosetDocument` with all hidden elements stripped in O(N) time.
    ///
    /// Uses purely iterative projection (never recursive `Clone`), preventing stack overflow on
    /// deep hidden-free trees and returning `Err(DFDLErrorKind::ImplementationLimit)` on OOM
    /// instead of silently emptying the document.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if allocating work stacks or cloned nodes fails.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
    pub fn try_strip_hidden(&self) -> DFDLResult<Self> {
        let Some(ref root) = self.root else {
            return Ok(Self::new());
        };
        let (stripped_root, count) = Self::try_strip_hidden_from_elem(root)?;
        Ok(Self {
            root: stripped_root,
            total_nodes: count,
        })
    }

    /// Produces a cloned public `InfosetDocument` by stripping all hidden elements in O(N) time.
    ///
    /// Delegates to [`Self::try_strip_hidden`] (purely iterative, zero recursive `Clone`).
    /// Callers requiring explicit OOM propagation should prefer [`Self::try_strip_hidden`].
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
    #[must_use]
    pub fn strip_hidden(&self) -> Self {
        self.try_strip_hidden().unwrap_or_else(|_| Self::new())
    }

    /// Iteratively clones `root` in **O(N)** time while omitting any element with `is_hidden == true`.
    ///
    /// Returns `Ok((None, 0))` only when `root.is_hidden == true`; returns
    /// `Err(DFDLErrorKind::ImplementationLimit)` on allocation failure.
    fn try_strip_hidden_from_elem(
        root: &InfosetElement,
    ) -> DFDLResult<(Option<InfosetElement>, usize)> {
        if root.is_hidden {
            return Ok((None, 0));
        }
        let mut work: Vec<StripFrame<'_>> = Vec::new();
        let mut built: Vec<InfosetElement> = Vec::new();
        let mut count: usize = 0;
        try_push(&mut work, StripFrame::Enter(root))?;

        while let Some(frame) = work.pop() {
            match frame {
                StripFrame::Enter(elem) => {
                    let shallow = try_clone_elem_shallow(elem)?;
                    try_push(&mut built, shallow)?;
                    try_push(&mut work, StripFrame::Exit)?;
                    count = count.saturating_add(1);
                    // Push non-hidden children in reverse order so LIFO pop visits left-to-right.
                    for child in elem.children.iter().rev() {
                        match child {
                            InfosetNode::Element(ref sub) => {
                                if !sub.is_hidden {
                                    try_push(&mut work, StripFrame::Enter(sub))?;
                                }
                            }
                        }
                    }
                }
                StripFrame::Exit => {
                    let finished = built.pop().ok_or_else(|| {
                        DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "strip_hidden build stack underflow",
                        )
                    })?;
                    if let Some(parent) = built.last_mut() {
                        try_push(&mut parent.children, InfosetNode::Element(finished))?;
                    } else {
                        return Ok((Some(finished), count));
                    }
                }
            }
        }
        Err(DFDLError::new_static(
            DFDLErrorKind::InternalInvariant,
            "strip_hidden traversal ended without root",
        ))
    }
}
