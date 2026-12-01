//! Bit-addressable transactional reader (`BitReader`) and writer (`BitWriter`).
//!
//! Implements MSBF/LSBF bit ordering, big/little endian byte ordering, and transactional state rollback.


use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::io::traits::{BitOrder, ByteOrder, ByteSink, ByteSource, Checkpoint};
use crate::types::BitOffset;

#[inline]
const fn bit_mask_u64(n: usize) -> u64 {
    if n >= 64 {
        u64::MAX
    } else {
        (1u64 << n).saturating_sub(1)
    }
}

/// Transactional bit-addressable reader backed by a 64-bit shift-register accumulator.
#[derive(Debug)]
pub struct BitReader<S: ByteSource> {
    source: S,
    bit_order: BitOrder,
    byte_order: ByteOrder,
    bit_buf: u64,
    bits_in_buf: usize,
    sequence: u64,
    bit_limit: Option<usize>,
}

impl<S: ByteSource> BitReader<S> {
    /// Creates a new [`BitReader`] wrapping a byte source.
    #[inline]
    pub fn new(source: S, bit_order: BitOrder, byte_order: ByteOrder) -> Self {
        Self {
            source,
            bit_order,
            byte_order,
            bit_buf: 0,
            bits_in_buf: 0,
            sequence: 0,
            bit_limit: None,
        }
    }

    /// Returns the active bit ordering mode.
    #[inline]
    #[must_use]
    pub const fn bit_order(&self) -> BitOrder {
        self.bit_order
    }

    /// Sets the active bit ordering mode, rewinding any whole prefetched bytes so bit order
    /// switches re-interpret subsequent unread bytes cleanly.
    #[inline]
    pub fn set_bit_order(&mut self, bit_order: BitOrder) {
        if bit_order != self.bit_order {
            let _ = self.rewind_unread_whole_bytes();
            self.bit_order = bit_order;
        }
    }

    /// Rewinds whole unread bytes buffered in `bit_buf` back onto `self.source`, keeping
    /// only any sub-byte remainder (`0..8` bits) in `bit_buf`.
    fn rewind_unread_whole_bytes(&mut self) -> DFDLResult<()> {
        let whole = self.bits_in_buf / 8;
        if whole == 0 {
            return Ok(());
        }
        let rewound_bits = whole.saturating_mul(8);
        let target = BitOffset(self.source.position().0.saturating_sub(rewound_bits));
        self.source.set_position(target)?;
        let rem = self.bits_in_buf % 8;
        if rem == 0 {
            self.bit_buf = 0;
            self.bits_in_buf = 0;
        } else {
            match self.bit_order {
                BitOrder::MostSignificantBitFirst => {
                    self.bit_buf >>= rewound_bits;
                    self.bit_buf &= bit_mask_u64(rem);
                }
                BitOrder::LeastSignificantBitFirst => {
                    self.bit_buf &= bit_mask_u64(rem);
                }
            }
            self.bits_in_buf = rem;
        }
        Ok(())
    }

    /// Refills up to 56 additional bits (7 whole bytes) into the 64-bit shift-register buffer
    /// while respecting `source.remaining_bytes()` and `bit_limit`.
    #[inline]
    fn refill_bits(&mut self) -> DFDLResult<()> {
        let space_bytes = 64usize.saturating_sub(self.bits_in_buf) / 8;
        if space_bytes == 0 {
            return Ok(());
        }
        let source_rem = self.source.remaining_bytes();
        let limit_bytes = if let Some(limit) = self.bit_limit {
            limit.saturating_sub(self.source.position().0).div_ceil(8)
        } else {
            usize::MAX
        };
        let to_read = space_bytes.min(source_rem).min(limit_bytes);
        if to_read == 0 {
            return Ok(());
        }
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
        let mut scratch = [0u8; 8];
        if let Some(sub) = scratch.get_mut(..to_read) {
            self.source.read_bytes(sub)?;
            match self.bit_order {
                BitOrder::MostSignificantBitFirst => {
                    if to_read == 8 {
                        self.bit_buf = u64::from_be_bytes(scratch);
                    } else {
                        let word_shift = 8usize.saturating_sub(to_read).saturating_mul(8) as u32;
                        let word = u64::from_be_bytes(scratch).wrapping_shr(word_shift);
                        let buf_shift = to_read.saturating_mul(8) as u32;
                        self.bit_buf = self.bit_buf.wrapping_shl(buf_shift) | word;
                    }
                }
                BitOrder::LeastSignificantBitFirst => {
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
    #[inline]
    fn pop_buffered_bits(&mut self, count: usize) -> u64 {
        let mask = bit_mask_u64(count);
        match self.bit_order {
            BitOrder::MostSignificantBitFirst => {
                let shift = self.bits_in_buf.saturating_sub(count);
                let val = (self.bit_buf >> shift) & mask;
                self.bits_in_buf = shift;
                self.bit_buf &= bit_mask_u64(shift);
                val
            }
            BitOrder::LeastSignificantBitFirst => {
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

    /// Returns the active byte ordering mode.
    #[inline]
    #[must_use]
    pub const fn byte_order(&self) -> ByteOrder {
        self.byte_order
    }

    /// Returns current bit position.
    pub fn position(&self) -> BitOffset {
        let byte_pos = self.source.position();
        let unread_bits = self.bits_in_buf;
        BitOffset(byte_pos.0.saturating_sub(unread_bits))
    }

    /// Sets an optional bit limit on the reader.
    #[inline]
    pub fn set_bit_limit(&mut self, limit: Option<usize>) {
        self.bit_limit = limit;
    }

    /// Returns the active bit limit, if any.
    #[inline]
    #[must_use]
    pub const fn bit_limit(&self) -> Option<usize> {
        self.bit_limit
    }

    /// Peeks up to `max_bytes` directly from the underlying byte source if the reader is byte-aligned.
    #[inline]
    #[must_use]
    pub fn peek_bytes(&self, max_bytes: usize) -> Option<&[u8]> {
        if !self.is_byte_aligned() {
            return None;
        }
        let allowed = if let Some(limit) = self.bit_limit {
            let rem_bits = limit.saturating_sub(self.position().0);
            max_bytes.min(rem_bits / 8)
        } else {
            max_bytes
        };
        if self.bits_in_buf == 0 {
            self.source.peek_slice(allowed)
        } else {
            let byte_pos = self.position().0 / 8;
            self.source.peek_slice_at(byte_pos, allowed)
        }
    }

    /// Returns whether the reader is currently aligned to a whole byte boundary.
    #[inline]
    #[must_use]
    pub const fn is_byte_aligned(&self) -> bool {
        self.bits_in_buf.is_multiple_of(8)
    }

    /// Returns remaining readable bits from the current reader position, bounded by any active `bit_limit`.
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

    #[cold]
    pub(crate) fn insufficient_bits_err(&self, needed: usize) -> DFDLError {
        let available = self.available_bits();
        let msg = alloc::format!(
            "Parse Error: Insufficient bits in data. Needed {} bit(s) but found only {} available (Insufficient binary data for primitive scalar)",
            needed,
            available
        );
        DFDLError::new(DFDLErrorKind::Parse, &msg)
    }

    /// Reads up to 64 bits from the stream as an unsigned integer value.
    #[inline]
    pub fn read_bits(&mut self, num_bits: usize) -> DFDLResult<u64> {
        if num_bits == 0 {
            return Ok(0);
        }
        if num_bits > 64 {
            return Err(DFDLError::new(
                DFDLErrorKind::ImplementationLimit,
                "Cannot read more than 64 bits in a single primitive operation",
            ));
        }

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
        if self.bits_in_buf == 0 && matches!(num_bits, 8 | 16 | 32 | 64) {
            if num_bits == 8 {
                return self
                    .source
                    .read_byte()
                    .map(|b| b as u64)
                    .map_err(|_| self.insufficient_bits_err(8));
            }
            match self.bit_order {
                BitOrder::MostSignificantBitFirst => match num_bits {
                    16 => {
                        let mut arr = [0u8; 2];
                        self.source
                            .read_bytes(&mut arr)
                            .map_err(|_| self.insufficient_bits_err(16))?;
                        return Ok(u16::from_be_bytes(arr) as u64);
                    }
                    32 => {
                        let mut arr = [0u8; 4];
                        self.source
                            .read_bytes(&mut arr)
                            .map_err(|_| self.insufficient_bits_err(32))?;
                        return Ok(u32::from_be_bytes(arr) as u64);
                    }
                    64 => {
                        let mut arr = [0u8; 8];
                        self.source
                            .read_bytes(&mut arr)
                            .map_err(|_| self.insufficient_bits_err(64))?;
                        return Ok(u64::from_be_bytes(arr));
                    }
                    _ => {}
                },
                BitOrder::LeastSignificantBitFirst => match num_bits {
                    16 => {
                        let mut arr = [0u8; 2];
                        self.source
                            .read_bytes(&mut arr)
                            .map_err(|_| self.insufficient_bits_err(16))?;
                        return Ok(u16::from_le_bytes(arr) as u64);
                    }
                    32 => {
                        let mut arr = [0u8; 4];
                        self.source
                            .read_bytes(&mut arr)
                            .map_err(|_| self.insufficient_bits_err(32))?;
                        return Ok(u32::from_le_bytes(arr) as u64);
                    }
                    64 => {
                        let mut arr = [0u8; 8];
                        self.source
                            .read_bytes(&mut arr)
                            .map_err(|_| self.insufficient_bits_err(64))?;
                        return Ok(u64::from_le_bytes(arr));
                    }
                    _ => {}
                },
            }
        }

        self.refill_bits()?;
        if num_bits <= self.bits_in_buf {
            return Ok(self.pop_buffered_bits(num_bits));
        }

        // Only reachable when `bits_in_buf > 0` had fractional bits and `num_bits > bits_in_buf`
        // (e.g. reading 57..=64 bits while unaligned). Drain first chunk, read final tail byte, combine.
        if self.bits_in_buf == 0 {
            return Err(self.insufficient_bits_err(num_bits));
        }
        let first_bits = self.bits_in_buf;
        let rem_bits = num_bits.saturating_sub(first_bits);
        let first_val = self.pop_buffered_bits(first_bits);
        self.refill_bits()?;
        if rem_bits > self.bits_in_buf {
            let mut available = self
                .source
                .remaining_bytes()
                .saturating_mul(8)
                .saturating_add(self.bits_in_buf)
                .saturating_add(first_bits);
            if let Some(limit) = self.bit_limit {
                available = available.min(
                    limit.saturating_sub(self.position().0.saturating_sub(first_bits)),
                );
            }
            let msg = alloc::format!(
                "Parse Error: Insufficient bits in data. Needed {} bit(s) but found only {} available (Insufficient binary data for primitive scalar)",
                num_bits, available
            );
            return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
        }
        let second_val = self.pop_buffered_bits(rem_bits);
        let combined = match self.bit_order {
            BitOrder::MostSignificantBitFirst => (first_val << rem_bits) | second_val,
            BitOrder::LeastSignificantBitFirst => first_val | (second_val << first_bits),
        };
        Ok(combined)
    }

    /// Skips the specified number of bits in the reader.
    pub fn skip_bits(&mut self, mut bits: usize) -> DFDLResult<()> {
        if bits == 0 {
            return Ok(());
        }

        if let Some(limit) = self.bit_limit {
            if self.position().0.saturating_add(bits) > limit {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Insufficient binary data to skip bits",
                ));
            }
        }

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
            let target = cur
                .checked_add(crate::types::BitOffset(whole_bits))
                .ok_or_else(|| {
                    DFDLError::new(DFDLErrorKind::Parse, "Bit position overflow during skip")
                })?;
            self.source.set_position(target)?;
            bits = bits.saturating_sub(whole_bits);
        }

        if bits > 0 {
            let _ = self.read_bits(bits)?;
        }
        Ok(())
    }

    /// Reads exactly `buf.len()` bytes into `buf`.
    ///
    /// If the reader is byte-aligned, delegates directly to the underlying [`ByteSource::read_bytes`] for maximum throughput.
    /// Otherwise, extracts bytes bit-by-bit.
    pub fn read_bytes(&mut self, buf: &mut [u8]) -> DFDLResult<()> {
        if buf.is_empty() {
            return Ok(());
        }

        let total_bits = buf.len().saturating_mul(8);
        if let Some(limit) = self.bit_limit {
            if self.position().0.saturating_add(total_bits) > limit {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Insufficient binary data for byte block",
                ));
            }
        }

        self.rewind_unread_whole_bytes()?;
        if self.bits_in_buf == 0 {
            self.source.read_bytes(buf)
        } else {
            for b in buf.iter_mut() {
                *b = self.read_bits(8)? as u8;
            }
            Ok(())
        }
    }

    /// Aligns reader to next whole byte boundary, discarding any unread bits in current partial byte.
    pub fn align_to_byte(&mut self) {
        let _ = self.rewind_unread_whole_bytes();
        self.bits_in_buf = 0;
        self.bit_buf = 0;
    }

    /// Returns true if no more bits are available in the reader.
    #[must_use]
    pub fn is_eof(&self) -> bool {
        if let Some(limit) = self.bit_limit {
            if self.position().0 >= limit {
                return true;
            }
        }
        self.bits_in_buf == 0 && self.source.remaining_bytes() == 0
    }

    /// Returns the estimated remaining bytes available in the reader.
    #[inline]
    #[must_use]
    pub fn remaining_bytes(&self) -> usize {
        if let Some(limit) = self.bit_limit {
            let cur = self.position().0;
            let limit_rem = limit.saturating_sub(cur).checked_div(8).unwrap_or(0);
            let source_rem = self
                .source
                .remaining_bytes()
                .saturating_add(self.bits_in_buf.div_ceil(8));
            limit_rem.min(source_rem)
        } else {
            self.source
                .remaining_bytes()
                .saturating_add(self.bits_in_buf.div_ceil(8))
        }
    }

    /// Returns the exact number of remaining bits available in the reader.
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

    /// Creates a transaction checkpoint marker.
    pub fn checkpoint(&self) -> Checkpoint {
        Checkpoint {
            bit_position: self.position(),
            sequence: self.sequence,
        }
    }

    /// Rolls back the reader state to a checkpoint.
    pub fn rollback(&mut self, cp: Checkpoint) -> DFDLResult<()> {
        if cp.bit_position == self.position() {
            self.sequence = cp.sequence;
            return Ok(());
        }
        let bit_pos = cp.bit_position.0;
        let byte_pos = bit_pos.checked_div(8).unwrap_or(0);
        let rem_bits = bit_pos.checked_rem(8).unwrap_or(0);

        self.bit_buf = 0;
        self.bits_in_buf = 0;
        self.source.set_position(BitOffset(byte_pos.saturating_mul(8)))?;
        if rem_bits > 0 {
            let _ = self.read_bits(rem_bits)?;
        }
        self.sequence = cp.sequence;
        Ok(())
    }

    /// Peeks ahead `offset` bits and reads `num_bits` bits (up to 128 bits) without advancing the reader position.
    pub fn lookahead_bits(&mut self, offset: usize, num_bits: usize) -> DFDLResult<u128> {
        let cp = self.checkpoint();
        let res = (|| {
            if offset > 0 {
                self.skip_bits(offset)?;
            }
            if num_bits <= 64 {
                self.read_bits(num_bits).map(|v| v as u128)
            } else if num_bits <= 128 {
                let high_count = num_bits.saturating_sub(64);
                let high = self.read_bits(high_count)? as u128;
                let low = self.read_bits(64)? as u128;
                Ok((high << 64) | low)
            } else {
                Err(DFDLError::new(
                    DFDLErrorKind::ImplementationLimit,
                    "Look-ahead distance exceeds 128 bits limit",
                ))
            }
        })();
        let _ = self.rollback(cp);
        res.map_err(|e| {
            if e.kind == DFDLErrorKind::ImplementationLimit {
                e
            } else {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Insufficient bits available: {}", e),
                )
            }
        })
    }
}

/// Transactional bit-addressable writer.
#[derive(Debug)]
pub struct BitWriter<W: ByteSink> {
    sink: W,
    bit_order: BitOrder,
    byte_order: ByteOrder,
    bit_buf: u8,
    bits_in_buf: usize,
    bit_offset_base: usize,
}

impl<W: ByteSink> BitWriter<W> {
    /// Creates a new [`BitWriter`] wrapping a byte sink.
    #[inline]
    pub fn new(sink: W, bit_order: BitOrder, byte_order: ByteOrder) -> Self {
        Self::with_bit_offset(sink, bit_order, byte_order, 0)
    }

    /// Creates a new [`BitWriter`] with a logical starting bit offset (used for suspended segments).
    #[inline]
    pub fn with_bit_offset(
        sink: W,
        bit_order: BitOrder,
        byte_order: ByteOrder,
        bit_offset_base: usize,
    ) -> Self {
        Self {
            sink,
            bit_order,
            byte_order,
            bit_buf: 0,
            bits_in_buf: 0,
            bit_offset_base,
        }
    }
    /// Returns a reference to the underlying byte sink.
    #[inline]
    #[must_use]
    pub const fn sink(&self) -> &W {
        &self.sink
    }

    /// Consumes the writer and returns the inner byte sink.
    #[inline]
    pub fn into_sink(self) -> W {
        self.sink
    }

    /// Returns the active byte ordering mode.
    #[inline]
    #[must_use]
    pub const fn byte_order(&self) -> ByteOrder {
        self.byte_order
    }

    /// Returns the active bit ordering mode.
    #[inline]
    #[must_use]
    pub const fn bit_order(&self) -> BitOrder {
        self.bit_order
    }

    /// Sets the active bit ordering mode.
    #[inline]
    pub fn set_bit_order(&mut self, bit_order: BitOrder) {
        self.bit_order = bit_order;
    }

    /// Returns the current bit position written to the sink.
    pub fn position(&self) -> BitOffset {
        BitOffset(
            self.bit_offset_base
                .saturating_add(self.sink.position().0)
                .saturating_add(self.bits_in_buf),
        )
    }

    /// Returns whether the writer is currently byte-aligned (no buffered unwritten bits).
    #[inline]
    #[must_use]
    pub fn is_byte_aligned(&self) -> bool {
        self.bits_in_buf == 0
    }

    /// Writes up to 64 bits to the stream.
    #[inline]
    pub fn write_bits(&mut self, value: u64, num_bits: usize) -> DFDLResult<()> {
        if num_bits == 0 {
            return Ok(());
        }
        if num_bits > 64 {
            return Err(DFDLError::new(
                DFDLErrorKind::ImplementationLimit,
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
                        let b = (value as u16).to_be_bytes();
                        return self.sink.write_bytes(&b);
                    }
                    32 => {
                        let b = (value as u32).to_be_bytes();
                        return self.sink.write_bytes(&b);
                    }
                    64 => {
                        let b = value.to_be_bytes();
                        return self.sink.write_bytes(&b);
                    }
                    _ => {}
                },
                BitOrder::LeastSignificantBitFirst => match num_bits {
                    16 => {
                        let b = (value as u16).to_le_bytes();
                        return self.sink.write_bytes(&b);
                    }
                    32 => {
                        let b = (value as u32).to_le_bytes();
                        return self.sink.write_bytes(&b);
                    }
                    64 => {
                        let b = value.to_le_bytes();
                        return self.sink.write_bytes(&b);
                    }
                    _ => {}
                },
            }
        }

        if num_bits > 56 && self.bits_in_buf > 0 {
            let split = num_bits.saturating_sub(8);
            match self.bit_order {
                BitOrder::MostSignificantBitFirst => {
                    self.write_bits_staged(value >> 8, split)?;
                    return self.write_bits_staged(value & 0xFF, 8);
                }
                BitOrder::LeastSignificantBitFirst => {
                    self.write_bits_staged(value, split)?;
                    return self.write_bits_staged(value >> split, 8);
                }
            }
        }
        self.write_bits_staged(value, num_bits)
    }

    /// Writes `num_bits` (`1..=64`, with `bits_in_buf + num_bits <= 64`) using a `u64` staging register
    /// so all completed bytes flush via a single `sink.write_bytes` call.
    #[inline]
    fn write_bits_staged(&mut self, value: u64, num_bits: usize) -> DFDLResult<()> {
        let val_masked = value & bit_mask_u64(num_bits);
        let total = self.bits_in_buf.saturating_add(num_bits);
        let whole_bytes = total / 8;
        let rem = total % 8;

        match self.bit_order {
            BitOrder::MostSignificantBitFirst => {
                let combined = if num_bits >= 64 {
                    val_masked
                } else {
                    ((self.bit_buf as u64) << num_bits) | val_masked
                };
                if whole_bytes > 0 {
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
                let combined = (self.bit_buf as u64) | (val_masked << self.bits_in_buf);
                if whole_bytes > 0 {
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
    /// When the writer is byte-aligned (`bits_in_buf == 0`), delegates directly to the underlying
    /// [`ByteSink::write_bytes`] for maximum bulk throughput (e.g. `extend_from_slice` in `VecByteSink`).
    /// When unaligned, packs 7-byte chunks in a `u64` staging register and flushes via bulk `write_bytes`.
    pub fn write_bytes(&mut self, buf: &[u8]) -> DFDLResult<()> {
        if buf.is_empty() {
            return Ok(());
        }
        if self.bits_in_buf == 0 {
            return self.sink.write_bytes(buf);
        }

        let rem = self.bits_in_buf;
        for chunk in buf.chunks(7) {
            let k = chunk.len();
            match self.bit_order {
                BitOrder::MostSignificantBitFirst => {
                    let mut combined = self.bit_buf as u64;
                    for &b in chunk {
                        combined = (combined << 8) | (b as u64);
                    }
                    let top = combined >> rem;
                    let pad = 64usize.saturating_sub(k.saturating_mul(8));
                    let staged = if pad >= 64 { 0 } else { top << pad }.to_be_bytes();
                    if let Some(out) = staged.get(..k) {
                        self.sink.write_bytes(out)?;
                    }
                    self.bit_buf = (combined & bit_mask_u64(rem)) as u8;
                }
                BitOrder::LeastSignificantBitFirst => {
                    let mut combined = self.bit_buf as u64;
                    let mut shift = rem;
                    for &b in chunk {
                        combined |= (b as u64) << shift;
                        shift = shift.saturating_add(8);
                    }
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

    /// Flushes partial byte buffer with pad bits to align to whole byte.
    pub fn flush_align(&mut self, pad_bit: u8) -> DFDLResult<()> {
        if self.bits_in_buf > 0 {
            let pad_count = 8usize.saturating_sub(self.bits_in_buf);
            let pad_val = if pad_bit == 0 {
                0u64
            } else {
                bit_mask_u64(pad_count)
            };
            self.write_bits(pad_val, pad_count)?;
        }
        Ok(())
    }

    /// Flushes any unwritten bits into sink.
    pub fn flush(&mut self) -> DFDLResult<()> {
        if self.bits_in_buf > 0 {
            self.flush_align(0)?;
        }
        Ok(())
    }

    /// Creates a transaction checkpoint marker.
    pub fn checkpoint(&self) -> Checkpoint {
        Checkpoint {
            bit_position: self.position(),
            sequence: 0,
        }
    }

    /// Rolls back the writer state to a checkpoint.
    pub fn rollback(&mut self, cp: Checkpoint) -> DFDLResult<()> {
        let rel_pos = BitOffset(cp.bit_position.0.saturating_sub(self.bit_offset_base));
        self.sink.set_position(rel_pos)?;
        self.bit_buf = 0;
        self.bits_in_buf = 0;
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::io::sink::VecByteSink;
    use crate::io::source::SliceByteSource;

    #[test]
    fn test_bit_reader_msbf_roundtrip() {
        let data = [0b1011_0100, 0b1100_1010];
        let src = SliceByteSource::new(&data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        assert_eq!(reader.read_bits(4).unwrap(), 0b1011);
        assert_eq!(reader.read_bits(4).unwrap(), 0b0100);
        assert_eq!(reader.read_bits(8).unwrap(), 0b1100_1010);
    }

    #[test]
    fn test_bit_writer_msbf_roundtrip() {
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        writer.write_bits(0b1011, 4).unwrap();
        writer.write_bits(0b0100, 4).unwrap();
        writer.write_bits(0b1100_1010, 8).unwrap();

        let inner_sink = writer.sink;
        assert_eq!(inner_sink.as_slice(), &[0b1011_0100, 0b1100_1010]);
    }

    #[test]
    fn test_transactional_rollback() {
        let data = [0xAA, 0xBB, 0xCC];
        let src = SliceByteSource::new(&data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let cp = reader.checkpoint();
        assert_eq!(reader.read_bits(8).unwrap(), 0xAA);
        assert_eq!(reader.read_bits(8).unwrap(), 0xBB);

        reader.rollback(cp).unwrap();
        assert_eq!(reader.read_bits(8).unwrap(), 0xAA);
    }

    #[test]
    fn test_unaligned_bitreader_bytes() {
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

        assert_eq!(buf.len(), 2);
    }

    /// Verifies lookahead_bits, zero-bit operations, limits, and order accessors.
    #[test]
    fn test_bitstream_lookahead_and_limits() {
        let data = [
            0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88,
            0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x00,
            0x12, 0x34,
        ];
        let src = SliceByteSource::new(&data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Byte order and remaining bytes
        assert_eq!(reader.byte_order(), ByteOrder::BigEndian);
        assert_eq!(reader.remaining_bytes(), 18);

        // Read 0 bits returns Ok(0)
        assert_eq!(reader.read_bits(0).unwrap(), 0);

        // Read > 64 bits returns ImplementationLimit error
        let err_read_large = reader.read_bits(65);
        assert!(matches!(err_read_large, Err(ref e) if e.kind == DFDLErrorKind::ImplementationLimit));

        // Lookahead <= 64 bits with 0 offset
        let la_64 = reader.lookahead_bits(0, 16).unwrap();
        assert_eq!(la_64, 0x1122);
        assert_eq!(reader.position(), crate::types::BitOffset(0)); // Position must be unchanged

        // Lookahead with offset > 0
        let la_offset = reader.lookahead_bits(8, 16).unwrap();
        assert_eq!(la_offset, 0x2233);
        assert_eq!(reader.position(), crate::types::BitOffset(0));

        // Lookahead up to 128 bits (e.g. 72 bits)
        let la_72 = reader.lookahead_bits(0, 72).unwrap();
        assert_eq!(reader.position(), crate::types::BitOffset(0));
        assert_eq!((la_72 >> 8) as u64, 0x1122334455667788);

        // Lookahead > 128 bits returns ImplementationLimit error
        let err_la_overflow = reader.lookahead_bits(0, 129);
        assert!(matches!(err_la_overflow, Err(ref e) if e.kind == DFDLErrorKind::ImplementationLimit));

        // Lookahead beyond stream end returns Parse error (insufficient bits)
        let err_la_insufficient = reader.lookahead_bits(0, 128 + 64);
        assert!(err_la_insufficient.is_err());
    }

    #[test]
    fn test_bitstream_remaining_bits() {
        let data = [0b1010_0000, 0b0000_0000]; // 2 bytes = 16 bits
        let src = SliceByteSource::new(&data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        assert_eq!(reader.remaining_bits(), 16);
        let _ = reader.read_bits(4).unwrap();
        assert_eq!(reader.remaining_bits(), 12);
        let _ = reader.read_bits(5).unwrap();
        assert_eq!(reader.remaining_bits(), 7);
        let _ = reader.read_bits(7).unwrap();
        assert_eq!(reader.remaining_bits(), 0);
        assert!(reader.is_eof());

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
        assert!(matches!(err_write_large, Err(ref e) if e.kind == DFDLErrorKind::ImplementationLimit));

        // Test write_bytes aligned
        let mut aligned_writer = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        aligned_writer.write_bytes(b"hello world").unwrap();
        assert_eq!(aligned_writer.into_sink().into_vec().as_slice(), b"hello world");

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
        assert_eq!(unaligned_writer.into_sink().into_vec().as_slice(), &[0xB5, 0x4A, 0xBC]);
    }

    #[test]
    fn test_sub_byte_inlined_fastpath_msbf_and_lsbf() {
        // MSBF: byte = 0b1101_0010 (0xD2)
        // Read 2 bits: 0b11 (3), bits_in_buf becomes 6
        // Read 5 bits: 0b01001 (9), bits_in_buf becomes 1
        // Read 1 bit : 0b0 (0), bits_in_buf becomes 0
        let data_msbf = [0b1101_0010u8];
        let mut r_msbf = BitReader::new(SliceByteSource::new(&data_msbf), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        assert_eq!(r_msbf.read_bits(2).unwrap(), 0b11);
        assert_eq!(r_msbf.read_bits(5).unwrap(), 0b01001);
        assert_eq!(r_msbf.read_bits(1).unwrap(), 0b0);
        assert!(r_msbf.is_eof());

        // LSBF: byte = 0b1101_0010 (0xD2)
        // Read 2 bits: 0b10 (2)
        // Read 3 bits: 0b100 (4)
        // Read 3 bits: 0b110 (6)
        let data_lsbf = [0b1101_0010u8];
        let mut r_lsbf = BitReader::new(SliceByteSource::new(&data_lsbf), BitOrder::LeastSignificantBitFirst, ByteOrder::LittleEndian);
        assert_eq!(r_lsbf.read_bits(2).unwrap(), 0b10);
        assert_eq!(r_lsbf.read_bits(3).unwrap(), 0b100);
        assert_eq!(r_lsbf.read_bits(3).unwrap(), 0b110);
        assert!(r_lsbf.is_eof());
    }

    #[test]
    fn test_bitreader_64bit_accumulator_unaligned_peek_align_and_bit_order_switch() {
        let data = [
            0xA5, 0x5A, 0xF0, 0x0F, 0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE, 0xF1,
        ];
        let mut r = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        // Multi-field unaligned MSBF reads summing to 24 bits (returns to byte boundary)
        assert_eq!(r.read_bits(3).unwrap(), 0b101);
        assert!(!r.is_byte_aligned());
        assert_eq!(r.read_bits(10).unwrap(), 0b00101_01011);
        assert!(!r.is_byte_aligned());
        assert_eq!(r.read_bits(11).unwrap(), 0b010_1111_0000);
        assert!(r.is_byte_aligned());
        assert_eq!(r.position().0, 24);

        // peek_bytes works at byte boundary even when whole bytes sit prefetched in 64-bit accumulator
        assert_eq!(r.peek_bytes(3), Some(&[0x0F, 0x12, 0x34][..]));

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

        // Reading 61 bits starting from an unaligned 3-bit offset across the 64-bit accumulator refill seam
        assert_eq!(r.read_bits(3).unwrap(), 0b000);
        let wide61 = r.read_bits(61).unwrap();
        let expected_wide61 =
            ((0x0Fu64 & 0x1F) << 56) | 0x12_3456_789A_BCDEu64;
        assert_eq!(wide61, expected_wide61);
        assert!(r.is_byte_aligned());
        assert_eq!(r.position().0, 88);

        // Remaining byte is 0xF1; test LSBF switch after rollback + align_to_byte
        assert_eq!(r.read_bits(8).unwrap(), 0xF1);
        assert!(r.is_eof());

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

    #[test]
    fn test_bit_writer_64bit_staged_unaligned_msbf_and_lsbf() {
        // MSBF: 3 bits + 64 bits + 17 bytes slice + 5 bits align = 200 bits (25 bytes), roundtrip via BitReader
        let payload_bytes: [u8; 17] = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF,
            0x10, 0x32, 0x54, 0x76, 0x98, 0xBA, 0xDC, 0xFE, 0x5A,
        ];
        let val64 = 0xDEAD_BEEF_CAFE_BABEu64;
        let mut w_msb = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        w_msb.write_bits(0b101, 3).unwrap();
        w_msb.write_bits(val64, 64).unwrap();
        w_msb.write_bytes(&payload_bytes).unwrap();
        w_msb.flush_align(0).unwrap();
        let bytes_msb = w_msb.into_sink().into_vec();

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

        // LSBF: same pattern in LSBF
        let mut w_lsb = BitWriter::new(VecByteSink::new(), BitOrder::LeastSignificantBitFirst, ByteOrder::LittleEndian);
        w_lsb.write_bits(0b101, 3).unwrap();
        w_lsb.write_bits(val64, 64).unwrap();
        w_lsb.write_bytes(&payload_bytes).unwrap();
        w_lsb.flush_align(0).unwrap();
        let bytes_lsb = w_lsb.into_sink().into_vec();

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
}

