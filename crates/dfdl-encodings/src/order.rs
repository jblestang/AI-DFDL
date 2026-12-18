//! Byte-order and bit-order descriptors for encoding resolution.

/// Byte ordering used to resolve unsignaled UTF-16/UTF-32/UCS-2/UCS-4 encodings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EncodingByteOrder {
    /// Most-significant byte first (`bigEndian`).
    BigEndian,
    /// Least-significant byte first (`littleEndian`).
    LittleEndian,
}

/// Inherent bit-significance order within bytes required by bit-qualified sub-byte encodings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EncodingBitOrder {
    /// Most-significant bit first (`mostSignificantBitFirst`).
    MostSignificantBitFirst,
    /// Least-significant bit first (`leastSignificantBitFirst`).
    LeastSignificantBitFirst,
}

