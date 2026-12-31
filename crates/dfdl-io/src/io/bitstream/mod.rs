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

pub mod reader;
pub mod writer;

pub use reader::BitReader;
pub use writer::BitWriter;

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
pub(super) const fn bit_mask_u64(n: usize) -> u64 {
    // Saturate at 64 bits to avoid undefined/panicking `1u64 << 64` shift overflow.
    if n >= 64 {
        u64::MAX
    } else {
        (1u64 << n).saturating_sub(1)
    }
}


/// Unit tests for `BitReader`, `BitWriter`, bit-order semantics, alignment, limits, and rollback.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::io::traits::{BitOrder, ByteOrder, ByteSource};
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
        let inner_sink = writer.into_sink();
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
