//! Bit-addressable transactional reader (`BitReader`) and writer (`BitWriter`).
//!
//! This module implements bit-granular I/O on top of byte-oriented `ByteSource`
//! and `ByteSink` abstractions for DFDL 1.0 binary parsing and unparsing.
//!
//! # Architecture Role
//!
//! `BitReader<S>` and `BitWriter<W>` sit between raw byte backing stores (slices, bounded sub-streams,
//! growable buffers) and DFDL runtime codecs:
//! - Primitive integer, boolean, floating-point, and packed-decimal decoders/encoders read and write
//!   arbitrary bit widths (`0..=64` bits per primitive operation, or up to `128` bits for lookahead).
//! - Framing and alignment primitives query `is_byte_aligned()`, call `align_to_byte()` / `flush_align()`,
//!   and enforce bounded element lengths via `bit_limit`.
//! - Speculative parsing and Points of Uncertainty (PoUs) rely on `checkpoint()` and `rollback()` to
//!   restore exact bit position, `bit_order`, and partial-byte buffering state in O(1) time.
//! - Unparser suspensions create offset-seeded writers via `BitWriter::with_bit_offset` so deferred
//!   fragments maintain exact modulo-8 phase alignment prior to final stream stitching.
//!
//! # Key Invariants
//!
//! - **Reader Accumulator (`BitReader<S>`)**:
//!   - `bit_buf: u64` acts as a shift-register cache holding `bits_in_buf` (`0..=64`) unread bits that
//!     have already been pulled from `source`.
//!   - Logical reader position satisfies `reader.position().0 == source.position().0 - bits_in_buf`.
//!   - Under `BitOrder::MostSignificantBitFirst` (MSBF), older unread bits reside at bits
//!     `[bits_in_buf - 1 .. 0]` and incoming bytes shift in at the least-significant end:
//! ```text
//! MSBF bit_buf (64-bit register):
//!   [ 0 .. 0 | oldest unread bits (popped from top) | newest byte (shifted in from LSB) ]
//!              ^-- bit (bits_in_buf - 1)              ^-- bit 0
//! ```
//!   - Under `BitOrder::LeastSignificantBitFirst` (LSBF), older unread bits reside at bit `0` upward
//!     and incoming bytes are placed at bit offset `bits_in_buf`:
//! ```text
//! LSBF bit_buf (64-bit register):
//!   [ 0 .. 0 | newest byte (placed at bits_in_buf) | oldest unread bits (popped from bit 0) ]
//!                                                      ^-- bit 0
//! ```
//! - **Writer Staging (`BitWriter<W>`)**:
//!   - `bit_buf: u8` holds only the incomplete sub-byte tail (`bits_in_buf` in `0..8`) not yet flushed
//!     to `sink`; completed bytes are emitted immediately via `u64` bulk staging.
//!   - Logical writer position satisfies
//!     `writer.position().0 == bit_offset_base + sink.position().0 + bits_in_buf`.
//!   - `bits_in_buf == position().0 % 8` holds even for suspended segments seeded via `with_bit_offset`.
//!   - Under MSBF, buffered bits shift left as new bits enter at the LSB; under LSBF, new bits are
//!     ORed at `bits_in_buf` and whole bytes flush from the LSB via `to_le_bytes()`.
//!
//! # Bit Order vs. Byte Order
//!
//! `BitReader` and `BitWriter` apply `BitOrder` (`MostSignificantBitFirst` vs.
//! `LeastSignificantBitFirst`) whenever packing or unpacking sub-byte fields and when choosing
//! big-endian vs. little-endian whole-word fast paths. `ByteOrder` (`BigEndian` vs. `LittleEndian`)
//! is carried as stream metadata for higher-level numeric codecs (`order_integer_bytes`), which
//! reorder multi-byte representations after bit extraction.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) — Points of Uncertainty and backtracking
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) — Byte Order (`bigEndian` / `littleEndian`)
//! - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) — Bit Order (`mostSignificantBitFirst` / `leastSignificantBitFirst`)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Aligned Data and framing boundaries
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Length Properties and bit-length bounds
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) — Binary Numbers

use crate::io::traits::{BitOrder, ByteOrder, ByteSink, ByteSource, Checkpoint};
use dfdl_types::error::{DFDLError, DFDLResult};
use dfdl_types::BitOffset;

/// Computes a right-aligned `u64` bitmask with the lowest `n` bits set to `1`.
///
/// Used across `BitReader` and `BitWriter` to isolate sub-word fields without triggering
/// Rust's shift-overflow checks when `n == 64`.
///
/// # Arguments
///
/// * `n` - Number of least-significant bits to set (`0..=64`; values `>= 64` saturate to `64`).
///
/// # Returns
///
/// A `u64` mask with bits `[0..min(n, 64))` set to `1` and all higher bits set to `0`
/// (`0` when `n == 0`, `u64::MAX` when `n >= 64`).
#[inline]
const fn bit_mask_u64(n: usize) -> u64 {
    // Saturate at 64 bits to avoid undefined/panicking `1u64 << 64` shift overflow.
    if n >= 64 {
        u64::MAX
    } else {
        (1u64 << n).saturating_sub(1)
    }
}

/// Transactional bit-addressable reader backed by a 64-bit shift-register accumulator.
///
/// `BitReader<S>` wraps any `ByteSource` (including dynamically
/// sized trait objects via `S: ByteSource + ?Sized`) and exposes bit-granular reads, lookahead,
/// byte alignment, bit-length limits, and O(1) checkpoint/rollback for DFDL speculative parsing.
///
/// # Type Parameters
///
/// * `S` - Underlying byte source implementing `ByteSource`. The `?Sized` bound on the tail
///   field permits unsized coercion from `&mut BitReader<ConcreteSource>` to `&mut BitReader<dyn ByteSource>`.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) — Points of Uncertainty
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) — Byte Order
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) — Bit Order
pub struct BitReader<S: ByteSource + ?Sized> {
    /// Active bit ordering (`MostSignificantBitFirst` or `LeastSignificantBitFirst`) governing
    /// how bits are unpacked from each byte.
    bit_order: BitOrder,
    /// Active byte ordering (`BigEndian` or `LittleEndian`) retained as stream metadata for
    /// multi-byte scalar decoders.
    byte_order: ByteOrder,
    /// 64-bit shift-register accumulator storing prefetched unread bits from `source`.
    bit_buf: u64,
    /// Number of valid unread bits currently resident in `bit_buf` (`0..=64`).
    bits_in_buf: usize,
    /// Optional exclusive upper bound on readable stream position, expressed in absolute bits
    /// from the start of `source` (0-based).
    bit_limit: Option<usize>,
    /// When `true`, suppresses `is_document_eof()` and `reaches_document_eof_after_bytes()` even if
    /// `source` reaches its local end, indicating this reader covers an intermediate sub-stream.
    not_document_eof: bool,
    // Tail DST field enables unsized coercion (`&mut BitReader<S>` -> `&mut BitReader<dyn ByteSource>`).
    /// Underlying byte-addressed data source supplying input bytes.
    source: S,
}

impl<S: ByteSource + core::fmt::Debug + ?Sized> core::fmt::Debug for BitReader<S> {
    /// Formats the reader's bit/byte ordering, accumulator state, active limit, and underlying source.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("BitReader")
            .field("bit_order", &self.bit_order)
            .field("byte_order", &self.byte_order)
            .field("bit_buf", &self.bit_buf)
            .field("bits_in_buf", &self.bits_in_buf)
            .field("bit_limit", &self.bit_limit)
            .field("not_document_eof", &self.not_document_eof)
            .field("source", &&self.source)
            .finish()
    }
}

impl<S: ByteSource> BitReader<S> {
    /// Creates a new `BitReader` wrapping a byte source with an empty accumulator and no bit limit.
    ///
    /// # Arguments
    ///
    /// * `source` - Backing byte source positioned at its initial offset.
    /// * `bit_order` - Initial `dfdl:bitOrder` for sub-byte bit extraction.
    /// * `byte_order` - Initial `dfdl:byteOrder` metadata exposed to multi-byte codecs.
    ///
    /// # Returns
    ///
    /// An initialized `BitReader<S>` ready to read from `source`'s current position.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) — Byte Order
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) — Bit Order
    #[inline]
    pub fn new(source: S, bit_order: BitOrder, byte_order: ByteOrder) -> Self {
        Self {
            bit_order,
            byte_order,
            bit_buf: 0,
            bits_in_buf: 0,
            bit_limit: None,
            not_document_eof: false,
            source,
        }
    }
}

impl<S: ByteSource + ?Sized> BitReader<S> {
    /// Marks whether this reader operates on a mid-document bounded sub-stream.
    ///
    /// When `not_doc_eof` is `true`, `is_document_eof()` and `reaches_document_eof_after_bytes()`
    /// unconditionally return `false` because exhausting the sub-stream does not imply the outer
    /// DFDL document has ended.
    ///
    /// # Arguments
    ///
    /// * `not_doc_eof` - `true` if trailing data exists beyond `source` in the enclosing document.
    #[inline]
    pub fn set_not_document_eof(&mut self, not_doc_eof: bool) {
        self.not_document_eof = not_doc_eof;
    }

    /// Returns the active bit ordering mode (`MostSignificantBitFirst` or `LeastSignificantBitFirst`).
    ///
    /// # Returns
    ///
    /// Current `BitOrder` governing sub-byte extraction and multi-byte aligned word reads.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) — Bit Order
    #[inline]
    #[must_use]
    pub const fn bit_order(&self) -> BitOrder {
        self.bit_order
    }

    /// Updates the active bit ordering mode, rewinding any whole prefetched bytes first.
    ///
    /// Because `bit_buf` packs incoming bytes according to the active `BitOrder`, switching bit
    /// order while whole unread bytes remain prefetched in `bit_buf` would misinterpret those
    /// bytes. Rewinding whole bytes onto `source` preserves any sub-byte remainder (`0..8` bits)
    /// while ensuring subsequent bytes are re-fetched under the new ordering.
    ///
    /// # Arguments
    ///
    /// * `bit_order` - New `dfdl:bitOrder` to apply to subsequent reads.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) — Bit Order
    ///
    /// Prefer [`Self::try_set_bit_order`] for schema-driven transitions where DFDL 1.0 §11.4
    /// requires byte alignment before switching bit order.
    #[inline]
    pub fn set_bit_order(&mut self, bit_order: BitOrder) {
        if bit_order != self.bit_order {
            // Rewind whole cached bytes so they are re-decoded under the new bit ordering.
            let _ = self.rewind_unread_whole_bytes();
            self.bit_order = bit_order;
        }
    }

    /// Switches `dfdl:bitOrder`, enforcing DFDL 1.0 §11.4 byte-boundary alignment.
    ///
    /// # Arguments
    ///
    /// * `bit_order` - New `dfdl:bitOrder` to apply to subsequent reads.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` when switching bit order at a non-byte-aligned bit offset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) — Bit Order
    pub fn try_set_bit_order(&mut self, bit_order: BitOrder) -> DFDLResult<()> {
        if bit_order != self.bit_order && !self.position().0.is_multiple_of(8) {
            return Err(DFDLError::sde_static(
                dfdl_types::SdeKind::NotByteAligned,
                "Schema Definition Error: dfdl:bitOrder may only change on a byte boundary",
            ));
        }
        self.set_bit_order(bit_order);
        Ok(())
    }

    /// Rewinds whole unread bytes buffered in `bit_buf` back onto `self.source`, keeping
    /// only any sub-byte remainder (`0..8` bits) in `bit_buf`.
    ///
    /// This preserves the logical `position()` invariant (`source.position() - bits_in_buf`) while
    /// enabling direct byte-level operations (`read_bytes`, `align_to_byte`, `set_bit_order`) on
    /// `source`.
    ///
    /// # Returns
    ///
    /// `Ok(())` on success, or propagates any `DFDLError` from `source.set_position()`.
    fn rewind_unread_whole_bytes(&mut self) -> DFDLResult<()> {
        let whole = self.bits_in_buf / 8;
        if whole == 0 {
            return Ok(());
        }
        // Seek `source` backward by the exact number of whole buffered bytes.
        let rewound_bits = whole.saturating_mul(8);
        let target = BitOffset(self.source.position().0.saturating_sub(rewound_bits));
        self.source.set_position(target)?;
        let rem = self.bits_in_buf % 8;
        if rem == 0 {
            // No fractional bits remain; clear the accumulator completely.
            self.bit_buf = 0;
            self.bits_in_buf = 0;
        } else {
            // Retain only the `rem` unconsumed bits of the partially read byte.
            match self.bit_order {
                BitOrder::MostSignificantBitFirst => {
                    // In MSBF, the oldest fractional bits sit above the `rewound_bits` whole-byte tail.
                    self.bit_buf >>= rewound_bits;
                    self.bit_buf &= bit_mask_u64(rem);
                }
                BitOrder::LeastSignificantBitFirst => {
                    // In LSBF, the oldest fractional bits already occupy the lowest `rem` bits.
                    self.bit_buf &= bit_mask_u64(rem);
                }
            }
            self.bits_in_buf = rem;
        }
        Ok(())
    }

    /// Refills up to 64 total bits (in whole-byte increments) into the 64-bit shift-register
    /// buffer while respecting `source.remaining_bytes()` and `bit_limit`.
    ///
    /// Prefetching multiple bytes per call amortizes virtual dispatch overhead across `ByteSource`
    /// while ensuring the logical stream does not consume beyond the byte containing `bit_limit`.
    ///
    /// # Returns
    ///
    /// `Ok(())` after filling as many whole bytes as fit and are permitted, or propagates I/O errors
    /// from `source`.
    #[inline]
    fn refill_bits(&mut self) -> DFDLResult<()> {
        // Only whole bytes can be pulled from `ByteSource`; compute free whole-byte capacity.
        let space_bytes = 64usize.saturating_sub(self.bits_in_buf) / 8;
        if space_bytes == 0 {
            return Ok(());
        }
        let source_rem = self.source.remaining_bytes();
        // Round any remaining bit-limit budget up to whole bytes so the final partial byte is loaded.
        let limit_bytes = if let Some(limit) = self.bit_limit {
            limit.saturating_sub(self.source.position().0).div_ceil(8)
        } else {
            usize::MAX
        };
        let to_read = space_bytes.min(source_rem).min(limit_bytes);
        if to_read == 0 {
            return Ok(());
        }
        // Fast path for a single byte avoids stack scratch-buffer zeroing and slice dispatch.
        if to_read == 1 {
            let b = self.source.read_byte()? as u64;
            match self.bit_order {
                BitOrder::MostSignificantBitFirst => {
                    self.bit_buf = (self.bit_buf << 8) | b;
                }
                BitOrder::LeastSignificantBitFirst => {
                    self.bit_buf |= b << self.bits_in_buf;
                }
            }
            self.bits_in_buf = self.bits_in_buf.saturating_add(8);
            return Ok(());
        }
        // Multi-byte batch refill using a fixed 8-byte stack buffer.
        let mut scratch = [0u8; 8];
        if let Some(sub) = scratch.get_mut(..to_read) {
            self.source.read_bytes(sub)?;
            match self.bit_order {
                BitOrder::MostSignificantBitFirst => {
                    if to_read == 8 {
                        // Full 8-byte load replaces an empty accumulator directly in big-endian order.
                        self.bit_buf = u64::from_be_bytes(scratch);
                    } else {
                        // Right-align the `to_read` big-endian bytes, then append below existing bits.
                        let word_shift = 8usize.saturating_sub(to_read).saturating_mul(8) as u32;
                        let word = u64::from_be_bytes(scratch).wrapping_shr(word_shift);
                        let buf_shift = to_read.saturating_mul(8) as u32;
                        self.bit_buf = self.bit_buf.wrapping_shl(buf_shift) | word;
                    }
                }
                BitOrder::LeastSignificantBitFirst => {
                    // Unused trailing bytes in `scratch` are zero, so `from_le_bytes` places bytes
                    // sequentially starting at bit 0.
                    let word = u64::from_le_bytes(scratch);
                    if to_read == 8 {
                        self.bit_buf = word;
                    } else {
                        self.bit_buf |= word.wrapping_shl(self.bits_in_buf as u32);
                    }
                }
            }
            self.bits_in_buf = self.bits_in_buf.saturating_add(to_read.saturating_mul(8));
        }
        Ok(())
    }

    /// Extracts `count` (`1..=64`) bits that are already resident in `bit_buf`.
    ///
    /// # Arguments
    ///
    /// * `count` - Number of bits to pop; caller must ensure `count <= self.bits_in_buf` and
    ///   `count <= 64`.
    ///
    /// # Returns
    ///
    /// Right-aligned `u64` containing the extracted `count` bits.
    #[inline]
    fn pop_buffered_bits(&mut self, count: usize) -> u64 {
        let mask = bit_mask_u64(count);
        match self.bit_order {
            BitOrder::MostSignificantBitFirst => {
                // Consume from the high end of the active `[0..bits_in_buf)` window and mask off consumed bits.
                let shift = self.bits_in_buf.saturating_sub(count);
                let val = (self.bit_buf >> shift) & mask;
                self.bits_in_buf = shift;
                self.bit_buf &= bit_mask_u64(shift);
                val
            }
            BitOrder::LeastSignificantBitFirst => {
                // Consume from bit 0 upward, then shift remaining unread bits down to bit 0.
                let val = self.bit_buf & mask;
                self.bit_buf = if count >= 64 {
                    0
                } else {
                    self.bit_buf >> count
                };
                self.bits_in_buf = self.bits_in_buf.saturating_sub(count);
                val
            }
        }
    }

    /// Returns the active byte ordering mode (`BigEndian` or `LittleEndian`).
    ///
    /// # Returns
    ///
    /// Current `ByteOrder` metadata associated with this reader.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) — Byte Order
    #[inline]
    #[must_use]
    pub const fn byte_order(&self) -> ByteOrder {
        self.byte_order
    }

    /// Returns the current 0-based logical bit position in the underlying source.
    ///
    /// Computed as `source.position().0 - bits_in_buf` so prefetched bits in the shift-register
    /// accumulator do not prematurely advance the caller-visible cursor.
    ///
    /// # Returns
    ///
    /// A `BitOffset` representing the exact number of bits logically consumed so far.
    pub fn position(&self) -> BitOffset {
        let byte_pos = self.source.position();
        let unread_bits = self.bits_in_buf;
        BitOffset(byte_pos.0.saturating_sub(unread_bits))
    }

    /// Sets or clears an optional absolute bit limit on the reader.
    ///
    /// When `Some(limit)` is active, reads, skips, byte alignment, and `available_bits()` cannot
    /// advance past bit offset `limit` (0-based from the start of `source`).
    ///
    /// # Arguments
    ///
    /// * `limit` - `Some(bit_offset)` to enforce an upper bound, or `None` to remove any limit.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Length Properties
    #[inline]
    pub fn set_bit_limit(&mut self, limit: Option<usize>) {
        self.bit_limit = limit;
    }

    /// Returns the active absolute bit limit, if any (`Some(bit_offset)` or `None`).
    ///
    /// # Returns
    ///
    /// `Some(limit)` when bounded by an explicit or delimited region, or `None` when unbounded.
    #[inline]
    #[must_use]
    pub const fn bit_limit(&self) -> Option<usize> {
        self.bit_limit
    }

    /// Peeks up to `max_bytes` directly from the underlying byte source without advancing position.
    ///
    /// Returns `None` if the reader is not currently byte-aligned or if the underlying `ByteSource`
    /// does not support zero-copy slice peeking. When whole prefetched bytes sit in `bit_buf`,
    /// this peeks at the logical `position() / 8` byte offset rather than `source.position()`.
    ///
    /// # Arguments
    ///
    /// * `max_bytes` - Maximum number of contiguous bytes requested.
    ///
    /// # Returns
    ///
    /// `Some(&[u8])` bounded by `max_bytes` and any active `bit_limit`, or `None` when unaligned
    /// or unsupported by `source`.
    #[inline]
    #[must_use]
    pub fn peek_bytes(&self, max_bytes: usize) -> Option<&[u8]> {
        if !self.is_byte_aligned() {
            return None;
        }
        // Clamp peek length so it cannot expose bytes past an active `bit_limit`.
        let allowed = if let Some(limit) = self.bit_limit {
            let rem_bits = limit.saturating_sub(self.position().0);
            max_bytes.min(rem_bits / 8)
        } else {
            max_bytes
        };
        if self.bits_in_buf == 0 {
            self.source.peek_slice(allowed)
        } else {
            // Prefetched whole bytes reside in `bit_buf`; peek at the logical byte cursor instead.
            let byte_pos = self.position().0 / 8;
            self.source.peek_slice_at(byte_pos, allowed)
        }
    }

    /// Returns `true` if the reader is currently aligned to an 8-bit whole-byte boundary.
    ///
    /// Because `source.position()` is always a multiple of 8 bits, alignment depends solely on
    /// whether `bits_in_buf` is a multiple of 8.
    ///
    /// # Returns
    ///
    /// `true` when `position().0 % 8 == 0`, or `false` when mid-byte.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Aligned Data
    #[inline]
    #[must_use]
    pub const fn is_byte_aligned(&self) -> bool {
        self.bits_in_buf.is_multiple_of(8)
    }

    /// Returns the number of remaining readable bits from the current position, bounded by any
    /// active `bit_limit`.
    ///
    /// # Returns
    ///
    /// Minimum of unread bits in `source` (including `bits_in_buf`) and `limit - position()`, if
    /// `bit_limit` is set.
    #[inline]
    #[must_use]
    pub fn available_bits(&self) -> usize {
        let mut available = self
            .source
            .remaining_bytes()
            .saturating_mul(8)
            .saturating_add(self.bits_in_buf);
        if let Some(limit) = self.bit_limit {
            available = available.min(limit.saturating_sub(self.position().0));
        }
        available
    }

    /// Constructs a standardized `DFDLErrorKind::Parse` error for insufficient input bits.
    ///
    /// Attaches `needed` via `.with_shortage_bits(needed)` so streaming/retry callers can distinguish
    /// short reads from structural parse failures.
    ///
    /// # Arguments
    ///
    /// * `needed` - Number of bits required by the failing read or lookahead operation.
    ///
    /// # Returns
    ///
    /// A populated `DFDLError` describing the requested vs. available bit counts.
    #[cold]
    pub fn insufficient_bits_err(&self, needed: usize) -> DFDLError {
        let available = self.available_bits();
        let msg = alloc::format!(
            "Parse Error: Insufficient bits in data. Needed {} bit(s) but found only {} available (Insufficient binary data for primitive scalar)",
            needed,
            available
        );
        DFDLError::parse(dfdl_types::ParseKind::InsufficientData, &msg).with_shortage_bits(needed)
    }

    /// Reads `num_bits` (`0..=64`) from the stream and returns them right-aligned in a `u64`.
    ///
    /// Execution follows three tiers for throughput and atomicity:
    /// 1. Buffered fast-path when `num_bits <= self.bits_in_buf`.
    /// 2. Aligned whole-word fast-path (`8`, `16`, `32`, `64` bits) when `bits_in_buf == 0`, reading
    ///    directly from `source` without shift-register staging.
    /// 3. General refill-and-combine path, checkpointing before draining partial buffered bits so
    ///    any failure leaves the reader position unchanged.
    ///
    /// # Arguments
    ///
    /// * `num_bits` - Number of bits to read (`0..=64`).
    ///
    /// # Returns
    ///
    /// Right-aligned `u64` value (`0` when `num_bits == 0`).
    ///
    /// # Errors
    ///
    /// * `DFDLErrorKind::ImplementationLimit` if `num_bits > 64`.
    /// * `DFDLErrorKind::Parse` (with shortage bits) if fewer than `num_bits` remain before EOF or
    ///   `bit_limit`, leaving reader state unmodified.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) — Bit Order
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) — Binary Numbers
    #[inline]
    pub fn read_bits(&mut self, num_bits: usize) -> DFDLResult<u64> {
        if num_bits == 0 {
            return Ok(0);
        }
        if num_bits > 64 {
            return Err(DFDLError::limit(
                dfdl_types::LimitKind::General,
                "Cannot read more than 64 bits in a single primitive operation",
            ));
        }

        // Enforce active `bit_limit` before mutating accumulator or source state.
        if let Some(limit) = self.bit_limit {
            if self.position().0.saturating_add(num_bits) > limit {
                return Err(self.insufficient_bits_err(num_bits));
            }
        }

        // Fast-path: requested bits are already buffered inside the 64-bit shift register.
        if num_bits <= self.bits_in_buf {
            return Ok(self.pop_buffered_bits(num_bits));
        }

        // Aligned whole-word fast-path when accumulator has no buffered partial bytes.
        // Preserve fatal `ByteSource` errors verbatim instead of downgrading them to EOF (`AUD-L03`).
        if self.bits_in_buf == 0 && matches!(num_bits, 8 | 16 | 32 | 64) {
            if num_bits == 8 {
                // Single-byte aligned read is identical for MSBF and LSBF.
                return self.source.read_byte().map(|b| b as u64).map_err(|e| {
                    if e.is_fatal() {
                        e
                    } else {
                        self.insufficient_bits_err(8)
                    }
                });
            }
            match self.bit_order {
                BitOrder::MostSignificantBitFirst => match num_bits {
                    16 => {
                        // Direct aligned 16-bit MSBF read (big-endian bit assembly).
                        let mut arr = [0u8; 2];
                        self.source.read_bytes(&mut arr).map_err(|e| {
                            if e.is_fatal() {
                                e
                            } else {
                                self.insufficient_bits_err(16)
                            }
                        })?;
                        return Ok(u16::from_be_bytes(arr) as u64);
                    }
                    32 => {
                        // Direct aligned 32-bit MSBF read.
                        let mut arr = [0u8; 4];
                        self.source.read_bytes(&mut arr).map_err(|e| {
                            if e.is_fatal() {
                                e
                            } else {
                                self.insufficient_bits_err(32)
                            }
                        })?;
                        return Ok(u32::from_be_bytes(arr) as u64);
                    }
                    64 => {
                        // Direct aligned 64-bit MSBF read.
                        let mut arr = [0u8; 8];
                        self.source.read_bytes(&mut arr).map_err(|e| {
                            if e.is_fatal() {
                                e
                            } else {
                                self.insufficient_bits_err(64)
                            }
                        })?;
                        return Ok(u64::from_be_bytes(arr));
                    }
                    _ => {}
                },
                BitOrder::LeastSignificantBitFirst => match num_bits {
                    16 => {
                        // Direct aligned 16-bit LSBF read (little-endian bit assembly).
                        let mut arr = [0u8; 2];
                        self.source.read_bytes(&mut arr).map_err(|e| {
                            if e.is_fatal() {
                                e
                            } else {
                                self.insufficient_bits_err(16)
                            }
                        })?;
                        return Ok(u16::from_le_bytes(arr) as u64);
                    }
                    32 => {
                        // Direct aligned 32-bit LSBF read.
                        let mut arr = [0u8; 4];
                        self.source.read_bytes(&mut arr).map_err(|e| {
                            if e.is_fatal() {
                                e
                            } else {
                                self.insufficient_bits_err(32)
                            }
                        })?;
                        return Ok(u32::from_le_bytes(arr) as u64);
                    }
                    64 => {
                        // Direct aligned 64-bit LSBF read.
                        let mut arr = [0u8; 8];
                        self.source.read_bytes(&mut arr).map_err(|e| {
                            if e.is_fatal() {
                                e
                            } else {
                                self.insufficient_bits_err(64)
                            }
                        })?;
                        return Ok(u64::from_le_bytes(arr));
                    }
                    _ => {}
                },
            }
        }

        // Refill up to 64 bits and retry the fast buffered pop.
        self.refill_bits()?;
        if num_bits <= self.bits_in_buf {
            return Ok(self.pop_buffered_bits(num_bits));
        }

        // Fail before mutating state if the source lacks enough bits for the split read.
        if self.available_bits() < num_bits {
            return Err(self.insufficient_bits_err(num_bits));
        }

        // Only reachable when `bits_in_buf > 0` had fractional bits and `num_bits > bits_in_buf`
        // (e.g. reading 57..=64 bits while unaligned). Drain first chunk, read final tail byte, combine.
        if self.bits_in_buf == 0 {
            return Err(self.insufficient_bits_err(num_bits));
        }
        // Checkpoint before popping `first_bits` so a refill failure rolls back cleanly.
        let cp = self.checkpoint();
        let first_bits = self.bits_in_buf;
        let rem_bits = num_bits.saturating_sub(first_bits);
        let first_val = self.pop_buffered_bits(first_bits);
        if let Err(err) = self.refill_bits() {
            let _ = self.rollback(cp);
            return Err(err);
        }
        if rem_bits > self.bits_in_buf {
            let _ = self.rollback(cp);
            return Err(self.insufficient_bits_err(num_bits));
        }
        let second_val = self.pop_buffered_bits(rem_bits);
        // Reassemble the two segments according to active bit significance.
        let combined = match self.bit_order {
            BitOrder::MostSignificantBitFirst => (first_val << rem_bits) | second_val,
            BitOrder::LeastSignificantBitFirst => first_val | (second_val << first_bits),
        };
        Ok(combined)
    }

    /// Advances the reader forward by `bits` without returning the skipped bits.
    ///
    /// Drains any buffered bits first, seeks over whole bytes directly on `source` in O(1),
    /// and reads any trailing sub-byte remainder. Checkpoints before mutating state so any
    /// source seek or read error rolls back atomically.
    ///
    /// # Arguments
    ///
    /// * `bits` - Number of bits to skip (`0` is a no-op).
    ///
    /// # Errors
    ///
    /// * `DFDLErrorKind::Parse` if `bits > self.available_bits()`, if bit-position addition
    ///   overflows, or if `source.set_position()` fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) — Alignment
    pub fn skip_bits(&mut self, mut bits: usize) -> DFDLResult<()> {
        if bits == 0 {
            return Ok(());
        }

        // Pre-validate availability so insufficient-data skips fail fast without side effects.
        if bits > self.available_bits() {
            return Err(DFDLError::parse_static(
                dfdl_types::ParseKind::InsufficientData,
                "Insufficient binary data to skip bits",
            ));
        }

        let cp = self.checkpoint();
        // Drain as much of the skip count as possible from already-buffered bits.
        if self.bits_in_buf > 0 {
            let take = bits.min(self.bits_in_buf);
            let _ = self.pop_buffered_bits(take);
            bits = bits.saturating_sub(take);
        }

        // Fast-path: skip whole bytes directly on source once buffer is empty
        if bits >= 8 {
            let whole_bytes = bits / 8;
            let whole_bits = whole_bytes.saturating_mul(8);
            let cur = self.source.position();
            // Guard against `BitOffset` overflow on extreme skip distances.
            let target = match cur.checked_add(dfdl_types::BitOffset(whole_bits)) {
                Some(t) => t,
                None => {
                    let _ = self.rollback(cp);
                    return Err(DFDLError::parse_static(
                        dfdl_types::ParseKind::ValueOutOfRange,
                        "Bit position overflow during skip",
                    ));
                }
            };
            if let Err(err) = self.source.set_position(target) {
                let _ = self.rollback(cp);
                return Err(err);
            }
            bits = bits.saturating_sub(whole_bits);
        }

        // Consume any residual 1..=7 bits via `read_bits` to seed the sub-byte buffer.
        if bits > 0 {
            if let Err(err) = self.read_bits(bits) {
                let _ = self.rollback(cp);
                return Err(err);
            }
        }
        Ok(())
    }

    /// Reads exactly `buf.len()` bytes into `buf`.
    ///
    /// Rewinds any whole prefetched bytes first. If the reader is byte-aligned (`bits_in_buf == 0`),
    /// delegates directly to `ByteSource::read_bytes` for maximum bulk throughput; otherwise,
    /// extracts bytes bit-by-bit atomically under a checkpoint so short reads leave position intact.
    ///
    /// # Arguments
    ///
    /// * `buf` - Destination slice whose length determines the exact byte count to read (`0` is a no-op).
    ///
    /// # Errors
    ///
    /// * `DFDLErrorKind::Parse` if `buf.len() * 8` exceeds `bit_limit` or `available_bits()`, or if
    ///   `source.read_bytes()` fails.
    pub fn read_bytes(&mut self, buf: &mut [u8]) -> DFDLResult<()> {
        if buf.is_empty() {
            return Ok(());
        }

        // Check `bit_limit` upfront before rewinding or touching the source cursor.
        let total_bits = buf.len().saturating_mul(8);
        if let Some(limit) = self.bit_limit {
            if self.position().0.saturating_add(total_bits) > limit {
                return Err(DFDLError::parse_static(
                    dfdl_types::ParseKind::InsufficientData,
                    "Insufficient binary data for byte block",
                ));
            }
        }

        self.rewind_unread_whole_bytes()?;
        if self.bits_in_buf == 0 {
            // Byte-aligned bulk read directly from the underlying `ByteSource`.
            self.source.read_bytes(buf)
        } else {
            // Unaligned read: verify total bits before checkpointing per-byte extraction.
            if total_bits > self.available_bits() {
                return Err(DFDLError::parse_static(
                    dfdl_types::ParseKind::InsufficientData,
                    "Insufficient binary data for byte block",
                ));
            }
            let cp = self.checkpoint();
            for b in buf.iter_mut() {
                match self.read_bits(8) {
                    Ok(v) => *b = v as u8,
                    Err(err) => {
                        let _ = self.rollback(cp);
                        return Err(err);
                    }
                }
            }
            Ok(())
        }
    }

    /// Aligns the reader to the next whole-byte boundary, discarding any unread bits in the
    /// current partial byte while respecting an active `bit_limit`.
    ///
    /// Rewinds whole prefetched bytes first so only the sub-byte remainder (`0..8` bits) is
    /// discarded. If `bit_limit` falls inside the current partial byte, advances only up to
    /// `bit_limit` rather than overshooting the bounded window.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Aligned Data
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) — Alignment
    pub fn align_to_byte(&mut self) {
        let _ = self.rewind_unread_whole_bytes();
        if self.bits_in_buf > 0 {
            // Never discard past an active `bit_limit` inside a partially bounded byte.
            let drop_bits = match self.bit_limit {
                Some(limit) => self
                    .bits_in_buf
                    .min(limit.saturating_sub(self.position().0)),
                None => self.bits_in_buf,
            };
            if drop_bits == self.bits_in_buf {
                // Entire partial byte remainder fits within the limit; clear it in one step.
                self.bits_in_buf = 0;
                self.bit_buf = 0;
            } else if drop_bits > 0 {
                // Mid-byte `bit_limit`: pop only the allowed bits so `position()` lands at `limit`.
                let _ = self.pop_buffered_bits(drop_bits);
            }
        }
    }

    /// Returns `true` if no more bits are available within the active stream or enclosing `bit_limit`.
    ///
    /// # Edge Cases
    ///
    /// - When `bit_limit` is `Some(limit)` and `position().0 >= limit`, returns `true` even if
    ///   unread bytes remain in `source`.
    /// - When no limit is reached, returns `true` only once both `bits_in_buf` and
    ///   `source.remaining_bytes()` are zero.
    #[must_use]
    pub fn is_eof(&self) -> bool {
        if let Some(limit) = self.bit_limit {
            if self.position().0 >= limit {
                return true;
            }
        }
        self.bits_in_buf == 0 && self.source.remaining_bytes() == 0
    }

    /// Returns `true` only when the underlying document source is at true EOF, ignoring bounded
    /// `bit_limit` scopes unless `not_document_eof` is set.
    ///
    /// Used by DFDL delimiters and `dfdl:documentFinalTerminatorCanBeMissing` checks that must
    /// distinguish end-of-document from end-of-parent-element.
    ///
    /// # Returns
    ///
    /// `false` when `not_document_eof` is `true`; otherwise `true` iff no bits remain in `bit_buf`
    /// or `source`.
    #[inline]
    #[must_use]
    pub fn is_document_eof(&self) -> bool {
        if self.not_document_eof {
            return false;
        }
        self.bits_in_buf == 0 && self.source.remaining_bytes() == 0
    }

    /// Returns `true` if consuming `consumed_bytes` from the current position reaches or exceeds
    /// the end of the underlying document source (ignoring `bit_limit`).
    ///
    /// # Arguments
    ///
    /// * `consumed_bytes` - Proposed byte count to consume from the current reader position.
    ///
    /// # Returns
    ///
    /// `false` when `not_document_eof` is set; otherwise `true` iff `consumed_bytes * 8` covers
    /// all remaining bits in `source` plus `bits_in_buf`.
    #[inline]
    #[must_use]
    pub fn reaches_document_eof_after_bytes(&self, consumed_bytes: usize) -> bool {
        if self.not_document_eof {
            return false;
        }
        let total_doc_bits = self
            .source
            .remaining_bytes()
            .saturating_mul(8)
            .saturating_add(self.bits_in_buf);
        consumed_bytes.saturating_mul(8) >= total_doc_bits
    }

    /// Returns the number of whole remaining bytes available in the reader, clamped by `bit_limit`.
    ///
    /// Sub-byte remainders (`< 8` bits) are truncated via integer division by 8.
    ///
    /// # Returns
    ///
    /// Whole-byte count `remaining_bits() / 8` within the active stream and `bit_limit`.
    #[inline]
    #[must_use]
    pub fn remaining_bytes(&self) -> usize {
        let source_whole = self
            .source
            .remaining_bytes()
            .saturating_add(self.bits_in_buf / 8);
        if let Some(limit) = self.bit_limit {
            let cur = self.position().0;
            let limit_rem = limit.saturating_sub(cur) / 8;
            limit_rem.min(source_whole)
        } else {
            source_whole
        }
    }

    /// Returns the exact number of remaining bits available in the reader, clamped by `bit_limit`.
    ///
    /// # Returns
    ///
    /// Exact readable bit count from `self.position()` to the earlier of EOF or `bit_limit`.
    #[inline]
    #[must_use]
    pub fn remaining_bits(&self) -> usize {
        let total = self
            .source
            .remaining_bytes()
            .saturating_mul(8)
            .saturating_add(self.bits_in_buf);
        if let Some(limit) = self.bit_limit {
            let cur = self.position().0;
            limit.saturating_sub(cur).min(total)
        } else {
            total
        }
    }

    /// Captures an O(1) transaction checkpoint of the reader's logical position and bit order.
    ///
    /// Writer-specific fields (`writer_bit_buf`, `writer_bits_in_buf`) are zeroed because reader
    /// rollback reconstructs any sub-byte offset directly by re-reading `position % 8` bits.
    ///
    /// # Returns
    ///
    /// A `Checkpoint` token passable to `rollback()`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) — Points of Uncertainty
    pub fn checkpoint(&self) -> Checkpoint {
        Checkpoint {
            bit_position: self.position(),
            bit_order: self.bit_order,
            writer_bit_buf: 0,
            writer_bits_in_buf: 0,
        }
    }

    /// Rolls back the reader state to a previously captured `Checkpoint`.
    ///
    /// If `bit_position` and `bit_order` already match the current state, returns `Ok(())` as an
    /// immediate no-op. Otherwise clears the accumulator, seeks `source` to the containing whole
    /// byte (`bit_position / 8 * 8`), and re-consumes `bit_position % 8` bits to restore sub-byte
    /// phase alignment.
    ///
    /// # Arguments
    ///
    /// * `cp` - Checkpoint previously returned by `self.checkpoint()`.
    ///
    /// # Errors
    ///
    /// Propagates any seek or read error from `source`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) — Points of Uncertainty
    pub fn rollback(&mut self, cp: Checkpoint) -> DFDLResult<()> {
        if cp.bit_position == self.position() && cp.bit_order == self.bit_order {
            return Ok(());
        }
        let bit_pos = cp.bit_position.0;
        let byte_pos = bit_pos.checked_div(8).unwrap_or(0);
        let rem_bits = bit_pos.checked_rem(8).unwrap_or(0);

        // Reset accumulator and seek `source` to the whole-byte boundary preceding `cp.bit_position`.
        self.bit_order = cp.bit_order;
        self.bit_buf = 0;
        self.bits_in_buf = 0;
        self.source
            .set_position(BitOffset(byte_pos.saturating_mul(8)))?;
        // Replay any sub-byte bit offset so `bits_in_buf` holds the remaining bits of that byte.
        if rem_bits > 0 {
            let _ = self.read_bits(rem_bits)?;
        }
        Ok(())
    }

    /// Peeks `num_bits` (`0..=128`) starting `offset` bits ahead without advancing the reader.
    ///
    /// Uses a zero-checkpoint slice fast-path when `num_bits <= 64`, the reader is byte-aligned,
    /// and `source` supports `peek_slice` / `peek_slice_at`. Otherwise falls back to
    /// `checkpoint()` + `skip_bits(offset)` + one or two `read_bits()` calls + `rollback()`.
    ///
    /// # Arguments
    ///
    /// * `offset` - Non-negative bit distance ahead of `self.position()`.
    /// * `num_bits` - Number of bits to read at that offset (`0..=128`).
    ///
    /// # Returns
    ///
    /// Right-aligned `u128` containing the peeked `num_bits` bits (`0` when `num_bits == 0`).
    ///
    /// # Errors
    ///
    /// * `DFDLErrorKind::ImplementationLimit` if `num_bits > 128`.
    /// * `DFDLErrorKind::Parse` if `offset + num_bits` overflows or exceeds `available_bits()`.
    #[inline]
    pub fn lookahead_bits(&mut self, offset: usize, num_bits: usize) -> DFDLResult<u128> {
        if num_bits > 128 {
            return Err(DFDLError::limit_static(
                dfdl_types::LimitKind::TunableLimit,
                "Look-ahead distance exceeds 128 bits limit",
            ));
        }
        // Check `offset + num_bits` without overflow before touching the stream.
        let needed = offset.checked_add(num_bits);
        if needed.is_none_or(|n| self.available_bits() < n) {
            return Err(self.insufficient_bits_err(needed.unwrap_or(usize::MAX)));
        }
        if num_bits == 0 {
            return Ok(0);
        }

        // Zero-checkpoint fast path for byte-aligned reads up to 64 bits backed by a slice.
        if num_bits <= 64 && self.is_byte_aligned() {
            let byte_start = offset / 8;
            let bit_in_byte = offset % 8;
            // `bit_in_byte <= 7` and `num_bits <= 64` guarantee `span_bytes <= 9 <= 16` (fits in u128).
            let span_bytes = bit_in_byte.saturating_add(num_bits).div_ceil(8);
            let total_bytes = byte_start.saturating_add(span_bytes);
            if let Some(slice) = self.peek_bytes(total_bytes) {
                if let Some(window) = slice.get(byte_start..total_bytes) {
                    // Single aligned byte fast path avoids loop and bit-shift arithmetic.
                    if let (1, 0, 8) = (span_bytes, bit_in_byte, num_bits) {
                        if let Some(&b) = window.first() {
                            return Ok(u128::from(b));
                        }
                    }
                    let mask = u128::from(bit_mask_u64(num_bits));
                    let val = match self.bit_order {
                        BitOrder::MostSignificantBitFirst => {
                            // Pack span bytes big-endian into `u128`, then discard trailing `rem_bits`.
                            let mut acc = 0u128;
                            for &b in window {
                                acc = (acc << 8) | u128::from(b);
                            }
                            let rem_bits = span_bytes
                                .saturating_mul(8)
                                .saturating_sub(bit_in_byte.saturating_add(num_bits));
                            (acc >> rem_bits) & mask
                        }
                        BitOrder::LeastSignificantBitFirst => {
                            // Pack span bytes little-endian into `u128`, then shift past `bit_in_byte`.
                            let mut acc = 0u128;
                            for (i, &b) in window.iter().enumerate() {
                                acc |= u128::from(b) << (i.saturating_mul(8));
                            }
                            (acc >> bit_in_byte) & mask
                        }
                    };
                    return Ok(val);
                }
            }
        }

        // General fallback: skip, read up to two 64-bit chunks, and always roll back to `cp`.
        let cp = self.checkpoint();
        let res = (|| {
            if offset > 0 {
                self.skip_bits(offset)?;
            }
            if num_bits <= 64 {
                self.read_bits(num_bits).map(|v| v as u128)
            } else {
                // Split >64-bit reads into high/low portions ordered by active `bit_order`.
                let high_count = num_bits.saturating_sub(64);
                match self.bit_order {
                    BitOrder::MostSignificantBitFirst => {
                        let high = self.read_bits(high_count)? as u128;
                        let low = self.read_bits(64)? as u128;
                        Ok((high << 64) | low)
                    }
                    BitOrder::LeastSignificantBitFirst => {
                        let low = self.read_bits(64)? as u128;
                        let high = self.read_bits(high_count)? as u128;
                        Ok((high << 64) | low)
                    }
                }
            }
        })();
        let _ = self.rollback(cp);
        // Preserve fatal errors verbatim (`ImplementationLimit`, `SchemaDefinition`, etc.);
        // wrap non-fatal short-read errors with context (`AUD-L03`).
        res.map_err(|e| {
            if e.is_fatal() {
                e
            } else {
                DFDLError::parse(
                    dfdl_types::ParseKind::InsufficientData,
                    &alloc::format!("Parse Error: Insufficient bits available: {}", e),
                )
            }
        })
    }
}

/// Transactional bit-addressable writer backed by a single-byte sub-byte accumulator and `u64`
/// bulk staging.
///
/// `BitWriter<W>` wraps any `ByteSink` (including `dyn ByteSink`
/// via `W: ByteSink + ?Sized`) and supports bit-granular writes (`0..=64` bits), bulk byte writes
/// across both aligned and unaligned boundaries, pad-bit byte alignment, offset-seeded suspended
/// unparse streams (`with_bit_offset`), and O(1) checkpoint/rollback.
///
/// # Type Parameters
///
/// * `W` - Underlying byte sink implementing `ByteSink`. The `?Sized` tail bound enables unsized
///   coercion from `&mut BitWriter<ConcreteSink>` to `&mut BitWriter<dyn ByteSink>`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) — Byte Order
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) — Bit Order
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Aligned Data
pub struct BitWriter<W: ByteSink + ?Sized> {
    /// Active bit ordering (`MostSignificantBitFirst` or `LeastSignificantBitFirst`) governing
    /// bit packing within bytes.
    bit_order: BitOrder,
    /// Active byte ordering (`BigEndian` or `LittleEndian`) retained as stream metadata for
    /// multi-byte scalar encoders.
    byte_order: ByteOrder,
    /// Pending sub-byte bit accumulator holding `bits_in_buf` (`0..8`) unwritten bits.
    bit_buf: u8,
    /// Number of valid unwritten bits currently staged in `bit_buf` (`0..8`).
    bits_in_buf: usize,
    /// Byte-aligned logical base bit offset (`bit_offset_base % 8 == 0`) for suspended segments
    /// created via `with_bit_offset`.
    bit_offset_base: usize,
    // Tail DST field enables unsized coercion (`&mut BitWriter<W>` -> `&mut BitWriter<dyn ByteSink>`).
    /// Underlying byte-addressed sink receiving flushed whole bytes.
    sink: W,
}

impl<W: ByteSink + core::fmt::Debug + ?Sized> core::fmt::Debug for BitWriter<W> {
    /// Formats the writer's ordering modes, sub-byte buffer state, offset base, and underlying sink.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("BitWriter")
            .field("bit_order", &self.bit_order)
            .field("byte_order", &self.byte_order)
            .field("bit_buf", &self.bit_buf)
            .field("bits_in_buf", &self.bits_in_buf)
            .field("bit_offset_base", &self.bit_offset_base)
            .field("sink", &&self.sink)
            .finish()
    }
}

impl<W: ByteSink> BitWriter<W> {
    /// Creates a new `BitWriter` wrapping a byte sink starting at bit offset `0`.
    ///
    /// # Arguments
    ///
    /// * `sink` - Destination byte sink.
    /// * `bit_order` - Initial `dfdl:bitOrder` for bit packing.
    /// * `byte_order` - Initial `dfdl:byteOrder` metadata exposed to multi-byte encoders.
    ///
    /// # Returns
    ///
    /// An initialized `BitWriter<W>` positioned at `BitOffset(0)`.
    #[inline]
    pub fn new(sink: W, bit_order: BitOrder, byte_order: ByteOrder) -> Self {
        Self::with_bit_offset(sink, bit_order, byte_order, 0)
    }

    /// Creates a new `BitWriter` seeded with a logical starting bit offset (used for suspended
    /// unparse segments).
    ///
    /// Splits `bit_offset_base` into a byte-aligned base (`bit_offset_base - (bit_offset_base % 8)`)
    /// and a zero-filled sub-byte seed `bits_in_buf = bit_offset_base % 8`. This preserves the
    /// invariant `bits_in_buf == position().0 % 8` so subsequent alignment and `bitOrder` switches
    /// match the final merged output stream.
    ///
    /// # Arguments
    ///
    /// * `sink` - Destination byte sink for the isolated segment.
    /// * `bit_order` - Initial `dfdl:bitOrder` at the suspension point.
    /// * `byte_order` - Initial `dfdl:byteOrder` metadata.
    /// * `bit_offset_base` - Logical 0-based bit offset where this segment begins in the parent stream.
    ///
    /// # Returns
    ///
    /// A `BitWriter<W>` whose `position()` starts at `BitOffset(bit_offset_base)`.
    #[inline]
    pub fn with_bit_offset(
        sink: W,
        bit_order: BitOrder,
        byte_order: ByteOrder,
        bit_offset_base: usize,
    ) -> Self {
        // Seed `bits_in_buf` with the sub-byte phase so the first byte flushes at the right boundary.
        let initial_pad_bits = bit_offset_base % 8;
        Self {
            bit_order,
            byte_order,
            bit_buf: 0,
            bits_in_buf: initial_pad_bits,
            bit_offset_base: bit_offset_base.saturating_sub(initial_pad_bits),
            sink,
        }
    }

    /// Consumes the writer and returns the inner byte sink without flushing partial buffered bits.
    ///
    /// Callers that have written sub-byte fields should invoke `flush()` or `flush_align()` first
    /// if trailing partial bits must be materialized in the returned sink.
    ///
    /// # Returns
    ///
    /// The wrapped `ByteSink` instance `W`.
    #[inline]
    pub fn into_sink(self) -> W {
        self.sink
    }
}

impl<W: ByteSink + ?Sized> BitWriter<W> {
    /// Returns a shared reference to the underlying byte sink.
    ///
    /// Note that any unaligned trailing bits (`bits_in_buf > 0`) remain staged in `bit_buf` and
    /// are not yet visible in the returned sink until `flush()` or `flush_align()` is called.
    #[inline]
    #[must_use]
    pub const fn sink(&self) -> &W {
        &self.sink
    }

    /// Returns the active byte ordering mode (`BigEndian` or `LittleEndian`).
    ///
    /// # Returns
    ///
    /// Current `ByteOrder` metadata associated with this writer.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) — Byte Order
    #[inline]
    #[must_use]
    pub const fn byte_order(&self) -> ByteOrder {
        self.byte_order
    }

    /// Returns the active bit ordering mode (`MostSignificantBitFirst` or `LeastSignificantBitFirst`).
    ///
    /// # Returns
    ///
    /// Current `BitOrder` governing sub-byte packing and aligned whole-word writes.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) — Bit Order
    #[inline]
    #[must_use]
    pub const fn bit_order(&self) -> BitOrder {
        self.bit_order
    }

    /// Sets the active bit ordering mode for subsequent writes.
    ///
    /// Note that unlike `BitReader`, `BitWriter` retains at most `0..8` partial sub-byte bits
    /// in `bit_buf`, which remain valid across a `dfdl:bitOrder` change when byte-aligned or
    /// when transitioning mid-byte via `with_bit_offset`.
    ///
    /// # Arguments
    ///
    /// * `bit_order` - New `dfdl:bitOrder` to apply.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) — Bit Order
    ///
    /// Callers switching `bit_order` MUST be byte-aligned (`bits_in_buf == 0`); prefer
    /// [`Self::try_set_bit_order`] for schema-driven transitions per DFDL 1.0 §11.4.
    #[inline]
    pub fn set_bit_order(&mut self, bit_order: BitOrder) {
        self.bit_order = bit_order;
    }

    /// Switches `dfdl:bitOrder`, enforcing DFDL 1.0 §11.4 byte-boundary alignment.
    ///
    /// # Arguments
    ///
    /// * `bit_order` - New `dfdl:bitOrder` to apply to subsequent writes.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` when switching bit order with staged sub-byte bits.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) — Bit Order
    pub fn try_set_bit_order(&mut self, bit_order: BitOrder) -> DFDLResult<()> {
        if bit_order != self.bit_order && !self.position().0.is_multiple_of(8) {
            return Err(DFDLError::sde_static(
                dfdl_types::SdeKind::NotByteAligned,
                "Schema Definition Error: dfdl:bitOrder may only change on a byte boundary",
            ));
        }
        self.set_bit_order(bit_order);
        Ok(())
    }

    /// Returns the current 0-based logical bit position written so far, including `bit_offset_base`
    /// and any unflushed sub-byte bits in `bits_in_buf`.
    ///
    /// # Returns
    ///
    /// Saturating `BitOffset` sum of `bit_offset_base`, flushed sink bits, and staged sub-byte bits.
    pub fn position(&self) -> BitOffset {
        BitOffset(
            self.bit_offset_base
                .saturating_add(self.sink.position().0)
                .saturating_add(self.bits_in_buf),
        )
    }

    /// Returns `true` if the writer's logical bit position is currently aligned to an 8-bit boundary.
    ///
    /// # Returns
    ///
    /// `true` when `position().0 % 8 == 0`, or `false` when staged sub-byte bits remain.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Aligned Data
    #[inline]
    #[must_use]
    pub fn is_byte_aligned(&self) -> bool {
        self.position().0.checked_rem(8).unwrap_or(0) == 0
    }

    /// Writes the lowest `num_bits` (`0..=64`) of `value` into the stream.
    ///
    /// Uses a direct byte-aligned fast-path for `8`, `16`, `32`, and `64` bits when `bits_in_buf == 0`,
    /// splits unaligned `57..=64` bit writes so `bits_in_buf + chunk <= 64` fits inside the `u64`
    /// staging register, and otherwise delegates to `write_bits_staged()`.
    ///
    /// # Arguments
    ///
    /// * `value` - Source integer whose lowest `num_bits` bits are written (higher bits are ignored).
    /// * `num_bits` - Number of bits to emit (`0..=64`).
    ///
    /// # Errors
    ///
    /// * `DFDLErrorKind::ImplementationLimit` if `num_bits > 64`.
    /// * Propagates any write error from `sink`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) — Bit Order
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) — Binary Numbers
    #[inline]
    pub fn write_bits(&mut self, value: u64, num_bits: usize) -> DFDLResult<()> {
        if num_bits == 0 {
            return Ok(());
        }
        if num_bits > 64 {
            return Err(DFDLError::limit(
                dfdl_types::LimitKind::General,
                "Cannot write more than 64 bits in a single primitive operation",
            ));
        }

        // Byte-aligned fast-path: bypass bit-by-bit shifting loop for whole primitive widths (8, 16, 32, 64)
        if self.bits_in_buf == 0 {
            if num_bits == 8 {
                return self.sink.write_byte((value & 0xFF) as u8);
            }
            match self.bit_order {
                BitOrder::MostSignificantBitFirst => match num_bits {
                    16 => {
                        // Direct aligned 16-bit MSBF write.
                        let b = (value as u16).to_be_bytes();
                        return self.sink.write_bytes(&b);
                    }
                    32 => {
                        // Direct aligned 32-bit MSBF write.
                        let b = (value as u32).to_be_bytes();
                        return self.sink.write_bytes(&b);
                    }
                    64 => {
                        // Direct aligned 64-bit MSBF write.
                        let b = value.to_be_bytes();
                        return self.sink.write_bytes(&b);
                    }
                    _ => {}
                },
                BitOrder::LeastSignificantBitFirst => match num_bits {
                    16 => {
                        // Direct aligned 16-bit LSBF write.
                        let b = (value as u16).to_le_bytes();
                        return self.sink.write_bytes(&b);
                    }
                    32 => {
                        // Direct aligned 32-bit LSBF write.
                        let b = (value as u32).to_le_bytes();
                        return self.sink.write_bytes(&b);
                    }
                    64 => {
                        // Direct aligned 64-bit LSBF write.
                        let b = value.to_le_bytes();
                        return self.sink.write_bytes(&b);
                    }
                    _ => {}
                },
            }
        }

        // When unaligned (`bits_in_buf` in `1..=7`) and `num_bits > 56`, `bits_in_buf + num_bits > 64`,
        // so split off the final 8 bits to keep each staged write within 64 bits.
        if num_bits > 56 && self.bits_in_buf > 0 {
            let split = num_bits.saturating_sub(8);
            match self.bit_order {
                BitOrder::MostSignificantBitFirst => {
                    // Emit high `num_bits - 8` bits first, then low 8 bits.
                    self.write_bits_staged(value >> 8, split)?;
                    return self.write_bits_staged(value & 0xFF, 8);
                }
                BitOrder::LeastSignificantBitFirst => {
                    // Emit low `num_bits - 8` bits first, then high 8 bits.
                    self.write_bits_staged(value, split)?;
                    return self.write_bits_staged(value >> split, 8);
                }
            }
        }
        self.write_bits_staged(value, num_bits)
    }

    /// Writes `num_bits` (`1..=64`, with `bits_in_buf + num_bits <= 64`) using a `u64` staging register
    /// so all completed bytes flush via a single `sink.write_bytes` call.
    ///
    /// # Arguments
    ///
    /// * `value` - Input value whose lowest `num_bits` bits are staged.
    /// * `num_bits` - Bit count satisfying `bits_in_buf + num_bits <= 64`.
    ///
    /// # Returns
    ///
    /// `Ok(())` after flushing `total / 8` whole bytes and retaining `total % 8` bits in `bit_buf`.
    #[inline]
    fn write_bits_staged(&mut self, value: u64, num_bits: usize) -> DFDLResult<()> {
        let val_masked = value & bit_mask_u64(num_bits);
        let total = self.bits_in_buf.saturating_add(num_bits);
        let whole_bytes = total / 8;
        let rem = total % 8;

        match self.bit_order {
            BitOrder::MostSignificantBitFirst => {
                // Shift buffered MSBF bits left and append the new `num_bits` at the low end.
                let combined = if num_bits >= 64 {
                    val_masked
                } else {
                    ((self.bit_buf as u64) << num_bits) | val_masked
                };
                if whole_bytes > 0 {
                    // Align completed bytes to the MSB of a big-endian `u64` so `staged[..whole_bytes]` is exact.
                    let top = combined >> rem;
                    let pad = 64usize.saturating_sub(whole_bytes.saturating_mul(8));
                    let staged = if pad >= 64 { 0 } else { top << pad }.to_be_bytes();
                    if let Some(out) = staged.get(..whole_bytes) {
                        self.sink.write_bytes(out)?;
                    }
                }
                self.bit_buf = (combined & bit_mask_u64(rem)) as u8;
                self.bits_in_buf = rem;
            }
            BitOrder::LeastSignificantBitFirst => {
                // Place new LSBF bits above existing buffered bits starting at `bits_in_buf`.
                let combined = (self.bit_buf as u64) | (val_masked << self.bits_in_buf);
                if whole_bytes > 0 {
                    // Little-endian bytes `0..whole_bytes` are immediately ready in `to_le_bytes()`.
                    let staged = combined.to_le_bytes();
                    if let Some(out) = staged.get(..whole_bytes) {
                        self.sink.write_bytes(out)?;
                    }
                }
                let rem_val = if whole_bytes >= 8 {
                    0
                } else {
                    combined >> whole_bytes.saturating_mul(8)
                };
                self.bit_buf = (rem_val & bit_mask_u64(rem)) as u8;
                self.bits_in_buf = rem;
            }
        }

        Ok(())
    }

    /// Writes a contiguous slice of bytes into the stream.
    ///
    /// When the writer is byte-aligned (`bits_in_buf == 0`), delegates directly to
    /// `ByteSink::write_bytes` for maximum bulk throughput (e.g., `extend_from_slice` in
    /// `VecByteSink`). When unaligned, packs up to 7-byte chunks (`<= 56` bits plus `1..=7`
    /// buffered bits `<= 63` bits total) in a `u64` staging register and flushes each chunk via
    /// a single `sink.write_bytes` call.
    ///
    /// # Arguments
    ///
    /// * `buf` - Byte slice to write (`empty` slice is a no-op).
    ///
    /// # Errors
    ///
    /// Propagates any write error from `sink`.
    pub fn write_bytes(&mut self, buf: &[u8]) -> DFDLResult<()> {
        if buf.is_empty() {
            return Ok(());
        }
        // Aligned fast path writes the entire slice directly to the sink.
        if self.bits_in_buf == 0 {
            return self.sink.write_bytes(buf);
        }

        // Unaligned path: process 7-byte chunks so `rem + 7 * 8 <= 63` never overflows `u64`.
        let rem = self.bits_in_buf;
        for chunk in buf.chunks(7) {
            let k = chunk.len();
            match self.bit_order {
                BitOrder::MostSignificantBitFirst => {
                    // Shift `rem` existing high bits left by `k * 8` and append the `k` input bytes.
                    let mut combined = self.bit_buf as u64;
                    for &b in chunk {
                        combined = (combined << 8) | (b as u64);
                    }
                    // Extract the `k` completed top bytes and keep the lowest `rem` bits in `bit_buf`.
                    let top = combined >> rem;
                    let pad = 64usize.saturating_sub(k.saturating_mul(8));
                    let staged = if pad >= 64 { 0 } else { top << pad }.to_be_bytes();
                    if let Some(out) = staged.get(..k) {
                        self.sink.write_bytes(out)?;
                    }
                    self.bit_buf = (combined & bit_mask_u64(rem)) as u8;
                }
                BitOrder::LeastSignificantBitFirst => {
                    // Place each byte above the `rem` pending bits starting at bit offset `rem`.
                    let mut combined = self.bit_buf as u64;
                    let mut shift = rem;
                    for &b in chunk {
                        combined |= (b as u64) << shift;
                        shift = shift.saturating_add(8);
                    }
                    // Flush the lowest `k` little-endian bytes and shift the remaining `rem` bits down.
                    let staged = combined.to_le_bytes();
                    if let Some(out) = staged.get(..k) {
                        self.sink.write_bytes(out)?;
                    }
                    let tail = combined >> k.saturating_mul(8);
                    self.bit_buf = (tail & bit_mask_u64(rem)) as u8;
                }
            }
        }
        Ok(())
    }

    /// Pads the active partial byte to the next byte boundary using bit-position-corresponding
    /// bits from `fill_byte` per DFDL 1.0 §12.1.3.
    ///
    /// # Arguments
    ///
    /// * `fill_byte` - 8-bit `dfdl:fillByte` value whose corresponding bit positions fill the gap.
    ///
    /// # Errors
    ///
    /// Propagates any write error from `sink`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — `dfdl:fillByte`
    pub fn flush_align_fill_byte(&mut self, fill_byte: u8) -> DFDLResult<()> {
        if self.bits_in_buf > 0 {
            let pad_count = 8usize.saturating_sub(self.bits_in_buf);
            let mask = bit_mask_u64(pad_count);
            // Bit position correspondence: MSBF trailing bits are the low `pad_count` bits;
            // LSBF trailing bits are shifted right by `bits_in_buf`.
            let pad_val = match self.bit_order {
                BitOrder::MostSignificantBitFirst => u64::from(fill_byte) & mask,
                BitOrder::LeastSignificantBitFirst => {
                    (u64::from(fill_byte) >> self.bits_in_buf) & mask
                }
            };
            self.write_bits(pad_val, pad_count)?;
        }
        Ok(())
    }

    /// Pads the active partial byte to the next byte boundary using repeated `0` (`pad_bit == 0`)
    /// or `1` (`pad_bit != 0`) fill bits.
    ///
    /// Delegates to [`Self::flush_align_fill_byte`].
    pub fn flush_align(&mut self, pad_bit: u8) -> DFDLResult<()> {
        let fill_byte = if pad_bit == 0 { 0x00 } else { 0xFF };
        self.flush_align_fill_byte(fill_byte)
    }

    /// Flushes any unwritten sub-byte bits into `sink` using `0` pad bits.
    ///
    /// Equivalent to `self.flush_align(0)`. Once flushed, `is_byte_aligned()` is guaranteed to
    /// return `true` and `bits_in_buf` is reset to `0`.
    ///
    /// # Returns
    ///
    /// `Ok(())` when the buffer is already empty or after padding and flushing the final byte.
    ///
    /// # Errors
    ///
    /// Propagates any write error from `sink`.
    pub fn flush(&mut self) -> DFDLResult<()> {
        if self.bits_in_buf > 0 {
            self.flush_align(0)?;
        }
        Ok(())
    }

    /// Captures a transaction checkpoint of the writer's position, bit order, and partial byte.
    ///
    /// Unlike `BitReader`, the writer must snapshot `writer_bit_buf` and `writer_bits_in_buf`
    /// because an unaligned `sink` cannot recover unwritten sub-byte bits after truncation.
    ///
    /// # Returns
    ///
    /// A `Checkpoint` token passable to `rollback()`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) — Points of Uncertainty
    pub fn checkpoint(&self) -> Checkpoint {
        Checkpoint {
            bit_position: self.position(),
            bit_order: self.bit_order,
            writer_bit_buf: self.bit_buf,
            writer_bits_in_buf: self.bits_in_buf.min(7) as u8,
        }
    }

    /// Rolls back the writer state to a previously captured `Checkpoint`, truncating `sink` and
    /// restoring any partial sub-byte buffer.
    ///
    /// Converts the checkpoint's absolute `bit_position` back into a sink-relative whole-byte
    /// offset by subtracting `bit_offset_base` and `writer_bits_in_buf`.
    ///
    /// # Arguments
    ///
    /// * `cp` - Checkpoint previously returned by `self.checkpoint()`.
    ///
    /// # Errors
    ///
    /// Propagates any truncation/seek error from `sink.set_position()`.
    pub fn rollback(&mut self, cp: Checkpoint) -> DFDLResult<()> {
        // Recover the exact sink-relative whole-byte offset before restoring buffered sub-byte bits.
        let rel_bits = cp.bit_position.0.saturating_sub(self.bit_offset_base);
        let sink_bits = rel_bits.saturating_sub(usize::from(cp.writer_bits_in_buf));
        self.sink.set_position(dfdl_types::BitOffset(sink_bits))?;
        self.bit_order = cp.bit_order;
        self.bit_buf = cp.writer_bit_buf;
        self.bits_in_buf = usize::from(cp.writer_bits_in_buf);
        Ok(())
    }

    /// Writes `pad_bits` bits of `fill_byte` padding, aligning to byte boundaries first.
    ///
    /// Splits emission into three phases (head sub-byte bits, 64-byte stack chunks, and tail
    /// sub-byte bits) using `fill_low_bits` for sub-byte spans so both MSBF and LSBF match
    /// Apache Daffodil `DataOutputStreamImplMixin::skip`.
    ///
    /// # Arguments
    /// - `fill_byte`: 8-bit `dfdl:fillByte` octet.
    /// - `pad_bits`: Number of padding bits to emit (`0` is a no-op).
    ///
    /// # Errors
    /// Propagates any `ByteSink` I/O or bitstream write error.
    pub fn write_fill_padding(&mut self, fill_byte: u8, pad_bits: usize) -> DFDLResult<()> {
        if pad_bits == 0 {
            return Ok(());
        }
        let mut remaining = pad_bits;

        // Phase 1: If currently mid-byte, emit just enough bits to reach the next byte boundary.
        let byte_bit_off = self.position().0 % 8;
        if byte_bit_off != 0 {
            let head = remaining.min(8usize.saturating_sub(byte_bit_off));
            let val = fill_low_bits(fill_byte, head);
            self.write_bits(u64::from(val), head)?;
            remaining = remaining.saturating_sub(head);
        }

        // Phase 2: Stream whole bytes in 64-byte stack-allocated chunks to avoid heap allocation.
        let mut full_bytes = remaining / 8;
        if full_bytes > 0 {
            let buf = [fill_byte; 64];
            while full_bytes > 0 {
                let chunk = full_bytes.min(buf.len());
                if let Some(slice) = buf.get(..chunk) {
                    self.write_bytes(slice)?;
                }
                full_bytes = full_bytes.saturating_sub(chunk);
            }
        }

        // Phase 3: Emit any leftover sub-byte tail bits (`0..8`) at the end of the padding span.
        let rem_bits = remaining % 8;
        if rem_bits > 0 {
            let val = fill_low_bits(fill_byte, rem_bits);
            self.write_bits(u64::from(val), rem_bits)?;
        }
        Ok(())
    }
}

/// Extracts the low `count` bits of `fill_byte` for sub-byte alignment and unused fill regions.
#[inline]
fn fill_low_bits(fill_byte: u8, count: usize) -> u8 {
    // Compute `(1 << count) - 1` safely in `u16` so `count == 8` never overflows `u8`.
    let mask = ((1u16 << count).saturating_sub(1)) as u8;
    fill_byte & mask
}

impl<S: ByteSource + ?Sized> crate::io::traits::BitCursor for BitReader<S> {
    #[inline]
    fn cursor_bit_position(&self) -> usize {
        self.position().0
    }

    #[inline]
    fn cursor_bit_order(&self) -> BitOrder {
        self.bit_order()
    }

    #[inline]
    fn set_cursor_bit_order(&mut self, order: BitOrder) {
        self.set_bit_order(order);
    }

    #[inline]
    fn advance_framing_bits(&mut self, bits: usize, _fill_byte: u8) -> DFDLResult<()> {
        if bits == 0 {
            Ok(())
        } else {
            self.skip_bits(bits)
        }
    }
}

impl<W: ByteSink + ?Sized> crate::io::traits::BitCursor for BitWriter<W> {
    #[inline]
    fn cursor_bit_position(&self) -> usize {
        self.position().0
    }

    #[inline]
    fn cursor_bit_order(&self) -> BitOrder {
        self.bit_order()
    }

    #[inline]
    fn set_cursor_bit_order(&mut self, order: BitOrder) {
        self.set_bit_order(order);
    }

    #[inline]
    fn advance_framing_bits(&mut self, bits: usize, fill_byte: u8) -> DFDLResult<()> {
        self.write_fill_padding(fill_byte, bits)
    }
}

/// Unit tests for `BitReader`, `BitWriter`, bit-order semantics, alignment, limits, and rollback.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::io::sink::VecByteSink;
    use crate::io::source::SliceByteSource;
    use dfdl_types::error::DFDLErrorKind;

    /// Verifies basic MSBF nibble and byte reads on `BitReader`.
    #[test]
    fn test_bit_reader_msbf_roundtrip() {
        // Arrange: two MSBF bytes split into 4 + 4 + 8 bits.
        let data = [0b1011_0100, 0b1100_1010];
        let src = SliceByteSource::new(&data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Act & Assert: MSBF consumes high nibble before low nibble, then full second byte.
        assert_eq!(reader.read_bits(4).unwrap(), 0b1011);
        assert_eq!(reader.read_bits(4).unwrap(), 0b0100);
        assert_eq!(reader.read_bits(8).unwrap(), 0b1100_1010);
    }

    /// Verifies basic MSBF nibble and byte writes on `BitWriter`.
    #[test]
    fn test_bit_writer_msbf_roundtrip() {
        // Arrange: empty growable sink with MSBF bit order.
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        // Act: write two 4-bit nibbles followed by an 8-bit byte.
        writer.write_bits(0b1011, 4).unwrap();
        writer.write_bits(0b0100, 4).unwrap();
        writer.write_bits(0b1100_1010, 8).unwrap();

        // Assert: packed byte representation matches expected bit sequence.
        let inner_sink = writer.sink;
        assert_eq!(inner_sink.as_slice(), &[0b1011_0100, 0b1100_1010]);
    }

    /// Verifies that `BitReader::checkpoint` and `rollback` restore exact stream position.
    #[test]
    fn test_transactional_rollback() {
        // Arrange: 3-byte reader positioned at bit 0.
        let data = [0xAA, 0xBB, 0xCC];
        let src = SliceByteSource::new(&data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Act: checkpoint, consume two bytes, then roll back.
        let cp = reader.checkpoint();
        assert_eq!(reader.read_bits(8).unwrap(), 0xAA);
        assert_eq!(reader.read_bits(8).unwrap(), 0xBB);

        reader.rollback(cp).unwrap();
        // Assert: next read reproduces the first byte from the checkpointed offset.
        assert_eq!(reader.read_bits(8).unwrap(), 0xAA);
    }

    /// Verifies reading 8-bit chunks starting from an unaligned 3-bit offset.
    #[test]
    fn test_unaligned_bitreader_bytes() {
        // Arrange: 3 bytes read starting at bit offset 3.
        let data = [0b1010_1011, 0b1100_1101, 0b1110_1111];
        let src = SliceByteSource::new(&data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Read 3 unaligned bits first
        assert_eq!(reader.read_bits(3).unwrap(), 0b101);

        // Read 2 bytes starting at non-byte boundary (3 bit offset)
        let mut buf = [0u8; 2];
        for b in &mut buf {
            *b = reader.read_bits(8).unwrap() as u8;
        }

        // Assert: both unaligned bytes were extracted without error.
        assert_eq!(buf.len(), 2);
    }

    /// Verifies `lookahead_bits`, zero-bit operations, primitive bit-width limits, order
    /// accessors, and slice-peek fast-path parity against `skip_bits` + `read_bits` in MSBF/LSBF.
    #[test]
    fn test_bitstream_lookahead_and_limits() {
        // Arrange: 18-byte buffer allowing >128-bit lookahead tests.
        let data = [
            0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE,
            0xFF, 0x00, 0x12, 0x34,
        ];
        let src = SliceByteSource::new(&data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Act: inspect byte order, remaining whole bytes, 0-bit read, and >64-bit limit guard.
        // Byte order and remaining bytes
        assert_eq!(reader.byte_order(), ByteOrder::BigEndian);
        assert_eq!(reader.remaining_bytes(), 18);

        // Read 0 bits returns Ok(0)
        assert_eq!(reader.read_bits(0).unwrap(), 0);

        // Read > 64 bits returns ImplementationLimit error
        let err_read_large = reader.read_bits(65);
        assert!(
            matches!(err_read_large, Err(ref e) if e.kind == DFDLErrorKind::ImplementationLimit)
        );

        // Act & Assert: lookahead preserves `position()` across 16-bit, offset, and 72-bit windows.
        // Lookahead <= 64 bits with 0 offset
        let la_64 = reader.lookahead_bits(0, 16).unwrap();
        assert_eq!(la_64, 0x1122);
        assert_eq!(reader.position(), dfdl_types::BitOffset(0)); // Position must be unchanged

        // Lookahead with offset > 0
        let la_offset = reader.lookahead_bits(8, 16).unwrap();
        assert_eq!(la_offset, 0x2233);
        assert_eq!(reader.position(), dfdl_types::BitOffset(0));

        // Lookahead up to 128 bits (e.g. 72 bits)
        let la_72 = reader.lookahead_bits(0, 72).unwrap();
        assert_eq!(reader.position(), dfdl_types::BitOffset(0));
        assert_eq!((la_72 >> 8) as u64, 0x1122334455667788);

        // Assert: lookahead > 128 bits fails with `ImplementationLimit`; past EOF fails with `Parse`.
        // Lookahead > 128 bits returns ImplementationLimit error
        let err_la_overflow = reader.lookahead_bits(0, 129);
        assert!(
            matches!(err_la_overflow, Err(ref e) if e.kind == DFDLErrorKind::ImplementationLimit)
        );

        // Lookahead beyond stream end returns Parse error (insufficient bits)
        let err_la_insufficient = reader.lookahead_bits(64, 128);
        assert!(matches!(err_la_insufficient, Err(ref e) if e.kind == DFDLErrorKind::Parse));

        // Verify aligned MSBF sub-byte, cross-byte, and 64-bit fast path parity vs skip+read
        for (offset, bits) in [(0, 0), (0, 8), (4, 8), (3, 13), (8, 24), (3, 64), (16, 64)] {
            // Compare slice-peek fast path directly against transactional skip + read.
            let got = reader.lookahead_bits(offset, bits).unwrap();
            let cp = reader.checkpoint();
            reader.skip_bits(offset).unwrap();
            let expected = reader.read_bits(bits).unwrap() as u128;
            reader.rollback(cp).unwrap();
            assert_eq!(
                got, expected,
                "MSBF lookahead mismatch for ({offset}, {bits})"
            );
        }

        // Verify aligned LSBF sub-byte, cross-byte, and 64-bit fast path parity vs skip+read
        let mut lsbf_reader = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::LeastSignificantBitFirst,
            ByteOrder::LittleEndian,
        );
        for (offset, bits) in [(0, 0), (0, 8), (4, 8), (5, 11), (8, 24), (3, 64), (16, 64)] {
            // Compare LSBF slice-peek fast path directly against transactional skip + read.
            let got = lsbf_reader.lookahead_bits(offset, bits).unwrap();
            let cp = lsbf_reader.checkpoint();
            lsbf_reader.skip_bits(offset).unwrap();
            let expected = lsbf_reader.read_bits(bits).unwrap() as u128;
            lsbf_reader.rollback(cp).unwrap();
            assert_eq!(
                got, expected,
                "LSBF lookahead mismatch for ({offset}, {bits})"
            );
        }
    }

    /// Verifies `remaining_bits()`, `is_eof()`, `BitWriter` width guards, and aligned vs. unaligned
    /// `write_bytes()` packing.
    #[test]
    fn test_bitstream_remaining_bits() {
        // Arrange: 16-bit reader consumed in 4, 5, and 7-bit increments.
        let data = [0b1010_0000, 0b0000_0000]; // 2 bytes = 16 bits
        let src = SliceByteSource::new(&data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Act & Assert: `remaining_bits()` tracks exact sub-byte consumption until EOF.
        assert_eq!(reader.remaining_bits(), 16);
        let _ = reader.read_bits(4).unwrap();
        assert_eq!(reader.remaining_bits(), 12);
        let _ = reader.read_bits(5).unwrap();
        assert_eq!(reader.remaining_bits(), 7);
        let _ = reader.read_bits(7).unwrap();
        assert_eq!(reader.remaining_bits(), 0);
        assert!(reader.is_eof());

        // Arrange & Act: verify `BitWriter` order accessors and primitive bit-width guards.
        // Writer operations
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        assert_eq!(writer.byte_order(), ByteOrder::BigEndian);
        writer.set_bit_order(BitOrder::LeastSignificantBitFirst);

        // Write 0 bits returns Ok(())
        assert!(writer.write_bits(0, 0).is_ok());

        // Write > 64 bits returns ImplementationLimit error
        let err_write_large = writer.write_bits(1, 65);
        assert!(
            matches!(err_write_large, Err(ref e) if e.kind == DFDLErrorKind::ImplementationLimit)
        );

        // Act & Assert: aligned bulk `write_bytes` delegates cleanly to `VecByteSink`.
        // Test write_bytes aligned
        let mut aligned_writer = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        aligned_writer.write_bytes(b"hello world").unwrap();
        assert_eq!(
            aligned_writer.into_sink().into_vec().as_slice(),
            b"hello world"
        );

        // Act & Assert: unaligned `write_bytes` packs bit-shifted bytes between sub-byte writes.
        // Test write_bytes unaligned
        let mut unaligned_writer = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        unaligned_writer.write_bits(0b101, 3).unwrap();
        unaligned_writer.write_bytes(&[0xAA, 0x55]).unwrap();
        unaligned_writer.write_bits(0b11100, 5).unwrap();
        // 3 bits (101) + 8 bits (10101010) + 8 bits (01010101) + 5 bits (11100) = 24 bits (3 bytes)
        // 101_10101 010_01010 101_11100 = 0xB5, 0x4A, 0xBC
        assert_eq!(
            unaligned_writer.into_sink().into_vec().as_slice(),
            &[0xB5, 0x4A, 0xBC]
        );
    }

    /// Verifies sub-byte bit extraction order for both MSBF and LSBF within a single byte.
    #[test]
    fn test_sub_byte_inlined_fastpath_msbf_and_lsbf() {
        // Arrange & Act: MSBF extracts from the most-significant bit downward.
        // MSBF: byte = 0b1101_0010 (0xD2)
        // Read 2 bits: 0b11 (3), bits_in_buf becomes 6
        // Read 5 bits: 0b01001 (9), bits_in_buf becomes 1
        // Read 1 bit : 0b0 (0), bits_in_buf becomes 0
        let data_msbf = [0b1101_0010u8];
        let mut r_msbf = BitReader::new(
            SliceByteSource::new(&data_msbf),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert_eq!(r_msbf.read_bits(2).unwrap(), 0b11);
        assert_eq!(r_msbf.read_bits(5).unwrap(), 0b01001);
        assert_eq!(r_msbf.read_bits(1).unwrap(), 0b0);
        // Assert: all 8 MSBF bits are consumed.
        assert!(r_msbf.is_eof());

        // Arrange & Act: LSBF extracts from the least-significant bit upward.
        // LSBF: byte = 0b1101_0010 (0xD2)
        // Read 2 bits: 0b10 (2)
        // Read 3 bits: 0b100 (4)
        // Read 3 bits: 0b110 (6)
        let data_lsbf = [0b1101_0010u8];
        let mut r_lsbf = BitReader::new(
            SliceByteSource::new(&data_lsbf),
            BitOrder::LeastSignificantBitFirst,
            ByteOrder::LittleEndian,
        );
        assert_eq!(r_lsbf.read_bits(2).unwrap(), 0b10);
        assert_eq!(r_lsbf.read_bits(3).unwrap(), 0b100);
        assert_eq!(r_lsbf.read_bits(3).unwrap(), 0b110);
        // Assert: all 8 LSBF bits are consumed.
        assert!(r_lsbf.is_eof());
    }

    /// Verifies 64-bit accumulator prefetching across unaligned reads, aligned `peek_bytes` with
    /// cached bytes, nested rollback, 61-bit refill-seam reads, and dynamic `set_bit_order` switches.
    #[test]
    fn test_bitreader_64bit_accumulator_unaligned_peek_align_and_bit_order_switch() {
        // Arrange: 12-byte buffer exercising multi-byte accumulator refills and order transitions.
        let data = [
            0xA5, 0x5A, 0xF0, 0x0F, 0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE, 0xF1,
        ];
        let mut r = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        // Act & Assert: consume 3 + 10 + 11 = 24 bits across three unaligned MSBF reads.
        // Multi-field unaligned MSBF reads summing to 24 bits (returns to byte boundary)
        assert_eq!(r.read_bits(3).unwrap(), 0b101);
        assert!(!r.is_byte_aligned());
        assert_eq!(r.read_bits(10).unwrap(), 0b00101_01011);
        assert!(!r.is_byte_aligned());
        assert_eq!(r.read_bits(11).unwrap(), 0b010_1111_0000);
        assert!(r.is_byte_aligned());
        assert_eq!(r.position().0, 24);

        // Assert: `peek_bytes` resolves to logical byte offset 3 even with prefetched bytes cached.
        // peek_bytes works at byte boundary even when whole bytes sit prefetched in 64-bit accumulator
        assert_eq!(r.peek_bytes(3), Some(&[0x0F, 0x12, 0x34][..]));

        // Act & Assert: nested checkpoints (aligned at 24 and unaligned at 25) roll back accurately.
        // Rollback while whole prefetched bytes sit in bit_buf must preserve exact checkpoint position
        let cp = r.checkpoint();
        assert_eq!(r.read_bits(8).unwrap(), 0x0F);
        r.rollback(cp).unwrap();
        assert_eq!(r.position().0, 24);
        let cp_unaligned = {
            let _ = r.read_bits(1).unwrap();
            r.checkpoint()
        };
        assert_eq!(r.read_bits(7).unwrap(), 0x0F);
        r.rollback(cp_unaligned).unwrap();
        assert_eq!(r.position().0, 25);
        r.rollback(cp).unwrap();
        assert_eq!(r.position().0, 24);

        // Act & Assert: 61-bit read from 3-bit offset exercises the accumulator split-and-refill path.
        // Reading 61 bits starting from an unaligned 3-bit offset across the 64-bit accumulator refill seam
        assert_eq!(r.read_bits(3).unwrap(), 0b000);
        let wide61 = r.read_bits(61).unwrap();
        let expected_wide61 = ((0x0Fu64 & 0x1F) << 56) | 0x12_3456_789A_BCDEu64;
        assert_eq!(wide61, expected_wide61);
        assert!(r.is_byte_aligned());
        assert_eq!(r.position().0, 88);

        // Assert: final byte `0xF1` drains the stream completely to EOF.
        // Remaining byte is 0xF1; test LSBF switch after rollback + align_to_byte
        assert_eq!(r.read_bits(8).unwrap(), 0xF1);
        assert!(r.is_eof());

        // Act & Assert: switch from LSBF to MSBF mid-byte, then align to the next byte boundary.
        let mut r2 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::LeastSignificantBitFirst,
            ByteOrder::LittleEndian,
        );
        assert_eq!(r2.read_bits(4).unwrap(), 0x5);
        r2.set_bit_order(BitOrder::MostSignificantBitFirst);
        // After reading 4 low bits in LSBF, align_to_byte skips remaining 4 bits of byte 0 and lands on byte 1 (0x5A).
        r2.align_to_byte();
        assert_eq!(r2.position().0, 8);
        assert_eq!(r2.read_bits(8).unwrap(), 0x5A);
    }

    /// Verifies `BitWriter` staged 64-bit writes and unaligned multi-chunk `write_bytes` roundtrips
    /// against `BitReader` in both MSBF and LSBF bit orders.
    #[test]
    fn test_bit_writer_64bit_staged_unaligned_msbf_and_lsbf() {
        // Arrange: 17-byte payload (> 2 chunks of 7 bytes) + 64-bit integer written unaligned.
        // MSBF: 3 bits + 64 bits + 17 bytes slice + 5 bits align = 200 bits (25 bytes), roundtrip via BitReader
        let payload_bytes: [u8; 17] = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF, 0x10, 0x32, 0x54, 0x76, 0x98, 0xBA,
            0xDC, 0xFE, 0x5A,
        ];
        let val64 = 0xDEAD_BEEF_CAFE_BABEu64;
        // Act (MSBF): write 3-bit prefix, split 64-bit value, 17-byte payload, and align.
        let mut w_msb = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        w_msb.write_bits(0b101, 3).unwrap();
        w_msb.write_bits(val64, 64).unwrap();
        w_msb.write_bytes(&payload_bytes).unwrap();
        w_msb.flush_align(0).unwrap();
        let bytes_msb = w_msb.into_sink().into_vec();

        // Assert: MSBF reader decodes exact 3-bit prefix, 64-bit integer, and 17-byte payload.
        let mut r_msb = BitReader::new(
            SliceByteSource::new(&bytes_msb),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert_eq!(r_msb.read_bits(3).unwrap(), 0b101);
        assert_eq!(r_msb.read_bits(64).unwrap(), val64);
        let mut read_back = [0u8; 17];
        r_msb.read_bytes(&mut read_back).unwrap();
        assert_eq!(read_back, payload_bytes);

        // Act (LSBF): repeat identical unaligned write sequence under LSBF ordering.
        // LSBF: same pattern in LSBF
        let mut w_lsb = BitWriter::new(
            VecByteSink::new(),
            BitOrder::LeastSignificantBitFirst,
            ByteOrder::LittleEndian,
        );
        w_lsb.write_bits(0b101, 3).unwrap();
        w_lsb.write_bits(val64, 64).unwrap();
        w_lsb.write_bytes(&payload_bytes).unwrap();
        w_lsb.flush_align(0).unwrap();
        let bytes_lsb = w_lsb.into_sink().into_vec();

        // Assert: LSBF reader decodes exact 3-bit prefix, 64-bit integer, and 17-byte payload.
        let mut r_lsb = BitReader::new(
            SliceByteSource::new(&bytes_lsb),
            BitOrder::LeastSignificantBitFirst,
            ByteOrder::LittleEndian,
        );
        assert_eq!(r_lsb.read_bits(3).unwrap(), 0b101);
        assert_eq!(r_lsb.read_bits(64).unwrap(), val64);
        let mut read_back_lsb = [0u8; 17];
        r_lsb.read_bytes(&mut read_back_lsb).unwrap();
        assert_eq!(read_back_lsb, payload_bytes);
    }

    /// Verifies `BitWriter::checkpoint` and `rollback` restore partial sub-byte bits and truncate
    /// flushed bytes in both MSBF and LSBF modes.
    #[test]
    fn test_bit_writer_subbyte_checkpoint_rollback() {
        // Arrange & Act (MSBF): write 4 bits, checkpoint, overwrite 16 bits, rollback, complete byte.
        // MSBF sub-byte rollback at 4 bits after flushing downstream bytes
        let mut w_msb = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        w_msb.write_bits(0b1010, 4).unwrap();
        let cp_msb = w_msb.checkpoint();
        w_msb.write_bits(0xDEAD, 16).unwrap();
        w_msb.rollback(cp_msb).unwrap();
        assert_eq!(w_msb.position().0, 4);
        w_msb.write_bits(0b0101, 4).unwrap();
        w_msb.flush().unwrap();
        // Assert: rolled-back bytes are truncated and replaced cleanly (`0b1010_0101`).
        assert_eq!(w_msb.into_sink().into_vec(), [0b1010_0101]);

        // Arrange & Act (LSBF): write 4 low bits, checkpoint, overwrite 16 bits, rollback, complete byte.
        // LSBF sub-byte rollback at 4 bits after flushing downstream bytes
        let mut w_lsb = BitWriter::new(
            VecByteSink::new(),
            BitOrder::LeastSignificantBitFirst,
            ByteOrder::LittleEndian,
        );
        w_lsb.write_bits(0x3, 4).unwrap();
        let cp_lsb = w_lsb.checkpoint();
        w_lsb.write_bits(0xBEEF, 16).unwrap();
        w_lsb.rollback(cp_lsb).unwrap();
        assert_eq!(w_lsb.position().0, 4);
        w_lsb.write_bits(0xC, 4).unwrap();
        w_lsb.flush().unwrap();
        // Assert: rolled-back bytes are truncated and replaced cleanly (`0xC3`).
        assert_eq!(w_lsb.into_sink().into_vec(), [0xC3]);
    }

    /// Regression tests for `BitReader` non-consuming EOF errors, `skip_bits` atomicity,
    /// mid-byte `bit_limit` clamping in `align_to_byte`, `BoundedSource::remaining_bytes`,
    /// and `BitWriter::with_bit_offset` phase alignment across bit-order switches.
    #[test]
    fn test_wave_pu6_bitreader_bitwriter_and_bounded_source() {
        use crate::io::source::BoundedSource;

        // Sub-case 1 (P0-2): failed `read_bits` leaves remaining 2 buffered bits intact.
        // P0-2: BitReader::read_bits does not consume buffered bits when insufficient bits remain.
        let src_ab = SliceByteSource::new(&[0b1010_1011]);
        let mut r_6 = BitReader::new(
            src_ab,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert_eq!(r_6.read_bits(6).unwrap(), 0b101010);
        assert_eq!(r_6.position().0, 6);
        assert!(r_6.read_bits(6).is_err());
        assert_eq!(r_6.position().0, 6);
        assert!(!r_6.is_eof());
        assert_eq!(r_6.read_bits(2).unwrap(), 0b11);
        assert!(r_6.is_eof());

        // Sub-case 2 (P2-3): `skip_bits` error preserves position, and `align_to_byte` clamps to `bit_limit`.
        // P2-3: skip_bits leaves position intact on error; align_to_byte respects mid-byte bit_limit.
        let mut r_skip = BitReader::new(
            SliceByteSource::new(&[0xAB, 0xCD]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert_eq!(r_skip.read_bits(3).unwrap(), 0b101);
        assert!(r_skip.skip_bits(100).is_err());
        assert_eq!(r_skip.position().0, 3);
        r_skip.set_bit_limit(Some(6));
        r_skip.align_to_byte();
        assert_eq!(r_skip.position().0, 6);
        r_skip.set_bit_limit(None);
        assert_eq!(r_skip.available_bits(), 10);

        // Sub-case 3 (P2-3): `BoundedSource` never reports more bytes than its inner source holds.
        // P2-3: BoundedSource::remaining_bytes clamps to inner.remaining_bytes().
        let bounded = BoundedSource::new(SliceByteSource::new(&[1, 2]), 10).unwrap();
        assert_eq!(bounded.remaining_bytes(), 2);

        // Sub-case 4 (P0-3): offset-seeded `BitWriter` preserves modulo-8 alignment across `set_bit_order`.
        // P0-3: BitWriter::with_bit_offset maintains bits_in_buf == position % 8 across bitOrder switch.
        let mut sub_w = BitWriter::with_bit_offset(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
            3,
        );
        sub_w.write_bits(0b1_1010, 5).unwrap();
        assert_eq!(sub_w.position().0, 8);
        assert!(sub_w.is_byte_aligned());
        sub_w.set_bit_order(BitOrder::LeastSignificantBitFirst);
        sub_w.write_bits(0b1011, 4).unwrap();
        assert_eq!(sub_w.position().0, 12);
        sub_w.flush().unwrap();
        let raw = sub_w.into_sink().into_vec();
        assert_eq!(raw, alloc::vec![0b0001_1010, 0x0B]);
    }

    /// Verifies that an unaligned `BitReader::read_bytes` failure on short input rolls back
    /// atomically without consuming the remaining bits.
    #[test]
    fn test_wave_pu36_read_bytes_unaligned_atomic_eof() {
        // Arrange: 16-bit reader advanced by 3 bits (13 bits left).
        let mut r = BitReader::new(
            SliceByteSource::new(&[0xAB, 0xCD]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert_eq!(r.read_bits(3).unwrap(), 0b101);
        // Act: request 2 bytes (16 bits > 13 available) and confirm rollback.
        assert!(r.read_bytes(&mut [0u8; 2]).is_err());
        // Assert: position and remaining bits are preserved and readable.
        assert_eq!(r.position().0, 3);
        assert_eq!(r.available_bits(), 13);
        assert_eq!(r.read_bits(5).unwrap(), 0b0_1011);
        assert_eq!(r.read_bits(8).unwrap(), 0xCD);
    }

    /// Verifies `try_set_bit_order` enforces DFDL §11.4 byte-boundary alignment and
    /// `flush_align_fill_byte` applies bit-position correspondence for both MSBF and LSBF.
    #[test]
    fn test_try_set_bit_order_and_flush_align_fill_byte() {
        let mut r = BitReader::new(
            SliceByteSource::new(&[0xAB, 0xCD]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(r
            .try_set_bit_order(BitOrder::LeastSignificantBitFirst)
            .is_ok());
        assert_eq!(r.read_bits(3).unwrap(), 0b011);
        assert!(matches!(
            r.try_set_bit_order(BitOrder::MostSignificantBitFirst),
            Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition
        ));

        let mut w_msb = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(w_msb
            .try_set_bit_order(BitOrder::LeastSignificantBitFirst)
            .is_ok());
        assert!(w_msb
            .try_set_bit_order(BitOrder::MostSignificantBitFirst)
            .is_ok());
        // Write 3 high bits `110` then fill remaining 5 low bits from 0xAB (1010_1011 -> 0_1011).
        w_msb.write_bits(0b110, 3).unwrap();
        assert!(matches!(
            w_msb.try_set_bit_order(BitOrder::LeastSignificantBitFirst),
            Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition
        ));
        w_msb.flush_align_fill_byte(0xAB).unwrap();
        assert_eq!(w_msb.into_sink().into_vec(), alloc::vec![0b1100_1011]);

        let mut w_lsb = BitWriter::new(
            VecByteSink::new(),
            BitOrder::LeastSignificantBitFirst,
            ByteOrder::LittleEndian,
        );
        // Write 3 low bits `110` then fill remaining 5 high bits from 0xAB (1010_1011 -> 1010_1).
        w_lsb.write_bits(0b110, 3).unwrap();
        w_lsb.flush_align_fill_byte(0xAB).unwrap();
        assert_eq!(w_lsb.into_sink().into_vec(), alloc::vec![0b1010_1110]);
    }

    #[test]
    fn test_bit_cursor_and_write_fill_padding() {
        use crate::io::traits::BitCursor;

        let data = [0xAAu8, 0xBB, 0xCC, 0xDD];
        let mut r = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert_eq!(r.cursor_bit_position(), 0);
        assert_eq!(r.cursor_bit_order(), BitOrder::MostSignificantBitFirst);
        r.advance_framing_bits(12, 0xFF).unwrap();
        assert_eq!(r.cursor_bit_position(), 12);
        r.advance_framing_bits(0, 0xFF).unwrap();
        assert_eq!(r.cursor_bit_position(), 12);

        let mut w = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        w.write_bits(0b101, 3).unwrap();
        // Pad 5 head bits (0xFF -> 0b11111) + 1 full byte (0xFF) + 3 tail bits (0xFF -> 0b111).
        w.advance_framing_bits(16, 0xFF).unwrap();
        assert_eq!(w.cursor_bit_position(), 19);
        w.flush_align(0).unwrap();
        assert_eq!(
            w.into_sink().into_vec(),
            alloc::vec![0b1011_1111, 0xFF, 0b1110_0000]
        );
    }
}
