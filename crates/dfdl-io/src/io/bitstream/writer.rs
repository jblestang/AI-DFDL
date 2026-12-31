//! Bit-addressed `BitWriter` stream adapter over any [`ByteSink`].

use super::bit_mask_u64;
use crate::io::traits::{BitOrder, ByteOrder, ByteSink, Checkpoint};
use dfdl_types::error::{DFDLError, DFDLResult};
use dfdl_types::BitOffset;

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
        Checkpoint::for_writer(
            self.position(),
            self.bit_order,
            self.bit_buf,
            self.bits_in_buf.min(7) as u8,
        )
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

