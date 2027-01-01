//! Bit-addressed `BitReader` stream adapter over any [`ByteSource`].

use super::bit_mask_u64;
use crate::io::traits::{BitOrder, ByteOrder, ByteSource, Checkpoint};
use dfdl_types::error::{DFDLError, DFDLResult};
use dfdl_types::BitOffset;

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
        let source_rem = if self.source.remaining_bytes() == 0 && self.source.is_streaming() {
            let can_pull = match self.bit_limit {
                Some(limit) => self.source.position().0 < limit,
                None => true,
            };
            if can_pull {
                self.source.ensure_available(1)
            } else {
                0
            }
        } else {
            self.source.remaining_bytes()
        };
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
    /// A populated `DFDLError` describing the requested vs. available bit counts, or
    /// `LimitKind::OutOfMemory` if the underlying streaming source exceeded its buffer cap.
    #[cold]
    pub fn insufficient_bits_err(&self, needed: usize) -> DFDLError {
        if self.source.is_limit_exceeded() {
            return DFDLError::limit_static(
                dfdl_types::LimitKind::OutOfMemory,
                "Implementation Limit: Streaming byte source buffer limit exceeded",
            );
        }
        let available = self.available_bits();
        let msg = alloc::format!(
            "Parse Error: Insufficient bits in data. Needed {} bit(s) but found only {} available (Insufficient binary data for primitive scalar)",
            needed,
            available
        );
        DFDLError::parse(dfdl_types::ParseKind::InsufficientData, &msg).with_shortage_bits(needed)
    }

    /// Returns `true` if the backing source is an open pull stream.
    #[inline]
    #[must_use]
    pub fn is_streaming(&self) -> bool {
        self.source.is_streaming()
    }

    /// Returns `true` if the backing streaming source hit its buffer cap or OOM limit.
    #[inline]
    #[must_use]
    pub fn is_limit_exceeded(&self) -> bool {
        self.source.is_limit_exceeded()
    }

    /// Returns a shared reference to the underlying `ByteSource`.
    #[inline]
    #[must_use]
    pub fn source(&self) -> &S {
        &self.source
    }

    /// Returns a mutable reference to the underlying `ByteSource`.
    #[inline]
    pub fn source_mut(&mut self) -> &mut S {
        &mut self.source
    }

    /// Consumes this `BitReader` and returns the underlying `ByteSource`.
    #[inline]
    pub fn into_source(self) -> S
    where
        S: Sized,
    {
        self.source
    }

    /// Ensures at least `needed_bits` are readable from the current position (Daffodil `isDefinedForLength`).
    ///
    /// Checks `bit_limit` first and never pulls past it. For non-streaming sources this is an O(1)
    /// comparison against `available_bits()`.
    #[inline]
    pub fn has_bits(&mut self, needed_bits: usize) -> bool {
        if needed_bits == 0 {
            return true;
        }
        if let Some(limit) = self.bit_limit {
            if self.position().0.saturating_add(needed_bits) > limit {
                return false;
            }
        }
        if self.available_bits() >= needed_bits {
            return true;
        }
        if !self.source.is_streaming() {
            return false;
        }
        // Account for already-buffered whole/partial bits before asking the source for more bytes.
        let deficit_bits = needed_bits.saturating_sub(self.bits_in_buf);
        let min_bytes = deficit_bits.div_ceil(8);
        let _ = self.source.ensure_available(min_bytes);
        self.available_bits() >= needed_bits
    }

    /// Returns `true` only when no more bits remain before `bit_limit` or true stream EOF.
    ///
    /// On streaming sources with an empty buffer, pulls at least 1 byte to check for EOF.
    #[inline]
    pub fn is_at_eof(&mut self) -> bool {
        !self.has_bits(1)
    }

    /// Pulls on demand so at least `min_bytes` whole bytes are readable (clamped to `bit_limit`).
    ///
    /// Returns the number of whole remaining bytes now available.
    #[inline]
    pub fn ensure_bytes(&mut self, min_bytes: usize) -> usize {
        if min_bytes == 0 || !self.source.is_streaming() {
            return self.remaining_bytes();
        }
        let allowed = if let Some(limit) = self.bit_limit {
            let rem_bits = limit.saturating_sub(self.position().0);
            min_bytes.min(rem_bits / 8)
        } else {
            min_bytes
        };
        let buf_whole = self.bits_in_buf / 8;
        if allowed > buf_whole {
            let need_from_src = allowed.saturating_sub(buf_whole);
            let _ = self.source.ensure_available(need_from_src);
        }
        self.remaining_bytes()
    }

    /// Rewinds any whole prefetched bytes into `source`, keeping sub-byte remainder bits intact.
    ///
    /// Exposes the existing internal helper so streaming sessions can safely rebase the source
    /// between messages without dropping prefetched bytes belonging to the next frame.
    #[inline]
    pub fn rewind_whole_bytes(&mut self) -> DFDLResult<()> {
        self.rewind_unread_whole_bytes()
    }

    /// Releases buffered bytes strictly before the current logical position on streaming sources.
    #[inline]
    pub fn discard_before_current(&mut self) {
        let pos = self.position();
        self.source.discard_before(pos);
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

        // Pull on demand if this is a streaming source before failing on insufficient bits.
        if !self.has_bits(num_bits) {
            return Err(self.insufficient_bits_err(num_bits));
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

        // Pre-validate availability (pulling on demand for streams) so insufficient-data skips fail fast.
        if !self.has_bits(bits) {
            if self.source.is_limit_exceeded() {
                return Err(DFDLError::limit_static(
                    dfdl_types::LimitKind::OutOfMemory,
                    "Implementation Limit: Streaming byte source buffer limit exceeded",
                ));
            }
            return Err(DFDLError::parse_static(
                dfdl_types::ParseKind::InsufficientData,
                "Insufficient binary data to skip bits",
            )
            .with_shortage_bits(bits));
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
                )
                .with_shortage_bits(total_bits));
            }
        }

        self.rewind_unread_whole_bytes()?;
        if self.bits_in_buf == 0 {
            // Byte-aligned bulk read directly from the underlying `ByteSource`.
            self.source.read_bytes(buf)
        } else {
            // Unaligned read: verify total bits (pulling on demand) before checkpointing extraction.
            if !self.has_bits(total_bits) {
                if self.source.is_limit_exceeded() {
                    return Err(DFDLError::limit_static(
                        dfdl_types::LimitKind::OutOfMemory,
                        "Implementation Limit: Streaming byte source buffer limit exceeded",
                    ));
                }
                return Err(DFDLError::parse_static(
                    dfdl_types::ParseKind::InsufficientData,
                    "Insufficient binary data for byte block",
                )
                .with_shortage_bits(total_bits));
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
        Checkpoint::for_reader(self.position(), self.bit_order)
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
        // Check `offset + num_bits` without overflow (pulling on demand for streaming sources).
        let needed = offset.checked_add(num_bits);
        if needed.is_none_or(|n| !self.has_bits(n)) {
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
