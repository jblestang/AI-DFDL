//! Byte and Bit I/O traits, ByteOrder, BitOrder, and Checkpoint primitives.
//!
//! Aligned with DFDL 1.0 §9.2 Data Syntax Grammar.
//!
//! Normative reference: [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108), [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139), [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140), [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144).

use crate::error::DFDLResult;
use crate::types::BitOffset;

/// Byte ordering specification for multi-byte values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ByteOrder {
    /// Big-Endian (Most Significant Byte First).
    #[default]
    BigEndian,
    /// Little-Endian (Least Significant Byte First).
    LittleEndian,
}

impl ByteOrder {
    /// Returns the canonical normative DFDL string value for this byte order.
    #[inline]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BigEndian => "bigEndian",
            Self::LittleEndian => "littleEndian",
        }
    }
}

/// Bit ordering specification for bit-addressed operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BitOrder {
    /// Most Significant Bit First (Bit 7 is bit offset 0 in a byte).
    #[default]
    MostSignificantBitFirst,
    /// Least Significant Bit First (Bit 0 is bit offset 0 in a byte).
    LeastSignificantBitFirst,
}

impl BitOrder {
    /// Returns the canonical normative DFDL string value for this bit order.
    #[inline]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MostSignificantBitFirst => "mostSignificantBitFirst",
            Self::LeastSignificantBitFirst => "leastSignificantBitFirst",
        }
    }
}

/// Checkpoint marker for input and output state transactions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Checkpoint {
    /// Bit position at checkpoint.
    pub bit_position: BitOffset,
    /// Active bit ordering (`MostSignificantBitFirst` vs `LeastSignificantBitFirst`) at checkpoint.
    pub bit_order: BitOrder,
    /// Partial byte accumulator buffered in a `BitWriter` at checkpoint time.
    pub writer_bit_buf: u8,
    /// Number of buffered bits (`0..8`) in `writer_bit_buf` at checkpoint time.
    pub writer_bits_in_buf: u8,
}

/// Abstract trait for byte-oriented data sources.
pub trait ByteSource {
    /// Reads a single byte from the source.
    fn read_byte(&mut self) -> DFDLResult<u8>;

    /// Reads up to `buf.len()` bytes into `buf`.
    fn read_bytes(&mut self, buf: &mut [u8]) -> DFDLResult<()>;

    /// Returns the current bit position of the source.
    fn position(&self) -> BitOffset;

    /// Sets the current bit position of the source.
    fn set_position(&mut self, pos: BitOffset) -> DFDLResult<()>;

    /// Returns the remaining available bytes in the source if known.
    fn remaining_bytes(&self) -> usize;

    /// Peeks up to `max_bytes` without advancing the position, if supported by the source.
    fn peek_slice(&self, max_bytes: usize) -> Option<&[u8]> {
        let _ = max_bytes;
        None
    }

    /// Peeks up to `max_bytes` starting at an absolute `byte_offset`, if supported by the source.
    fn peek_slice_at(&self, byte_offset: usize, max_bytes: usize) -> Option<&[u8]> {
        let _ = (byte_offset, max_bytes);
        None
    }
}

impl<T: ByteSource + ?Sized> ByteSource for &mut T {
    #[inline]
    fn read_byte(&mut self) -> DFDLResult<u8> {
        (**self).read_byte()
    }

    #[inline]
    fn read_bytes(&mut self, buf: &mut [u8]) -> DFDLResult<()> {
        (**self).read_bytes(buf)
    }

    #[inline]
    fn position(&self) -> BitOffset {
        (**self).position()
    }

    #[inline]
    fn set_position(&mut self, pos: BitOffset) -> DFDLResult<()> {
        (**self).set_position(pos)
    }

    #[inline]
    fn remaining_bytes(&self) -> usize {
        (**self).remaining_bytes()
    }

    #[inline]
    fn peek_slice(&self, max_bytes: usize) -> Option<&[u8]> {
        (**self).peek_slice(max_bytes)
    }

    #[inline]
    fn peek_slice_at(&self, byte_offset: usize, max_bytes: usize) -> Option<&[u8]> {
        (**self).peek_slice_at(byte_offset, max_bytes)
    }
}

/// Abstract trait for byte-oriented data sinks.
pub trait ByteSink {
    /// Writes a single byte to the sink.
    fn write_byte(&mut self, byte: u8) -> DFDLResult<()>;

    /// Writes a slice of bytes to the sink.
    fn write_bytes(&mut self, buf: &[u8]) -> DFDLResult<()>;

    /// Returns the current bit position written to the sink.
    fn position(&self) -> BitOffset;

    /// Truncates or rolls back the sink to a previous position.
    fn set_position(&mut self, pos: BitOffset) -> DFDLResult<()>;
}

impl<T: ByteSink + ?Sized> ByteSink for &mut T {
    #[inline]
    fn write_byte(&mut self, byte: u8) -> DFDLResult<()> {
        (**self).write_byte(byte)
    }

    #[inline]
    fn write_bytes(&mut self, buf: &[u8]) -> DFDLResult<()> {
        (**self).write_bytes(buf)
    }

    #[inline]
    fn position(&self) -> BitOffset {
        (**self).position()
    }

    #[inline]
    fn set_position(&mut self, pos: BitOffset) -> DFDLResult<()> {
        (**self).set_position(pos)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn test_enum_defaults() {
        assert_eq!(ByteOrder::default(), ByteOrder::BigEndian);
        assert_eq!(BitOrder::default(), BitOrder::MostSignificantBitFirst);
    }
}
