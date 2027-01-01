//! Byte source implementations: `SliceByteSource` and `BoundedSource`.
//!
//! Provides byte-oriented input stream implementations of `ByteSource` for
//! DFDL 1.0 parsing. These sources back `BitReader` and text/delimiter
//! scanners, supporting checked sequential reads, absolute bit-offset seeking
//! for backtracking, remaining-byte queries, and zero-copy slice peeking.
//!
//! # Architecture
//! - `SliceByteSource`: Zero-copy `ByteSource` wrapping an immutable `&[u8]`
//!   input buffer with a 0-based byte cursor.
//! - `BoundedSource`: Generic decorator over any `ByteSource` that restricts
//!   reads, seeks, remaining-byte counts, and peeks to a strict `[start_pos ..
//!   start_pos + max_bytes]` region (used for explicit-length DFDL framing).
//!
//! # Key Invariants
//! - `SliceByteSource` maintains `0 <= position <= data.len()` and reports bit
//!   positions as `position * 8`.
//! - `BoundedSource` captures a byte-aligned `start_pos` on creation and
//!   verifies byte alignment on every read/seek, preventing reads before
//!   `start_pos` or beyond `start_pos + max_bytes`.
//! - All cursor arithmetic uses checked operations to prevent underflow or
//!   integer overflow on untrusted inputs.
//!
//! # Normative References
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Data Syntax Grammar)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Length Units and Framing)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Explicit Lengths)

use crate::io::traits::ByteSource;
use dfdl_types::error::{DFDLError, DFDLResult};
use dfdl_types::util::{checked_add_usize, get_checked, get_slice_checked};
use dfdl_types::BitOffset;

/// Implements `ByteSource` wrapping a contiguous in-memory byte slice.
///
/// Offers zero-allocation sequential reading, arbitrary byte-aligned seeking for
/// DFDL point-of-uncertainty backtracking, and zero-copy slice peeking for
/// fast delimiter or encoding scans.
///
/// # Normative References
/// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108)
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
#[derive(Debug, Clone, Copy)]
pub struct SliceByteSource<'a> {
    /// Immutable backing slice of wire bytes for the entire input document or segment.
    data: &'a [u8],
    /// 0-based byte index of the next unread byte (invariant: `position <= data.len()`).
    position: usize,
}

impl<'a> SliceByteSource<'a> {
    /// Constructs a new `SliceByteSource` from a byte slice reference.
    ///
    /// # Arguments
    /// * `data` - Contiguous input byte slice to read from, starting at offset `0`.
    ///
    /// # Returns
    /// A `SliceByteSource` initialized at `BitOffset(0)`.
    #[inline]
    #[must_use]
    pub const fn new(data: &'a [u8]) -> Self {
        Self { data, position: 0 }
    }
}

impl<'a> ByteSource for SliceByteSource<'a> {
    /// Reads and consumes the next byte at `self.position`.
    ///
    /// # Returns
    /// The `u8` at `self.position` on success.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::Parse` if the cursor is at EOF (`position >= data.len()`),
    /// or `DFDLErrorKind::ImplementationLimit` if incrementing `position` overflows `usize`.
    fn read_byte(&mut self) -> DFDLResult<u8> {
        // Perform checked single-byte lookup before advancing the cursor.
        let b = *get_checked(self.data, self.position).map_err(|_| {
            DFDLError::parse(
                dfdl_types::ParseKind::InsufficientData,
                "Unexpected end of data in slice byte source",
            )
        })?;

        // Advance cursor by 1 byte using checked addition.
        self.position = checked_add_usize(self.position, 1)?;
        Ok(b)
    }

    /// Reads `buf.len()` bytes starting at `self.position` into `buf` and advances.
    ///
    /// # Arguments
    /// * `buf` - Mutable destination buffer whose length specifies the exact byte count to read.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::Parse` if fewer than `buf.len()` bytes remain in `self.data`,
    /// or `DFDLErrorKind::ImplementationLimit` on cursor addition overflow.
    fn read_bytes(&mut self, buf: &mut [u8]) -> DFDLResult<()> {
        // Validate the entire `[position .. position + buf.len()]` span before copying.
        let sub = get_slice_checked(self.data, self.position, buf.len()).map_err(|_| {
            DFDLError::parse(
                dfdl_types::ParseKind::InsufficientData,
                "Unexpected end of data reading byte block",
            )
        })?;

        // Copy the validated slice into caller buffer and commit the new cursor position.
        buf.copy_from_slice(sub);
        self.position = checked_add_usize(self.position, buf.len())?;
        Ok(())
    }

    /// Returns the current read position as a byte-aligned `BitOffset`.
    ///
    /// # Returns
    /// `BitOffset` equal to `self.position * 8` (saturating on `usize` overflow).
    fn position(&self) -> BitOffset {
        BitOffset(self.position.saturating_mul(8))
    }

    /// Seeks the read cursor to an absolute byte-aligned `BitOffset`.
    ///
    /// Used for backtracking to saved `Checkpoint` positions during speculative parsing.
    ///
    /// # Arguments
    /// * `pos` - Target bit offset; must be divisible by 8 and `<= self.data.len() * 8`.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::Parse` if `pos` is not byte-aligned or seeks past `data.len()`.
    fn set_position(&mut self, pos: BitOffset) -> DFDLResult<()> {
        // Require whole-byte alignment (`pos.0 % 8 == 0`).
        let byte_pos = pos.to_byte_offset().ok_or_else(|| {
            DFDLError::parse(
                dfdl_types::ParseKind::InputSourceError,
                "Byte source position must be byte-aligned",
            )
        })?;

        // Seeking to `data.len()` (exact EOF) is valid; anything beyond is out of bounds.
        if byte_pos.0 <= self.data.len() {
            self.position = byte_pos.0;
            Ok(())
        } else {
            Err(DFDLError::parse(
                dfdl_types::ParseKind::InputSourceError,
                "Attempted to seek past end of slice byte source",
            ))
        }
    }

    /// Returns the number of unread bytes remaining from `self.position` to EOF.
    ///
    /// # Returns
    /// Exact remaining byte count (`self.data.len().saturating_sub(self.position)`).
    fn remaining_bytes(&self) -> usize {
        self.data.len().saturating_sub(self.position)
    }

    /// Returns a zero-copy slice of up to `max_bytes` starting at `self.position`.
    ///
    /// Does not modify `self.position`.
    ///
    /// # Arguments
    /// * `max_bytes` - Maximum number of bytes requested from the current cursor.
    ///
    /// # Returns
    /// `Some(&[u8])` clamped to available remaining bytes, or `None` if `position > data.len()`.
    fn peek_slice(&self, max_bytes: usize) -> Option<&[u8]> {
        // Slice from current position to end, then clamp to `max_bytes`.
        let rem = self.data.get(self.position..)?;
        let len = rem.len().min(max_bytes);
        rem.get(..len)
    }

    /// Returns a zero-copy slice of up to `max_bytes` starting at an arbitrary `byte_offset`.
    ///
    /// Does not modify `self.position`.
    ///
    /// # Arguments
    /// * `byte_offset` - 0-based absolute byte index in `self.data`.
    /// * `max_bytes` - Maximum number of bytes requested from `byte_offset`.
    ///
    /// # Returns
    /// `Some(&[u8])` clamped to bytes remaining from `byte_offset`, or `None` if
    /// `byte_offset > self.data.len()`.
    fn peek_slice_at(&self, byte_offset: usize, max_bytes: usize) -> Option<&[u8]> {
        // Slice from the requested absolute byte offset, clamping length to remaining data.
        let rem = self.data.get(byte_offset..)?;
        let len = rem.len().min(max_bytes);
        rem.get(..len)
    }
}

/// Wraps an underlying `ByteSource` with a strict maximum byte boundary.
///
/// Enforces DFDL explicit-length regions (`dfdl:lengthUnits="bytes"`) by capping all
/// reads, seeks, remaining-byte queries, and slice peeks to `[start_pos .. start_pos + max_bytes]`.
///
/// # Normative References
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
#[derive(Debug)]
pub struct BoundedSource<S: ByteSource> {
    /// Wrapped underlying byte source whose position advances as bytes are read.
    inner: S,
    /// 0-based byte offset in `inner` where this bounded window begins.
    start_pos: usize,
    /// Maximum number of bytes readable relative to `start_pos`.
    max_bytes: usize,
}

impl<S: ByteSource> BoundedSource<S> {
    /// Wraps `inner` byte source restricting reads to `max_bytes` from current position.
    ///
    /// Captures `inner.position()` at construction time as the origin of the bounded window.
    ///
    /// # Arguments
    /// * `inner` - Underlying `ByteSource` positioned at the start of the bounded region.
    /// * `max_bytes` - Maximum byte length permitted within the wrapped region.
    ///
    /// # Returns
    /// A `BoundedSource` enforcing `[start_pos .. start_pos + max_bytes]`.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::Parse` if `inner.position()` is not byte-aligned.
    pub fn new(inner: S, max_bytes: usize) -> DFDLResult<Self> {
        // Capture and validate byte alignment of the region's starting offset.
        let start_pos = inner
            .position()
            .to_byte_offset()
            .ok_or_else(|| {
                DFDLError::parse(
                    dfdl_types::ParseKind::InputSourceError,
                    "BoundedSource requires byte-aligned start position",
                )
            })?
            .0;

        Ok(Self {
            inner,
            start_pos,
            max_bytes,
        })
    }
    /// Computes elapsed whole bytes from `self.start_pos`, verifying alignment and bounds.
    fn checked_elapsed(&self) -> DFDLResult<usize> {
        let current_pos = self
            .inner
            .position()
            .to_byte_offset()
            .ok_or_else(|| {
                DFDLError::parse(
                    dfdl_types::ParseKind::InputSourceError,
                    "Position not byte aligned in BoundedSource",
                )
            })?
            .0;
        current_pos
            .checked_sub(self.start_pos)
            .ok_or_else(|| DFDLError::internal_invariant("BoundedSource position underflow"))
    }
}

impl<S: ByteSource> ByteSource for BoundedSource<S> {
    /// Reads a single byte from `inner` provided the bounded region limit has not been reached.
    ///
    /// # Returns
    /// The next `u8` from `inner`.
    ///
    /// # Errors
    /// - `DFDLErrorKind::Parse` if `inner` is unaligned, `elapsed >= max_bytes`, or `inner` hits EOF.
    /// - `DFDLErrorKind::InternalInvariant` if `inner.position()` moved before `self.start_pos`.
    fn read_byte(&mut self) -> DFDLResult<u8> {
        let elapsed = self.checked_elapsed()?;
        // Refuse to read once `max_bytes` have already been consumed from `start_pos`.
        if elapsed >= self.max_bytes {
            return Err(DFDLError::parse(
                dfdl_types::ParseKind::InsufficientData,
                "Bounded region limit exceeded in byte source",
            ));
        }

        self.inner.read_byte()
    }

    /// Reads `buf.len()` bytes from `inner` if the entire block fits within `max_bytes`.
    ///
    /// # Arguments
    /// * `buf` - Destination slice to fill from the bounded region.
    ///
    /// # Errors
    /// - `DFDLErrorKind::Parse` if unaligned, `elapsed + buf.len() > max_bytes`, or `inner` hits EOF.
    /// - `DFDLErrorKind::InternalInvariant` if `current_pos < start_pos`.
    /// - `DFDLErrorKind::ImplementationLimit` if `elapsed + buf.len()` overflows `usize`.
    fn read_bytes(&mut self, buf: &mut [u8]) -> DFDLResult<()> {
        let elapsed = self.checked_elapsed()?;
        // Guard against `usize` wraparound when adding `buf.len()`.
        let new_elapsed = elapsed.checked_add(buf.len()).ok_or_else(|| {
            DFDLError::limit(
                dfdl_types::LimitKind::General,
                "Integer overflow checking region bounds",
            )
        })?;

        // Enforce strict upper bound so partial overrun reads never touch `inner`.
        if new_elapsed > self.max_bytes {
            return Err(DFDLError::parse(
                dfdl_types::ParseKind::InsufficientData,
                "Bounded region limit exceeded reading bytes",
            ));
        }

        self.inner.read_bytes(buf)
    }

    /// Returns the underlying source's absolute `BitOffset`.
    ///
    /// # Returns
    /// Current `BitOffset` reported by `self.inner`.
    fn position(&self) -> BitOffset {
        self.inner.position()
    }

    /// Seeks within the bounded window `[start_pos ..= start_pos + max_bytes]`.
    ///
    /// # Arguments
    /// * `pos` - Absolute byte-aligned `BitOffset` inside the bounded window.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::Parse` if `pos` is unaligned, precedes `start_pos`,
    /// exceeds `start_pos + max_bytes`, or fails in `inner.set_position`.
    fn set_position(&mut self, pos: BitOffset) -> DFDLResult<()> {
        // Require whole-byte target alignment.
        let byte_pos = pos
            .to_byte_offset()
            .ok_or_else(|| {
                DFDLError::parse(
                    dfdl_types::ParseKind::InputSourceError,
                    "Position must be byte-aligned",
                )
            })?
            .0;

        // Reject seeking before the bounded window's origin.
        let elapsed = byte_pos.checked_sub(self.start_pos).ok_or_else(|| {
            DFDLError::parse(
                dfdl_types::ParseKind::InputSourceError,
                "Cannot seek before start of bounded region",
            )
        })?;

        // Delegate to `inner` only when `byte_pos <= start_pos + max_bytes`.
        if elapsed <= self.max_bytes {
            self.inner.set_position(pos)
        } else {
            Err(DFDLError::parse(
                dfdl_types::ParseKind::InputSourceError,
                "Cannot seek past end of bounded region",
            ))
        }
    }

    /// Returns the remaining bytes available within both the bounded window and `inner`.
    ///
    /// # Returns
    /// Minimum of `(max_bytes - elapsed)` and `inner.remaining_bytes()`.
    fn remaining_bytes(&self) -> usize {
        // Fall back to `start_pos` if `inner` ever reports an unaligned position.
        let current_pos = self
            .inner
            .position()
            .to_byte_offset()
            .map(|b| b.0)
            .unwrap_or(self.start_pos);
        let elapsed = current_pos.saturating_sub(self.start_pos);
        // Cap region remaining budget by what `inner` actually still holds.
        self.max_bytes
            .saturating_sub(elapsed)
            .min(self.inner.remaining_bytes())
    }

    /// Peeks up to `max_bytes` from the current cursor without crossing the bounded window end.
    ///
    /// # Arguments
    /// * `max_bytes` - Maximum number of bytes to peek.
    ///
    /// # Returns
    /// `Some(&[u8])` clamped to `self.remaining_bytes()`, or `None` if `inner` cannot peek.
    fn peek_slice(&self, max_bytes: usize) -> Option<&[u8]> {
        // Clamp requested peek length to remaining bytes in the bounded window.
        let rem = self.remaining_bytes();
        let allowed = max_bytes.min(rem);
        self.inner.peek_slice(allowed)
    }

    /// Peeks up to `max_bytes` at an absolute `byte_offset` clamped to the bounded window.
    ///
    /// # Arguments
    /// * `byte_offset` - Absolute 0-based byte offset in `inner` (must be `>= start_pos`).
    /// * `max_bytes` - Maximum number of bytes requested.
    ///
    /// # Returns
    /// `Some(&[u8])` clamped to `[byte_offset .. start_pos + max_bytes]`, or `None` if
    /// `byte_offset < start_pos` or `inner.peek_slice_at` returns `None`.
    fn peek_slice_at(&self, byte_offset: usize, max_bytes: usize) -> Option<&[u8]> {
        // Prevent peeking prior to `start_pos`; clamp length to remaining window budget.
        let elapsed = byte_offset.checked_sub(self.start_pos)?;
        let rem = self.max_bytes.saturating_sub(elapsed);
        let allowed = max_bytes.min(rem);
        self.inner.peek_slice_at(byte_offset, allowed)
    }

    /// Ensures up to `min_bytes` are buffered without pulling past this window's `max_bytes`.
    fn ensure_available(&mut self, min_bytes: usize) -> usize {
        // Measure how many bytes remain inside the bounded region from the current position.
        let current_pos = self
            .inner
            .position()
            .to_byte_offset()
            .map(|b| b.0)
            .unwrap_or(self.start_pos);
        let elapsed = current_pos.saturating_sub(self.start_pos);
        let rem = self.max_bytes.saturating_sub(elapsed);
        let want = min_bytes.min(rem);
        self.inner.ensure_available(want).min(rem)
    }

    /// Delegates streaming detection to the wrapped `inner` source.
    fn is_streaming(&self) -> bool {
        self.inner.is_streaming()
    }

    /// Delegates buffer-limit exhaustion detection to the wrapped `inner` source.
    fn is_limit_exceeded(&self) -> bool {
        self.inner.is_limit_exceeded()
    }

    /// Intentional no-op: an enclosing parent may still hold a backtracking checkpoint.
    fn discard_before(&mut self, bit_pos: BitOffset) {
        let _ = bit_pos;
    }
}

/// Unit tests for `SliceByteSource` and `BoundedSource` reads, bounds, seeking, and error paths.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Verifies sequential `read_byte` and `read_bytes`, `remaining_bytes`, and EOF errors
    /// on `SliceByteSource`.
    #[test]
    fn test_slice_byte_source_reads() {
        // Arrange: 4-byte slice source.
        let data = [0x10, 0x20, 0x30, 0x40];
        let mut src = SliceByteSource::new(&data);

        // Act & Assert: read 1 byte, then 2 bytes, verify remaining count, read final byte, hit EOF.
        assert_eq!(src.read_byte().unwrap(), 0x10);
        let mut buf = [0u8; 2];
        src.read_bytes(&mut buf).unwrap();
        assert_eq!(buf, [0x20, 0x30]);
        assert_eq!(src.remaining_bytes(), 1);
        assert_eq!(src.read_byte().unwrap(), 0x40);
        assert!(src.read_byte().is_err());
    }

    /// Verifies that `BoundedSource` stops reads at `max_bytes` even when `inner` has more data.
    #[test]
    fn test_bounded_source_overrun_protection() {
        // Arrange: 5-byte source wrapped in a 3-byte bounded window.
        let data = [1, 2, 3, 4, 5];
        let src = SliceByteSource::new(&data);
        let mut bounded = BoundedSource::new(src, 3).unwrap();

        // Act: consume the exact 3-byte allowance.
        let mut buf = [0u8; 3];
        bounded.read_bytes(&mut buf).unwrap();
        assert_eq!(buf, [1, 2, 3]);

        // Assert: 4th byte must fail even though underlying slice still holds `[4, 5]`.
        assert!(bounded.read_byte().is_err());
    }

    /// Verifies `SliceByteSource` out-of-bounds read rejection, valid seeking, and invalid
    /// unaligned / past-EOF seek errors.
    #[test]
    fn test_slice_byte_source_seeking_and_limits() {
        // Arrange: 5-byte slice source.
        let data = [10, 20, 30, 40, 50];
        let mut src = SliceByteSource::new(&data);

        // read_bytes beyond length
        let mut big_buf = [0u8; 10];
        assert!(src.read_bytes(&mut big_buf).is_err());

        // Valid set_position
        assert!(src.set_position(BitOffset(16)).is_ok());
        assert_eq!(src.position(), BitOffset(16));
        assert_eq!(src.read_byte().unwrap(), 30);

        // Non-aligned position
        assert!(src.set_position(BitOffset(5)).is_err());

        // Past end of slice (64 bits = 8 bytes > 5 bytes, byte-aligned)
        assert!(src.set_position(BitOffset(64)).is_err());
    }

    /// Verifies `BoundedSource` when created at a non-zero offset (`byte 2`), including
    /// remaining-byte reporting, block overrun rejection, and lower/upper/alignment seek guards.
    #[test]
    fn test_bounded_source_seeking_and_limits() {
        // Arrange: advance `src` to byte 2, then bound to 4 bytes (`[2..6)`).
        let data = [1, 2, 3, 4, 5, 6, 7, 8];
        let mut src = SliceByteSource::new(&data);
        src.set_position(BitOffset(16)).unwrap(); // start at byte 2
        let mut bounded = BoundedSource::new(src, 4).unwrap();

        // Assert initial window metrics match `[2..6)`.
        assert_eq!(bounded.remaining_bytes(), 4);
        assert_eq!(bounded.position(), BitOffset(16));

        // read_bytes beyond region limit
        let mut buf_over = [0u8; 5];
        assert!(bounded.read_bytes(&mut buf_over).is_err());

        // Valid seek within bounded region (byte 4 = bit 32, offset 2 within bound)
        assert!(bounded.set_position(BitOffset(32)).is_ok());
        assert_eq!(bounded.remaining_bytes(), 2);
        assert_eq!(bounded.read_byte().unwrap(), 5);

        // Seek before start of bounded region (byte 1 < start byte 2)
        assert!(bounded.set_position(BitOffset(8)).is_err());

        // Non-aligned seek
        assert!(bounded.set_position(BitOffset(17)).is_err());

        // Seek past end of bounded region (byte 7 > start 2 + 4)
        assert!(bounded.set_position(BitOffset(56)).is_err());
    }

    /// Minimal mock `ByteSource` capable of holding arbitrary unaligned `BitOffset` positions
    /// to exercise `BoundedSource` alignment and position-underflow defensive branches.
    struct MockUnalignedByteSource {
        /// Simulated bit cursor returned verbatim by `position()`.
        pos: BitOffset,
    }

    impl ByteSource for MockUnalignedByteSource {
        /// Stub returning `0` without advancing `pos`.
        fn read_byte(&mut self) -> DFDLResult<u8> {
            Ok(0)
        }
        /// Stub succeeding immediately without modifying `_buf`.
        fn read_bytes(&mut self, _buf: &mut [u8]) -> DFDLResult<()> {
            Ok(())
        }
        /// Returns the simulated `BitOffset`.
        fn position(&self) -> BitOffset {
            self.pos
        }
        /// Updates the simulated `BitOffset` unconditionally.
        fn set_position(&mut self, pos: BitOffset) -> DFDLResult<()> {
            self.pos = pos;
            Ok(())
        }
        /// Stub reporting a constant 10 remaining bytes.
        fn remaining_bytes(&self) -> usize {
            10
        }
    }

    /// Exercises `BoundedSource` error paths for unaligned start, mid-stream unalignment,
    /// cursor underflow (`current_pos < start_pos`), and `max_bytes` overflow.
    #[test]
    fn test_bounded_source_unaligned_and_underflow_error_branches() {
        // 1. Initial unaligned position
        let mock_unaligned = MockUnalignedByteSource { pos: BitOffset(3) };
        assert!(BoundedSource::new(mock_unaligned, 10).is_err());

        // 2. Unaligned position during read_byte and read_bytes
        let mock_aligned = MockUnalignedByteSource { pos: BitOffset(0) };
        let mut bounded = BoundedSource::new(mock_aligned, 10).unwrap();
        bounded.inner.pos = BitOffset(5);
        assert!(bounded.read_byte().is_err());
        assert!(bounded.read_bytes(&mut [0u8; 1]).is_err());

        // 3. Underflow (current_pos < start_pos)
        bounded.inner.pos = BitOffset(0);
        bounded.start_pos = 10;
        assert!(bounded.read_byte().is_err());
        assert!(bounded.read_bytes(&mut [0u8; 1]).is_err());

        // 4. Mock source trait method execution
        let mut m = MockUnalignedByteSource { pos: BitOffset(0) };
        assert_eq!(m.read_byte().unwrap(), 0);
        assert!(m.read_bytes(&mut [0u8; 2]).is_ok());
        assert_eq!(m.position(), BitOffset(0));
        assert!(m.set_position(BitOffset(8)).is_ok());
        assert_eq!(m.remaining_bytes(), 10);

        // 5. BoundedSource set_position, remaining_bytes, and overflow
        let mut b_ok = BoundedSource::new(m, 5).unwrap();
        assert_eq!(b_ok.remaining_bytes(), 5);
        assert!(b_ok.set_position(BitOffset(8)).is_ok());

        // Exceeding max_bytes limit reports InsufficientData consistently for both read_byte and read_bytes.
        b_ok.start_pos = 0;
        b_ok.inner.pos = BitOffset(0);
        let err_bytes = b_ok.read_bytes(&mut [0u8; 10]).unwrap_err();
        assert_eq!(
            err_bytes.class(),
            dfdl_types::ErrorClass::Parse(dfdl_types::ParseKind::InsufficientData)
        );
        b_ok.inner.pos = BitOffset(40);
        let err_byte = b_ok.read_byte().unwrap_err();
        assert_eq!(
            err_byte.class(),
            dfdl_types::ErrorClass::Parse(dfdl_types::ParseKind::InsufficientData)
        );
        let err_seek = b_ok.set_position(BitOffset(3)).unwrap_err();
        assert_eq!(
            err_seek.class(),
            dfdl_types::ErrorClass::Parse(dfdl_types::ParseKind::InputSourceError)
        );
    }
}
