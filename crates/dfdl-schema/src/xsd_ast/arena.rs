//! Optional standalone contiguous arena storage for `XsdTerm` nodes (`RUST-SCH-03`).
//!
//! Preserved for public API compatibility with `dfdl_schema::{TermId, XsdArena}`.
//! Note: `SchemaCompiler` itself currently stores `Vec<XsdTerm>` directly inside
//! `XsdSequence` / `XsdChoice`.

use alloc::vec::Vec;
use super::XsdTerm;

/// Strongly-typed 32-bit identifier referencing an `XsdTerm` stored in an `XsdArena`.
///
/// Using a compact 0-based `u32` index reduces memory footprint on 64-bit
/// architectures compared to direct pointers or `Box` allocations, while
/// guaranteeing deterministic ordering and trivial copyability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TermId(pub u32);

impl core::fmt::Display for TermId {
    /// Formats the term identifier as `Term#<index>` for diagnostics and debugging.
    ///
    /// # Arguments
    ///
    /// - `f`: Destination formatter receiving the textual representation.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` on success, or propagates a `core::fmt::Error` if writing fails.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // Prefix with `Term#` so arena handles are unambiguous in logs and error messages.
        write!(f, "Term#{}", self.0)
    }
}

/// Linear contiguous arena storage for XSD terms (`RUST-SCH-03`).
///
/// Stores `XsdTerm` instances in a flat contiguous vector indexed by 0-based
/// `TermId` handles, mitigating heap fragmentation and cache-miss overhead
/// during schema lowering.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct XsdArena {
    /// Contiguous backing storage buffer for all allocated `XsdTerm` nodes.
    terms: Vec<XsdTerm>,
}

impl XsdArena {
    /// Creates an empty arena with zero initial capacity.
    ///
    /// # Returns
    ///
    /// Returns a newly initialized empty `XsdArena`.
    #[inline]
    #[must_use]
    pub fn new() -> Self {
        Self { terms: Vec::new() }
    }

    /// Creates an empty arena with pre-allocated storage for at least `capacity` terms.
    ///
    /// # Arguments
    ///
    /// - `capacity`: Number of `XsdTerm` slots to reserve without reallocating.
    ///
    /// # Returns
    ///
    /// Returns an empty `XsdArena` whose backing vector has the requested capacity.
    #[inline]
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            terms: Vec::with_capacity(capacity),
        }
    }

    /// Allocates an `XsdTerm` in the arena and returns its 0-based `TermId`.
    ///
    /// Assumes the total number of allocated terms fits within `u32::MAX`
    /// (`4_294_967_295` entries); realistic schemas contain orders of magnitude fewer.
    ///
    /// # Arguments
    ///
    /// - `term`: The `XsdTerm` node to append to the arena.
    ///
    /// # Returns
    ///
    /// Returns the newly assigned `TermId` corresponding to the inserted index.
    pub fn alloc(&mut self, term: XsdTerm) -> TermId {
        // Assign the next sequential 0-based index before pushing into the backing buffer.
        let idx = self.terms.len() as u32;
        self.terms.push(term);
        TermId(idx)
    }

    /// Returns a shared reference to the term associated with `id`.
    ///
    /// # Arguments
    ///
    /// - `id`: 0-based `TermId` handle previously returned by `XsdArena::alloc`.
    ///
    /// # Returns
    ///
    /// Returns `Some(&XsdTerm)` if `id` is within bounds, or `None` if out of range.
    #[inline]
    #[must_use]
    pub fn get(&self, id: TermId) -> Option<&XsdTerm> {
        self.terms.get(id.0 as usize)
    }

    /// Returns a mutable reference to the term associated with `id`.
    ///
    /// # Arguments
    ///
    /// - `id`: 0-based `TermId` handle previously returned by `XsdArena::alloc`.
    ///
    /// # Returns
    ///
    /// Returns `Some(&mut XsdTerm)` if `id` is within bounds, or `None` if out of range.
    #[inline]
    #[must_use]
    pub fn get_mut(&mut self, id: TermId) -> Option<&mut XsdTerm> {
        self.terms.get_mut(id.0 as usize)
    }

    /// Returns the total number of `XsdTerm` entries currently stored in the arena.
    ///
    /// # Returns
    ///
    /// Returns the 0-based count of allocated terms (valid `TermId` range is `0..len()`).
    #[inline]
    #[must_use]
    pub fn len(&self) -> usize {
        self.terms.len()
    }

    /// Returns `true` if the arena contains no allocated terms.
    ///
    /// # Returns
    ///
    /// Returns `true` when `len() == 0`, otherwise `false`.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    /// Returns an iterator yielding `(TermId, &XsdTerm)` pairs in allocation order.
    ///
    /// # Returns
    ///
    /// An iterator over all stored terms paired with their 0-based `TermId`.
    pub fn iter(&self) -> impl Iterator<Item = (TermId, &XsdTerm)> {
        // Reconstruct each TermId directly from its enumeration position in `terms`.
        self.terms
            .iter()
            .enumerate()
            .map(|(idx, term)| (TermId(idx as u32), term))
    }
}

