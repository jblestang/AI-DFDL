//! Byte sink implementations: `FixedSliceByteSink` and `VecByteSink`.
//!
//! Provides byte-oriented output buffers implementing `ByteSink` for DFDL 1.0
//! unparsing. Both implementations sit beneath `BitWriter` to receive emitted
//! octets and support cursor rollback for speculative unparsing and choice
//! alternative retries.
//!
//! # Architecture
//! - `FixedSliceByteSink`: Zero-allocation sink backed by a caller-owned
//!   `&mut [u8]` slice with strict fixed capacity enforcement.
//! - `VecByteSink`: Dynamically growable sink backed by `alloc::vec::Vec<u8>`
//!   using fallible capacity reservation (`try_reserve`, `try_push`,
//!   `try_extend_from_slice`) to avoid OOM aborts.
//!
//! # Key Invariants
//! - `ByteSink::position` returns a byte-aligned `BitOffset` (`byte_pos * 8`).
//! - `ByteSink::set_position` requires a byte-aligned `BitOffset` (divisible by
//!   8) and rejects out-of-bounds seeks (`> buf.len()`).
//! - Neither sink zero-fills or extends beyond currently addressable bounds on
//!   `set_position`; `VecByteSink` truncates on rollback.
//!
//! # Normative References
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Data Syntax Grammar)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Length Units and Framing)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Unparsing)

extern crate alloc;
use alloc::vec::Vec;

use crate::io::traits::ByteSink;
use dfdl_types::error::{DFDLError, DFDLResult};
use dfdl_types::util::{checked_add_usize, try_extend_from_slice, try_push};
use dfdl_types::BitOffset;

/// Validates that `pos` is byte-aligned and returns the corresponding 0-based byte offset.
#[inline]
fn require_aligned_byte_offset(pos: BitOffset) -> DFDLResult<usize> {
    pos.to_byte_offset()
        .ok_or_else(|| {
            DFDLError::unparse(
                dfdl_types::UnparseKind::OutputSinkError,
                "Sink position must be byte-aligned",
            )
        })
        .map(|b| b.0)
}

/// Implements `ByteSink` writing to a fixed-capacity mutable byte slice without allocating.
///
/// Suitable for `no_std` or deterministic bounded-memory unparsing where output size is
/// known to fit within a pre-allocated buffer. Cursor positioning tracks the next byte
/// to write (`0..=buf.len()`) and supports rewinding via `set_position`.
///
/// # Normative References
/// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108)
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
#[derive(Debug)]
pub struct FixedSliceByteSink<'a> {
    /// Backing mutable byte buffer owned by the caller; its length defines hard capacity.
    buf: &'a mut [u8],
    /// 0-based byte index of the next byte to write (invariant: `position <= buf.len()`).
    position: usize,
}

impl<'a> FixedSliceByteSink<'a> {
    /// Constructs a new `FixedSliceByteSink` wrapping a mutable byte slice.
    ///
    /// # Arguments
    /// * `buf` - Mutable byte slice that receives unparsed output starting at index `0`.
    ///
    /// # Returns
    /// A `FixedSliceByteSink` positioned at byte offset `0` (`BitOffset(0)`).
    #[inline]
    pub fn new(buf: &'a mut [u8]) -> Self {
        Self { buf, position: 0 }
    }
}

impl<'a> ByteSink for FixedSliceByteSink<'a> {
    /// Appends a single byte at the current write cursor and advances by 1 byte.
    ///
    /// # Arguments
    /// * `byte` - The 8-bit octet to store at `self.position`.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if the backing slice is already full
    /// (`self.position >= self.buf.len()`) or if advancing `position` overflows `usize`.
    fn write_byte(&mut self, byte: u8) -> DFDLResult<()> {
        // Bounds-check the slot before mutating state so failed writes leave `position` intact.
        if let Some(slot) = self.buf.get_mut(self.position) {
            *slot = byte;
            // Advance cursor using checked arithmetic to guard against theoretical usize overflow.
            self.position = checked_add_usize(self.position, 1)?;
            Ok(())
        } else {
            // Backing fixed slice has no remaining capacity for another byte.
            Err(DFDLError::limit(
                dfdl_types::LimitKind::OutputBufferBytes,
                "Output buffer capacity exhausted in fixed slice sink",
            ))
        }
    }

    /// Copies a contiguous byte slice into the buffer at the current cursor and advances.
    ///
    /// # Arguments
    /// * `bytes` - Slice of octets to write sequentially starting at `self.position`.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if `self.position + bytes.len()` overflows
    /// `usize` or exceeds `self.buf.len()`.
    fn write_bytes(&mut self, bytes: &[u8]) -> DFDLResult<()> {
        // Compute target end offset with overflow checking before slicing `self.buf`.
        let end = checked_add_usize(self.position, bytes.len())?;
        if let Some(target) = self.buf.get_mut(self.position..end) {
            // Copy atomically into the validated range, then commit the new cursor.
            target.copy_from_slice(bytes);
            self.position = end;
            Ok(())
        } else {
            // Target range `position..end` extends past the fixed slice boundary.
            Err(DFDLError::limit(
                dfdl_types::LimitKind::OutputBufferBytes,
                "Output buffer capacity exhausted writing byte block",
            ))
        }
    }

    /// Returns the current write cursor as a byte-aligned `BitOffset`.
    ///
    /// # Returns
    /// `BitOffset` equal to `self.position * 8` (saturating on `usize` overflow).
    fn position(&self) -> BitOffset {
        BitOffset(self.position.saturating_mul(8))
    }

    /// Repositions the write cursor to a byte-aligned offset within `0..=buf.len()`.
    ///
    /// Primarily used to roll back speculative unparsing writes to a prior checkpoint.
    /// Note that previously written bytes past `pos` remain in `buf` until overwritten.
    ///
    /// # Arguments
    /// * `pos` - Target bit offset; must be a multiple of 8 and at most `buf.len() * 8`.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::Unparse` if `pos` is not byte-aligned or lies beyond
    /// the backing slice length.
    fn set_position(&mut self, pos: BitOffset) -> DFDLResult<()> {
        // Reject sub-byte bit offsets since `FixedSliceByteSink` addresses whole bytes only.
        let byte_pos = require_aligned_byte_offset(pos)?;

        // Allow seeking anywhere in `[0..=buf.len()]`, including exact end-of-buffer.
        if byte_pos <= self.buf.len() {
            self.position = byte_pos;
            Ok(())
        } else {
            // Seeking past `buf.len()` is invalid for a fixed-capacity slice sink.
            Err(DFDLError::unparse(
                dfdl_types::UnparseKind::OutputSinkError,
                "Attempted to set sink position past buffer bounds",
            ))
        }
    }

    #[inline]
    fn max_bytes(&self) -> Option<usize> {
        Some(self.buf.len())
    }
}

/// Implements `ByteSink` writing to a dynamic `Vec<u8>` using fallible growth (`try_reserve`).
///
/// The vector length doubles as the write cursor (`0..=buf.len()`), so rolling back via
/// `set_position` truncates `buf` directly. All growth operations propagate allocation
/// failures as `DFDLErrorKind::ImplementationLimit` rather than panicking.
///
/// # Normative References
/// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108)
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
#[derive(Debug, Clone, Default)]
pub struct VecByteSink {
    /// Dynamic byte buffer holding all committed output bytes in `[0..buf.len()]`.
    buf: Vec<u8>,
    /// Optional upper bound on total output bytes enforced on writes (`AUD-F09`).
    max_bytes: Option<usize>,
}

impl VecByteSink {
    /// Constructs a new empty `VecByteSink` with zero initial heap allocation and no byte cap.
    ///
    /// # Returns
    /// An empty `VecByteSink` whose `position()` is `BitOffset(0)`.
    #[inline]
    #[must_use]
    pub const fn new() -> Self {
        Self {
            buf: Vec::new(),
            max_bytes: None,
        }
    }

    /// Constructs a new empty `VecByteSink` enforcing an upper bound of `max_bytes` (`AUD-F09`).
    #[inline]
    #[must_use]
    pub const fn with_max_bytes(max_bytes: usize) -> Self {
        Self {
            buf: Vec::new(),
            max_bytes: Some(max_bytes),
        }
    }

    /// Updates or clears the optional output byte cap on this sink (`AUD-F09`).
    #[inline]
    pub fn set_max_bytes(&mut self, max_bytes: Option<usize>) {
        self.max_bytes = max_bytes;
    }

    /// Constructs a new `VecByteSink` pre-allocated with the given byte capacity.
    ///
    /// # Arguments
    /// * `capacity` - Number of bytes to pre-reserve in the underlying `Vec<u8>`.
    ///
    /// # Returns
    /// An empty `VecByteSink` with at least `capacity` bytes reserved.
    #[inline]
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            buf: Vec::with_capacity(capacity),
            max_bytes: None,
        }
    }

    /// Consumes the sink and returns the underlying owned byte vector.
    ///
    /// # Returns
    /// The `Vec<u8>` containing all written bytes up to the current cursor.
    #[inline]
    #[must_use]
    pub fn into_vec(self) -> Vec<u8> {
        self.buf
    }

    /// Returns a read-only slice reference to all currently written bytes.
    ///
    /// # Returns
    /// A `&[u8]` view over `[0..self.buf.len()]`.
    #[inline]
    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        self.buf.as_slice()
    }

    /// Clears all written bytes while preserving allocated heap capacity for buffer reuse.
    #[inline]
    pub fn clear(&mut self) {
        self.buf.clear();
    }
}

impl ByteSink for VecByteSink {
    /// Appends a single byte to the vector using fallible allocation.
    ///
    /// When the vector has zero capacity, performs a best-effort 64-byte reservation
    /// upfront to amortize repeated single-byte writes from `BitWriter`.
    ///
    /// # Arguments
    /// * `byte` - The 8-bit octet to append.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if vector growth fails.
    fn write_byte(&mut self, byte: u8) -> DFDLResult<()> {
        // Enforce optional `max_output_bytes` ceiling before mutating buffer (`AUD-F09`).
        if let Some(limit) = self.max_bytes {
            if self.buf.len().saturating_add(1) > limit {
                return Err(DFDLError::limit_static(
                    dfdl_types::LimitKind::OutputBufferBytes,
                    "Implementation Limit: VecByteSink output exceeded max_bytes",
                ));
            }
        }
        // Best-effort initial 64-byte chunk reservation avoids tiny reallocations on first write;
        // if that fails, `try_push` below will still perform exact minimal allocation or error.
        if self.buf.capacity() == 0 {
            let _ = self.buf.try_reserve(64);
        }
        try_push(&mut self.buf, byte)
    }

    /// Appends a contiguous slice of bytes to the vector using fallible allocation.
    ///
    /// # Arguments
    /// * `bytes` - Slice of octets to append to the output buffer.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if capacity reservation fails.
    fn write_bytes(&mut self, bytes: &[u8]) -> DFDLResult<()> {
        // Enforce optional `max_output_bytes` ceiling before mutating buffer (`AUD-F09`).
        if let Some(limit) = self.max_bytes {
            if self.buf.len().saturating_add(bytes.len()) > limit {
                return Err(DFDLError::limit_static(
                    dfdl_types::LimitKind::OutputBufferBytes,
                    "Implementation Limit: VecByteSink output exceeded max_bytes",
                ));
            }
        }
        try_extend_from_slice(&mut self.buf, bytes)
    }

    /// Returns the current write cursor as a byte-aligned `BitOffset`.
    ///
    /// # Returns
    /// `BitOffset` equal to `self.buf.len() * 8` (saturating on `usize` overflow).
    fn position(&self) -> BitOffset {
        BitOffset(self.buf.len().saturating_mul(8))
    }

    /// Truncates the vector back to a prior byte-aligned `BitOffset` for rollback.
    ///
    /// # Arguments
    /// * `pos` - Target bit offset; must be byte-aligned and `<= self.buf.len() * 8`.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::Unparse` if `pos` is not byte-aligned or exceeds the
    /// number of bytes already written (cannot extend or zero-pad via `set_position`).
    fn set_position(&mut self, pos: BitOffset) -> DFDLResult<()> {
        // Enforce whole-byte alignment before converting to a vector truncation index.
        let byte_pos = require_aligned_byte_offset(pos)?;

        // Only allow rolling back within existing data; extending past `len()` is forbidden.
        if byte_pos <= self.buf.len() {
            self.buf.truncate(byte_pos);
            Ok(())
        } else {
            Err(DFDLError::unparse(
                dfdl_types::UnparseKind::OutputSinkError,
                "Cannot extend vector sink via set_position",
            ))
        }
    }

    #[inline]
    fn max_bytes(&self) -> Option<usize> {
        self.max_bytes
    }
}

/// Unit tests covering `FixedSliceByteSink` and `VecByteSink` writes, bounds, and rollbacks.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Verifies sequential byte/slice writes, position tracking, and capacity exhaustion
    /// on a 4-byte `FixedSliceByteSink`.
    #[test]
    fn test_fixed_slice_sink() {
        // Arrange: 4-byte backing array initialized to zero.
        let mut buffer = [0u8; 4];
        {
            let mut sink = FixedSliceByteSink::new(&mut buffer);
            // Act: write 1 + 2 + 1 bytes to fill the buffer, then attempt a 5th byte.
            sink.write_byte(0xAA).unwrap();
            sink.write_bytes(&[0xBB, 0xCC]).unwrap();
            assert_eq!(sink.position(), BitOffset(24));
            sink.write_byte(0xDD).unwrap();
            // Assert: writing past capacity returns an error without mutating buffer.
            assert!(sink.write_byte(0xEE).is_err());
        }
        assert_eq!(buffer, [0xAA, 0xBB, 0xCC, 0xDD]);
    }

    /// Verifies `VecByteSink` rollback truncation, alignment checks, forward-seek rejection,
    /// subsequent appends, and `into_vec` extraction.
    #[test]
    fn test_vec_byte_sink_rollback() {
        // Arrange: write 5 initial bytes into a fresh `VecByteSink`.
        let mut sink = VecByteSink::new();
        sink.write_bytes(&[1, 2, 3, 4, 5]).unwrap();
        assert_eq!(sink.as_slice(), &[1, 2, 3, 4, 5]);

        // Act & Assert: roll back to 3 bytes (24 bits) via truncation.
        sink.set_position(BitOffset(24)).unwrap(); // rollback to 3 bytes
        assert_eq!(sink.as_slice(), &[1, 2, 3]);

        // Non-aligned position returns uniform OutputSinkError on both sinks.
        let err_vec = sink.set_position(BitOffset(10)).unwrap_err();
        assert_eq!(
            err_vec.class(),
            dfdl_types::ErrorClass::Unparse(dfdl_types::UnparseKind::OutputSinkError)
        );

        // Position past length returns error (64 bits = 8 bytes > 3 bytes)
        assert!(sink.set_position(BitOffset(64)).is_err());

        // write_byte and into_vec
        sink.write_byte(99).unwrap();
        assert_eq!(sink.position(), BitOffset(32));
        let vec = sink.into_vec();
        assert_eq!(vec, alloc::vec![1, 2, 3, 99]);
    }

    /// Verifies `FixedSliceByteSink` slice-write overflow handling and `set_position`
    /// rollback, unaligned rejection, and out-of-bounds rejection.
    #[test]
    fn test_fixed_slice_sink_limits_and_positioning() {
        // Arrange: 4-byte fixed buffer.
        let mut buffer = [0u8; 4];
        let mut sink = FixedSliceByteSink::new(&mut buffer);

        // write_bytes overflow
        assert!(sink.write_bytes(&[1, 2, 3, 4, 5]).is_err());

        // Valid write_bytes
        assert!(sink.write_bytes(&[1, 2]).is_ok());
        assert_eq!(sink.position(), BitOffset(16));

        // set_position rollback to 1 byte
        assert!(sink.set_position(BitOffset(8)).is_ok());
        assert_eq!(sink.position(), BitOffset(8));

        // Non-aligned position returns uniform OutputSinkError on both sinks.
        let err_fixed = sink.set_position(BitOffset(5)).unwrap_err();
        assert_eq!(
            err_fixed.class(),
            dfdl_types::ErrorClass::Unparse(dfdl_types::UnparseKind::OutputSinkError)
        );

        // Out of bounds position
        assert!(sink.set_position(BitOffset(80)).is_err());
    }
}
