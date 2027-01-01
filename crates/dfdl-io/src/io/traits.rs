//! Byte and Bit I/O traits, `ByteOrder`, `BitOrder`, and `Checkpoint` primitives.
//!
//! # Architecture Role
//! Defines the foundational stream abstractions consumed by `BitReader`, `BitWriter`,
//! `SliceByteSource`, `BoundedSource`, `FixedSliceByteSink`, and `VecByteSink`.
//! Separating byte-level storage (`ByteSource` / `ByteSink`) from sub-byte bit ordering
//! (`BitOrder`) and speculative rollback state (`Checkpoint`) keeps parsing and unparsing
//! deterministic across `#![no_std]` + `alloc` targets.
//!
//! # Key Invariants
//! - Stream cursors are expressed as 0-based `BitOffset` values (in bits, not bytes).
//! - At the `ByteSource` and `ByteSink` trait boundary, positions are byte-aligned
//!   (multiples of 8 bits); sub-byte bit offsets are managed by `BitReader` and `BitWriter`.
//! - `Checkpoint` captures both the stream `BitOffset`, active `BitOrder`, and any
//!   unflushed sub-byte `BitWriter` accumulator bits so point-of-uncertainty (PoU)
//!   backtracking restores exact physical and logical bit state without allocation.
//!
//! # Normative References
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Data Syntax Grammar)
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Byte Order)
//! - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (Bit Order)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Length Units and Framing)

use dfdl_types::error::DFDLResult;
use dfdl_types::BitOffset;

/// Byte ordering specification for multi-byte values (`dfdl:byteOrder`).
///
/// Controls how multi-byte binary representations (integers, floats, packed decimals,
/// and multi-byte character encodings) are ordered in the physical data stream.
///
/// # Normative References
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:byteOrder`)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ByteOrder {
    /// Big-Endian (Most Significant Byte First; `"bigEndian"`).
    ///
    /// Default DFDL byte ordering when `dfdl:byteOrder` is not overridden.
    #[default]
    BigEndian,
    /// Little-Endian (Least Significant Byte First; `"littleEndian"`).
    LittleEndian,
}

impl ByteOrder {
    /// Returns the canonical normative DFDL string value for this byte order.
    ///
    /// # Returns
    /// `"bigEndian"` for `ByteOrder::BigEndian`, or `"littleEndian"` for `ByteOrder::LittleEndian`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:byteOrder` enumeration)
    #[inline]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        // Map each enum variant to its exact DFDL 1.0 schema attribute string.
        match self {
            Self::BigEndian => "bigEndian",
            Self::LittleEndian => "littleEndian",
        }
    }
}

/// Bit ordering specification for bit-addressed operations (`dfdl:bitOrder`).
///
/// Determines how 0-based bit offsets within a byte (`0..8`) map onto physical
/// bit positions `(bit 7 .. bit 0)` when reading or writing unaligned bit fields.
///
/// # Normative References
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (`dfdl:bitOrder`)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BitOrder {
    /// Most Significant Bit First (Bit 7 is bit offset 0 in a byte).
    ///
    /// Default DFDL bit ordering for network-order bitfields.
    #[default]
    MostSignificantBitFirst,
    /// Least Significant Bit First (Bit 0 is bit offset 0 in a byte).
    ///
    /// Used when bit fields pack from LSB upward within each physical byte.
    LeastSignificantBitFirst,
}

impl BitOrder {
    /// Returns the canonical normative DFDL string value for this bit order.
    ///
    /// # Returns
    /// `"mostSignificantBitFirst"` or `"leastSignificantBitFirst"` per DFDL 1.0 §11.4.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (`dfdl:bitOrder` enumeration)
    #[inline]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        // Map each bit-order variant to its canonical DFDL 1.0 schema token.
        match self {
            Self::MostSignificantBitFirst => "mostSignificantBitFirst",
            Self::LeastSignificantBitFirst => "leastSignificantBitFirst",
        }
    }
}

/// Checkpoint marker for input and output state transactions.
///
/// Captures a complete, zero-allocation snapshot of a `BitReader` or `BitWriter`
/// cursor so speculative branches (points of uncertainty, lookahead, or unparser
/// rollbacks) can rewind cleanly to an arbitrary sub-byte bit boundary.
///
/// # Normative References
/// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Points of Uncertainty and Backtracking)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Checkpoint {
    /// Absolute 0-based bit position in the stream at checkpoint time.
    pub bit_position: BitOffset,
    /// Active bit ordering (`MostSignificantBitFirst` vs `LeastSignificantBitFirst`) at checkpoint.
    pub bit_order: BitOrder,
    /// Partial byte accumulator buffered in a `BitWriter` at checkpoint time.
    ///
    /// Preserved across rollbacks so unaligned output streams restore previously
    /// written prefix bits within the current partial byte.
    pub(crate) writer_bit_buf: u8,
    /// Number of buffered bits (`0..8`) currently valid in `writer_bit_buf` at checkpoint time.
    ///
    /// Always strictly less than 8; when 8 bits accumulate they are flushed to the underlying sink.
    pub(crate) writer_bits_in_buf: u8,
}

impl Checkpoint {
    /// Creates a checkpoint snapshot for a [`BitReader`](crate::io::BitReader).
    ///
    /// Sets writer-only sub-byte accumulator fields to `0`.
    #[inline]
    #[must_use]
    pub const fn for_reader(bit_position: BitOffset, bit_order: BitOrder) -> Self {
        Self {
            bit_position,
            bit_order,
            writer_bit_buf: 0,
            writer_bits_in_buf: 0,
        }
    }

    /// Creates a checkpoint snapshot for a [`BitWriter`](crate::io::BitWriter),
    /// clamping `writer_bits_in_buf` to the invariant range `0..=7`.
    #[inline]
    #[must_use]
    pub(crate) const fn for_writer(
        bit_position: BitOffset,
        bit_order: BitOrder,
        writer_bit_buf: u8,
        writer_bits_in_buf: u8,
    ) -> Self {
        let clamped = if writer_bits_in_buf > 7 {
            7
        } else {
            writer_bits_in_buf
        };
        Self {
            bit_position,
            bit_order,
            writer_bit_buf,
            writer_bits_in_buf: clamped,
        }
    }
}

/// Abstract trait for sequential and seekable byte-oriented data sources.
///
/// All positions are represented as 0-based `BitOffset` values, which are expected
/// to be byte-aligned (divisible by 8) at the `ByteSource` level. Implementations
/// must be panic-free and report EOF or unaligned seeks via `DFDLResult`.
pub trait ByteSource {
    /// Reads a single byte from the source and advances the position by 8 bits.
    ///
    /// # Returns
    /// The next `u8` byte at the current cursor.
    ///
    /// # Errors
    /// Returns an `InsufficientData` / EOF error if no bytes remain.
    fn read_byte(&mut self) -> DFDLResult<u8>;

    /// Reads exactly `buf.len()` bytes into `buf` and advances the position by `buf.len() * 8` bits.
    ///
    /// # Arguments
    /// - `buf`: Destination slice whose length determines the exact number of bytes to read.
    ///
    /// # Errors
    /// Returns an error if fewer than `buf.len()` bytes remain in the source.
    fn read_bytes(&mut self, buf: &mut [u8]) -> DFDLResult<()>;

    /// Returns the current 0-based bit position of the source.
    ///
    /// # Returns
    /// Byte-aligned `BitOffset` corresponding to the next unread byte.
    fn position(&self) -> BitOffset;

    /// Sets the current bit position of the source for seeking or backtracking.
    ///
    /// # Arguments
    /// - `pos`: Target 0-based `BitOffset` (must be byte-aligned, i.e., `pos % 8 == 0`).
    ///
    /// # Errors
    /// Returns an error if `pos` is not byte-aligned or exceeds the source bounds.
    fn set_position(&mut self, pos: BitOffset) -> DFDLResult<()>;

    /// Returns the remaining available bytes in the source from the current position.
    ///
    /// # Returns
    /// Number of unread bytes available before EOF or bounded region end.
    fn remaining_bytes(&self) -> usize;

    /// Peeks up to `max_bytes` from the current position without advancing the cursor,
    /// if contiguous zero-copy slice access is supported by the source.
    ///
    /// # Arguments
    /// - `max_bytes`: Maximum number of contiguous bytes requested in the returned slice.
    ///
    /// # Returns
    /// `Some(&[u8])` with up to `max_bytes` bytes if supported, or `None` otherwise.
    fn peek_slice(&self, max_bytes: usize) -> Option<&[u8]> {
        // Default implementation opts out of zero-copy peeking for non-contiguous sources.
        let _ = max_bytes;
        None
    }

    /// Peeks up to `max_bytes` starting at an absolute 0-based `byte_offset`,
    /// if contiguous zero-copy random-access peeking is supported by the source.
    ///
    /// # Arguments
    /// - `byte_offset`: 0-based byte index from the start of the underlying source.
    /// - `max_bytes`: Maximum number of contiguous bytes requested in the returned slice.
    ///
    /// # Returns
    /// `Some(&[u8])` if supported and within bounds, or `None` otherwise.
    fn peek_slice_at(&self, byte_offset: usize, max_bytes: usize) -> Option<&[u8]> {
        // Default implementation opts out of zero-copy random-access peeking.
        let _ = (byte_offset, max_bytes);
        None
    }

    /// Ensures at least `min_bytes` unread bytes are buffered from the current position.
    ///
    /// For in-memory sources this is an O(1) query equivalent to `remaining_bytes()`.
    /// For pull-streaming sources this pulls chunks on demand until `min_bytes` are buffered,
    /// EOF/disconnection occurs, or a configured buffer limit is reached.
    ///
    /// # Returns
    /// Number of unread bytes available from the current position after pulling.
    fn ensure_available(&mut self, min_bytes: usize) -> usize {
        let _ = min_bytes;
        self.remaining_bytes()
    }

    /// Returns `true` for open pull streams whose total length is not known upfront.
    ///
    /// In-memory sources (`SliceByteSource`) return `false` so callers avoid redundant pulls.
    fn is_streaming(&self) -> bool {
        false
    }

    /// Returns `true` if a streaming source stopped pulling because its buffer cap or OOM limit was hit.
    ///
    /// Callers surface this as `LimitKind::OutOfMemory` rather than `ParseKind::InsufficientData`.
    fn is_limit_exceeded(&self) -> bool {
        false
    }

    /// Releases buffered bytes strictly before `bit_pos` once no backtracking checkpoint needs them.
    ///
    /// In-memory sources treat this as a no-op; streaming sources shrink their sliding window.
    fn discard_before(&mut self, bit_pos: BitOffset) {
        let _ = bit_pos;
    }
}

/// Blanket forwarding implementation of `ByteSource` for mutable references,
/// allowing sub-parsers and adapters to borrow a source (including `?Sized` trait objects)
/// without taking ownership.
impl<T: ByteSource + ?Sized> ByteSource for &mut T {
    /// Forwards `read_byte` to the referent `ByteSource`.
    #[inline]
    fn read_byte(&mut self) -> DFDLResult<u8> {
        // Delegate directly through double dereference to `&mut T`.
        (**self).read_byte()
    }

    /// Forwards `read_bytes` to the referent `ByteSource`.
    #[inline]
    fn read_bytes(&mut self, buf: &mut [u8]) -> DFDLResult<()> {
        // Delegate slice fill to the underlying source.
        (**self).read_bytes(buf)
    }

    /// Forwards `position` to the referent `ByteSource`.
    #[inline]
    fn position(&self) -> BitOffset {
        // Read current bit cursor from the underlying source.
        (**self).position()
    }

    /// Forwards `set_position` to the referent `ByteSource`.
    #[inline]
    fn set_position(&mut self, pos: BitOffset) -> DFDLResult<()> {
        // Seek or rewind the underlying source cursor.
        (**self).set_position(pos)
    }

    /// Forwards `remaining_bytes` to the referent `ByteSource`.
    #[inline]
    fn remaining_bytes(&self) -> usize {
        // Query remaining unread byte count from the underlying source.
        (**self).remaining_bytes()
    }

    /// Forwards `peek_slice` to the referent `ByteSource`.
    #[inline]
    fn peek_slice(&self, max_bytes: usize) -> Option<&[u8]> {
        // Preserve zero-copy slice peeking capability through `&mut T`.
        (**self).peek_slice(max_bytes)
    }

    /// Forwards `peek_slice_at` to the referent `ByteSource`.
    #[inline]
    fn peek_slice_at(&self, byte_offset: usize, max_bytes: usize) -> Option<&[u8]> {
        // Preserve zero-copy random-access peeking through `&mut T`.
        (**self).peek_slice_at(byte_offset, max_bytes)
    }

    /// Forwards `ensure_available` to the referent `ByteSource`.
    #[inline]
    fn ensure_available(&mut self, min_bytes: usize) -> usize {
        (**self).ensure_available(min_bytes)
    }

    /// Forwards `is_streaming` to the referent `ByteSource`.
    #[inline]
    fn is_streaming(&self) -> bool {
        (**self).is_streaming()
    }

    /// Forwards `is_limit_exceeded` to the referent `ByteSource`.
    #[inline]
    fn is_limit_exceeded(&self) -> bool {
        (**self).is_limit_exceeded()
    }

    /// Forwards `discard_before` to the referent `ByteSource`.
    #[inline]
    fn discard_before(&mut self, bit_pos: BitOffset) {
        (**self).discard_before(bit_pos);
    }
}

/// Abstract trait for byte-oriented data sinks supporting transactional rollback.
///
/// Used by `BitWriter` and `UnparserEngine` to emit serialized bytes and rewind
/// output on speculative unparse failures or suspension rollbacks.
pub trait ByteSink {
    /// Writes a single byte to the sink and advances the position by 8 bits.
    ///
    /// # Arguments
    /// - `byte`: Physical byte value to append at the current cursor.
    ///
    /// # Errors
    /// Returns an error if a fixed-capacity sink is full or allocation fails.
    fn write_byte(&mut self, byte: u8) -> DFDLResult<()>;

    /// Writes all bytes in `buf` to the sink in order.
    ///
    /// # Arguments
    /// - `buf`: Slice of bytes to append to the output stream.
    ///
    /// # Errors
    /// Returns an error if capacity is exceeded or allocation fails.
    fn write_bytes(&mut self, buf: &[u8]) -> DFDLResult<()>;

    /// Returns the current 0-based bit position written to the sink.
    ///
    /// # Returns
    /// Byte-aligned `BitOffset` of the end of written data.
    fn position(&self) -> BitOffset;

    /// Truncates or rolls back the sink to a previous byte-aligned position.
    ///
    /// # Arguments
    /// - `pos`: Target 0-based `BitOffset` (must be byte-aligned and within written bounds).
    ///
    /// # Errors
    /// Returns an error if `pos` is unaligned or exceeds the currently written extent.
    fn set_position(&mut self, pos: BitOffset) -> DFDLResult<()>;

    /// Returns the optional maximum output byte cap enforced by this sink, if any (`AUD-M10`).
    #[inline]
    fn max_bytes(&self) -> Option<usize> {
        None
    }
}

/// Blanket forwarding implementation of `ByteSink` for mutable references,
/// allowing sub-unparsers and `BitWriter` wrappers to borrow a sink without ownership.
impl<T: ByteSink + ?Sized> ByteSink for &mut T {
    /// Forwards `write_byte` to the referent `ByteSink`.
    #[inline]
    fn write_byte(&mut self, byte: u8) -> DFDLResult<()> {
        // Delegate single-byte write to the underlying sink.
        (**self).write_byte(byte)
    }

    /// Forwards `write_bytes` to the referent `ByteSink`.
    #[inline]
    fn write_bytes(&mut self, buf: &[u8]) -> DFDLResult<()> {
        // Delegate bulk slice write to the underlying sink.
        (**self).write_bytes(buf)
    }

    /// Forwards `position` to the referent `ByteSink`.
    #[inline]
    fn position(&self) -> BitOffset {
        // Query current written bit cursor from the underlying sink.
        (**self).position()
    }

    /// Forwards `set_position` to the referent `ByteSink`.
    #[inline]
    fn set_position(&mut self, pos: BitOffset) -> DFDLResult<()> {
        // Truncate/rewind the underlying sink to `pos`.
        (**self).set_position(pos)
    }

    #[inline]
    fn max_bytes(&self) -> Option<usize> {
        (**self).max_bytes()
    }
}

/// Direction-agnostic bit-level cursor abstraction implemented by [`BitReader`] and [`BitWriter`].
///
/// Allows shared framing helpers in `dfdl-kernel` (`ensure_bit_order_at`, `align_cursor_to`,
/// `apply_left_framing_at`, `apply_trailing_skip_at`) to execute identically on parse and unparse
/// streams via zero-cost static monomorphization.
///
/// [`BitReader`]: crate::io::BitReader
/// [`BitWriter`]: crate::io::BitWriter
pub trait BitCursor {
    /// Returns the current 0-based absolute bit position in the stream.
    fn cursor_bit_position(&self) -> usize;

    /// Returns the active [`BitOrder`] governing intra-byte bit significance.
    fn cursor_bit_order(&self) -> BitOrder;

    /// Updates the active [`BitOrder`] without checking byte alignment (callers check first).
    fn set_cursor_bit_order(&mut self, order: BitOrder);

    /// Advances the stream by `bits` framing bits: skips input bits on [`BitReader`] or emits
    /// `fill_byte` padding bits on [`BitWriter`].
    ///
    /// [`BitReader`]: crate::io::BitReader
    /// [`BitWriter`]: crate::io::BitWriter
    ///
    /// # Errors
    /// Propagates EOF/limit errors on reads or sink I/O errors on writes.
    fn advance_framing_bits(&mut self, bits: usize, fill_byte: u8) -> DFDLResult<()>;
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
/// Unit tests for I/O ordering defaults.
mod tests {
    use super::*;

    /// Verifies that `ByteOrder::default()` is `BigEndian` and
    /// `BitOrder::default()` is `MostSignificantBitFirst` per DFDL 1.0 §11.3–11.4.
    #[test]
    fn test_enum_defaults() {
        // Assert: default byte and bit ordering match normative DFDL defaults.
        assert_eq!(ByteOrder::default(), ByteOrder::BigEndian);
        assert_eq!(BitOrder::default(), BitOrder::MostSignificantBitFirst);
    }
}
