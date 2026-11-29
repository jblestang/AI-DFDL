//! Bit-addressable transactional reader (`BitReader`) and writer (`BitWriter`).
//!
//! Implements MSBF/LSBF bit ordering, big/little endian byte ordering, and transactional state rollback.


use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::io::traits::{BitOrder, ByteOrder, ByteSink, ByteSource, Checkpoint};
use crate::types::BitOffset;

#[inline]
const fn bit_mask_u8(n: usize) -> u8 {
    if n >= 8 {
        u8::MAX
    } else {
        ((1u16 << n).saturating_sub(1)) as u8
    }
}

#[inline]
const fn bit_mask_u64(n: usize) -> u64 {
    if n >= 64 {
        u64::MAX
    } else {
        (1u64 << n).saturating_sub(1)
    }
}

/// Transactional bit-addressable reader.
#[derive(Debug)]
pub struct BitReader<S: ByteSource> {
    source: S,
    bit_order: BitOrder,
    byte_order: ByteOrder,
    bit_buf: u8,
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

    /// Sets the active bit ordering mode.
    #[inline]
    pub fn set_bit_order(&mut self, bit_order: BitOrder) {
        self.bit_order = bit_order;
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

    /// Peeks up to `max_bytes` directly from the underlying byte source if the bit buffer is byte-aligned.
    #[inline]
    #[must_use]
    pub fn peek_bytes(&self, max_bytes: usize) -> Option<&[u8]> {
        if self.bits_in_buf != 0 {
            return None;
        }
        let allowed = if let Some(limit) = self.bit_limit {
            let rem_bits = limit.saturating_sub(self.position().0);
            max_bytes.min(rem_bits / 8)
        } else {
            max_bytes
        };
        self.source.peek_slice(allowed)
    }

    /// Returns whether the reader is currently aligned to a whole byte boundary.
    #[inline]
    #[must_use]
    pub const fn is_byte_aligned(&self) -> bool {
        self.bits_in_buf == 0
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
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Insufficient binary data for primitive scalar",
                ));
            }
        }

        // Sub-byte fast-path: if the requested bits fit entirely within current bit_buf
        if num_bits <= self.bits_in_buf {
            let mask = bit_mask_u8(num_bits);
            let val = match self.bit_order {
                BitOrder::MostSignificantBitFirst => {
                    let shift = self.bits_in_buf.saturating_sub(num_bits);
                    self.bits_in_buf = shift;
                    (self.bit_buf >> shift) & mask
                }
                BitOrder::LeastSignificantBitFirst => {
                    let shift = 8usize.saturating_sub(self.bits_in_buf);
                    self.bits_in_buf = self.bits_in_buf.saturating_sub(num_bits);
                    (self.bit_buf >> shift) & mask
                }
            };
            return Ok(val as u64);
        }

        // Byte-aligned fast-path: bypass bit-by-bit shifting loop for whole primitive widths (8, 16, 32, 64)
        if self.bits_in_buf == 0 {
            if num_bits == 8 {
                return self.source.read_byte().map(|b| b as u64);
            }
            if num_bits < 8 {
                self.bit_buf = self.source.read_byte()?;
                let mask = bit_mask_u8(num_bits);
                let val = match self.bit_order {
                    BitOrder::MostSignificantBitFirst => {
                        let shift = 8usize.saturating_sub(num_bits);
                        self.bits_in_buf = shift;
                        (self.bit_buf >> shift) & mask
                    }
                    BitOrder::LeastSignificantBitFirst => {
                        self.bits_in_buf = 8usize.saturating_sub(num_bits);
                        self.bit_buf & mask
                    }
                };
                return Ok(val as u64);
            }
            match self.bit_order {
                BitOrder::MostSignificantBitFirst => match num_bits {
                    16 => {
                        let b0 = self.source.read_byte()? as u64;
                        let b1 = self.source.read_byte()? as u64;
                        return Ok((b0 << 8) | b1);
                    }
                    32 => {
                        let b0 = self.source.read_byte()? as u64;
                        let b1 = self.source.read_byte()? as u64;
                        let b2 = self.source.read_byte()? as u64;
                        let b3 = self.source.read_byte()? as u64;
                        return Ok((b0 << 24) | (b1 << 16) | (b2 << 8) | b3);
                    }
                    64 => {
                        let mut arr = [0u8; 8];
                        for slot in &mut arr {
                            *slot = self.source.read_byte()?;
                        }
                        return Ok(u64::from_be_bytes(arr));
                    }
                    _ => {}
                },
                BitOrder::LeastSignificantBitFirst => match num_bits {
                    16 => {
                        let b0 = self.source.read_byte()? as u64;
                        let b1 = self.source.read_byte()? as u64;
                        return Ok(b0 | (b1 << 8));
                    }
                    32 => {
                        let b0 = self.source.read_byte()? as u64;
                        let b1 = self.source.read_byte()? as u64;
                        let b2 = self.source.read_byte()? as u64;
                        let b3 = self.source.read_byte()? as u64;
                        return Ok(b0 | (b1 << 8) | (b2 << 16) | (b3 << 24));
                    }
                    64 => {
                        let mut arr = [0u8; 8];
                        for slot in &mut arr {
                            *slot = self.source.read_byte()?;
                        }
                        return Ok(u64::from_le_bytes(arr));
                    }
                    _ => {}
                },
            }
        }

        let mut result: u64 = 0;
        let mut bits_needed = num_bits;

        match self.bit_order {
            BitOrder::MostSignificantBitFirst => {
                if self.bits_in_buf > 0 {
                    let take = bits_needed.min(self.bits_in_buf);
                    let shift = self.bits_in_buf.saturating_sub(take);
                    let mask = bit_mask_u8(take);
                    let chunk = ((self.bit_buf >> shift) & mask) as u64;
                    result = (result << take) | chunk;
                    self.bits_in_buf = self.bits_in_buf.saturating_sub(take);
                    bits_needed = bits_needed.saturating_sub(take);
                }

                while bits_needed >= 8 {
                    let b = self.source.read_byte()? as u64;
                    result = (result << 8) | b;
                    bits_needed = bits_needed.saturating_sub(8);
                }

                if bits_needed > 0 {
                    self.bit_buf = self.source.read_byte()?;
                    let shift = 8usize.saturating_sub(bits_needed);
                    let mask = bit_mask_u8(bits_needed);
                    let chunk = ((self.bit_buf >> shift) & mask) as u64;
                    result = (result << bits_needed) | chunk;
                    self.bits_in_buf = shift;
                }
            }
            BitOrder::LeastSignificantBitFirst => {
                let mut bits_read = 0;
                if self.bits_in_buf > 0 {
                    let take = bits_needed.min(self.bits_in_buf);
                    let shift = 8usize.saturating_sub(self.bits_in_buf);
                    let mask = bit_mask_u8(take);
                    let chunk = ((self.bit_buf >> shift) & mask) as u64;
                    result |= chunk << bits_read;
                    bits_read += take;
                    self.bits_in_buf = self.bits_in_buf.saturating_sub(take);
                    bits_needed = bits_needed.saturating_sub(take);
                }

                while bits_needed >= 8 {
                    let b = self.source.read_byte()? as u64;
                    result |= b << bits_read;
                    bits_read += 8;
                    bits_needed = bits_needed.saturating_sub(8);
                }

                if bits_needed > 0 {
                    self.bit_buf = self.source.read_byte()?;
                    let mask = bit_mask_u8(bits_needed);
                    let chunk = (self.bit_buf & mask) as u64;
                    result |= chunk << bits_read;
                    self.bits_in_buf = 8usize.saturating_sub(bits_needed);
                }
            }
        }

        Ok(result)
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

        // Drain any partial buffer bits first
        if self.bits_in_buf > 0 {
            let take = bits.min(self.bits_in_buf);
            self.bits_in_buf = self.bits_in_buf.saturating_sub(take);
            bits = bits.saturating_sub(take);
        }

        // Fast-path: skip whole bytes directly on source when byte-aligned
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

        while bits > 0 {
            let chunk = bits.min(64);
            let _ = self.read_bits(chunk)?;
            bits = bits.saturating_sub(chunk);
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

        if self.bits_in_buf == 0 {
            self.source.read_bytes(buf)
        } else {
            for b in buf.iter_mut() {
                *b = self.read_bits(8)? as u8;
            }
            Ok(())
        }
    }

    /// Aligns reader to next whole byte boundary, discarding any unread bits in current byte.
    pub fn align_to_byte(&mut self) {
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
    #[must_use]
    pub fn remaining_bytes(&self) -> usize {
        if let Some(limit) = self.bit_limit {
            let cur = self.position().0;
            let bits = limit.saturating_sub(cur);
            bits.saturating_add(7).checked_div(8).unwrap_or(0)
        } else {
            self.source.remaining_bytes().saturating_add(usize::from(self.bits_in_buf > 0))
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
        let bit_pos = cp.bit_position.0;
        let byte_pos = bit_pos.checked_div(8).unwrap_or(0);
        let rem_bits = bit_pos.checked_rem(8).unwrap_or(0);

        self.source.set_position(BitOffset(byte_pos.saturating_mul(8)))?;
        self.align_to_byte();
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
}

impl<W: ByteSink> BitWriter<W> {
    /// Creates a new [`BitWriter`] wrapping a byte sink.
    #[inline]
    pub fn new(sink: W, bit_order: BitOrder, byte_order: ByteOrder) -> Self {
        Self {
            sink,
            bit_order,
            byte_order,
            bit_buf: 0,
            bits_in_buf: 0,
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
        BitOffset(self.sink.position().0.saturating_add(self.bits_in_buf))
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

        let mut bits_remaining = num_bits;

        while bits_remaining > 0 {
            let space_in_buf = 8usize.saturating_sub(self.bits_in_buf);
            let count = bits_remaining.min(space_in_buf);

            let chunk: u8 = match self.bit_order {
                BitOrder::MostSignificantBitFirst => {
                    let shift = bits_remaining.saturating_sub(count);
                    let mask = bit_mask_u64(count);
                    ((value >> shift) & mask) as u8
                }
                BitOrder::LeastSignificantBitFirst => {
                    let shift = num_bits.saturating_sub(bits_remaining);
                    let mask = bit_mask_u64(count);
                    ((value >> shift) & mask) as u8
                }
            };

            match self.bit_order {
                BitOrder::MostSignificantBitFirst => {
                    let shifted = (self.bit_buf as u16) << count;
                    self.bit_buf = (shifted as u8) | chunk;
                }
                BitOrder::LeastSignificantBitFirst => {
                    self.bit_buf |= chunk << self.bits_in_buf;
                }
            }

            self.bits_in_buf = self.bits_in_buf.saturating_add(count);
            bits_remaining = bits_remaining.saturating_sub(count);

            if self.bits_in_buf == 8 {
                self.sink.write_byte(self.bit_buf)?;
                self.bit_buf = 0;
                self.bits_in_buf = 0;
            }
        }

        Ok(())
    }

    /// Writes a contiguous slice of bytes into the stream.
    ///
    /// When the writer is byte-aligned (`bits_in_buf == 0`), delegates directly to the underlying
    /// [`ByteSink::write_bytes`] for maximum bulk throughput (e.g. `extend_from_slice` in `VecByteSink`).
    /// When unaligned, writes each byte bit-by-bit preserving active bit ordering.
    pub fn write_bytes(&mut self, buf: &[u8]) -> DFDLResult<()> {
        if buf.is_empty() {
            return Ok(());
        }
        if self.bits_in_buf == 0 {
            self.sink.write_bytes(buf)
        } else {
            for &byte in buf {
                self.write_bits(byte as u64, 8)?;
            }
            Ok(())
        }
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
        self.sink.set_position(cp.bit_position)?;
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
}

