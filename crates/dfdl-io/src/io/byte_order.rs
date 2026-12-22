//! Arbitrary-width integer byte-order reordering helpers (§13.7.1.4).
//!
//! Provides symmetric parse and unparse byte-swapping primitives for binary
//! integers whose explicit bit widths (`1..=64` bits) may or may not align to
//! whole-byte multiples.
//!
//! # Key Invariants
//! - Big-endian integers (`ByteOrder::BigEndian`), single-byte or sub-byte
//!   widths (`bits <= 8`), and out-of-range widths (`bits > 64`) are returned
//!   unmodified.
//! - When `bits` is not a multiple of 8 under `ByteOrder::LittleEndian`, only
//!   the whole bytes are reversed while the trailing partial bits remain in the
//!   least-significant wire position during unparsing and most-significant
//!   assembled position during parsing.
//!
//! # Normative References
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Byte Order)
//! - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (Binary Number Properties)

/// Reorders integer bytes between wire order and host value order according to DFDL `ByteOrder`.
///
/// Under DFDL v1.0 §13.7.1.4, when `dfdl:byteOrder` is `'littleEndian'`, the least-significant byte
/// is stored first on the wire, followed by bytes of increasing significance. When integers have
/// explicit lengths (such as 16-bit, 24-bit, 48-bit), byte reversal must operate strictly over
/// the integer's effective byte width (`bits / 8`), preserving sign extension and magnitude.
///
/// # Arguments
/// * `val` - Unsigned 64-bit integer word containing the raw wire-ordered value bits in its
///   low `bits` positions (0-based LSB).
/// * `bits` - Bit width of the integer representation (`1..=64`; values `<= 8` or `> 64` are no-ops).
/// * `byte_order` - The DFDL byte order (`BigEndian` or `LittleEndian`).
///
/// # Returns
/// The integer with byte ordering adjusted into host-significance order for the specified width.
///
/// # Normative References
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
///
/// # Examples
/// ```text
/// use dfdl_core::io::{order_integer_bytes, ByteOrder};
///
/// // 16-bit integer byte reversal
/// assert_eq!(order_integer_bytes(0x1234, 16, ByteOrder::LittleEndian), 0x3412);
/// // 24-bit integer byte reversal
/// assert_eq!(order_integer_bytes(0x123456, 24, ByteOrder::LittleEndian), 0x563412);
/// // Big-endian leaves value unchanged
/// assert_eq!(order_integer_bytes(0x123456, 24, ByteOrder::BigEndian), 0x123456);
/// ```
#[inline]
pub fn order_integer_bytes(val: u64, bits: usize, byte_order: crate::io::ByteOrder) -> u64 {
    // Big-endian, sub-byte/single-byte values (<= 8 bits), and widths > 64 need no swapping.
    if byte_order == crate::io::ByteOrder::BigEndian || bits <= 8 || bits > 64 {
        return val;
    }
    // Split the bit width into complete 8-bit octets and any trailing sub-byte remainder.
    let full_bytes = bits / 8;
    let rem = bits % 8;
    // Helper closure reversing `n_bytes` octets stored in the low `n_bytes * 8` bits of `v`.
    let swap_bytes = |v: u64, n_bytes: usize| -> u64 {
        let mut result = 0u64;
        for i in 0..n_bytes {
            // Read from most-significant wire byte `n_bytes - 1 - i` into host byte `i`.
            let shift = (n_bytes.saturating_sub(1).saturating_sub(i)).saturating_mul(8);
            let byte = (v >> shift) & 0xFF;
            let dest_shift = i.saturating_mul(8);
            result |= byte << dest_shift;
        }
        result
    };
    // Exact byte-multiple widths only require swapping the `full_bytes` octets.
    if rem == 0 {
        return swap_bytes(val, full_bytes);
    }
    // For non-byte-multiple little-endian reads, the low `rem` bits hold the highest-significance
    // partial octet, while the upper `full_bytes` bytes are byte-reversed into the lower bits.
    let mask = 1u64.checked_shl(rem as u32).unwrap_or(0).saturating_sub(1);
    let partial = val & mask;
    let full_val = val >> rem;
    let reversed_full = swap_bytes(full_val, full_bytes);
    (partial << full_bytes.saturating_mul(8)) | reversed_full
}

/// Reorders integer bytes during unparsing from host value order to DFDL wire order
/// (exact inverse of `order_integer_bytes`).
///
/// Splits the host-ordered integer into its `full_bytes` lower octets and any upper `rem`
/// partial bits when `bits % 8 != 0`, reverses only the whole bytes into wire order, and
/// places the partial bits back into the trailing low-bit position expected on the wire.
///
/// # Arguments
/// * `val` - Unsigned 64-bit integer word in host value order, masked/sized to `bits` width.
/// * `bits` - Bit width of the integer representation (`1..=64`; values `<= 8` or `> 64` are no-ops).
/// * `byte_order` - The DFDL byte order (`BigEndian` or `LittleEndian`).
///
/// # Returns
/// The integer with byte ordering adjusted for DFDL wire emission.
///
/// # Normative References
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
#[inline]
pub fn order_integer_bytes_unparse(val: u64, bits: usize, byte_order: crate::io::ByteOrder) -> u64 {
    // Big-endian, single/sub-byte widths (<= 8 bits), and widths > 64 require no reordering.
    if byte_order == crate::io::ByteOrder::BigEndian || bits <= 8 || bits > 64 {
        return val;
    }
    let full_bytes = bits / 8;
    let rem = bits % 8;
    // Byte-multiple swaps are involutive, so unparsing matches `order_integer_bytes`.
    if rem == 0 {
        return order_integer_bytes(val, bits, byte_order);
    }
    // Extract the upper `rem` partial bits above `full_bits` and the lower `full_bits` octets.
    let full_bits = full_bytes.saturating_mul(8);
    let partial_mask = 1u64.checked_shl(rem as u32).unwrap_or(0).saturating_sub(1);
    let partial = (val >> full_bits) & partial_mask;
    let full_mask = 1u64
        .checked_shl(full_bits as u32)
        .unwrap_or(0)
        .saturating_sub(1);
    // Reverse only the full bytes, then shift above the trailing `rem` partial wire bits.
    let reversed_full = order_integer_bytes(val & full_mask, full_bits, byte_order);
    (reversed_full << rem) | partial
}

