//! Arbitrary-width integer byte-order reordering helpers (§13.7.1.4).
//!
//! Normative reference: [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139), [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169).

/// Reorders integer bytes between machine representation and wire format according to DFDL `ByteOrder`.
///
/// Under DFDL v1.0 §13.7.1.4, when `dfdl:byteOrder` is `'littleEndian'`, the least-significant byte
/// is stored first on the wire, followed by bytes of increasing significance. When integers have
/// explicit lengths (such as 16-bit, 24-bit, 48-bit), byte reversal must operate strictly over
/// the integer's effective byte width (`bits / 8`), preserving sign extension and magnitude.
///
/// # Arguments
/// * `val` - Unsigned 64-bit integer word containing the value bits.
/// * `bits` - Bit width of the integer representation (1 to 64).
/// * `byte_order` - The DFDL byte order (`BigEndian` or `LittleEndian`).
///
/// # Returns
/// The integer with byte ordering adjusted for the specified byte width.
///
/// # Examples
/// ```rust
/// use dfdl_core::io::ByteOrder;
/// use dfdl_core::util::order_integer_bytes;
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
    if byte_order == crate::io::ByteOrder::BigEndian || bits <= 8 || bits > 64 {
        return val;
    }
    let full_bytes = bits / 8;
    let rem = bits % 8;
    let swap_bytes = |v: u64, n_bytes: usize| -> u64 {
        let mut result = 0u64;
        for i in 0..n_bytes {
            let shift = (n_bytes.saturating_sub(1).saturating_sub(i)).saturating_mul(8);
            let byte = (v >> shift) & 0xFF;
            let dest_shift = i.saturating_mul(8);
            result |= byte << dest_shift;
        }
        result
    };
    if rem == 0 {
        return swap_bytes(val, full_bytes);
    }
    let mask = 1u64.checked_shl(rem as u32).unwrap_or(0).saturating_sub(1);
    let partial = val & mask;
    let full_val = val >> rem;
    let reversed_full = swap_bytes(full_val, full_bytes);
    (partial << full_bytes.saturating_mul(8)) | reversed_full
}

/// Reorders integer bytes during unparsing from host value order to DFDL wire order
/// (exact inverse of [`order_integer_bytes`]).
#[inline]
pub fn order_integer_bytes_unparse(val: u64, bits: usize, byte_order: crate::io::ByteOrder) -> u64 {
    if byte_order == crate::io::ByteOrder::BigEndian || bits <= 8 || bits > 64 {
        return val;
    }
    let full_bytes = bits / 8;
    let rem = bits % 8;
    if rem == 0 {
        return order_integer_bytes(val, bits, byte_order);
    }
    let full_bits = full_bytes.saturating_mul(8);
    let partial_mask = 1u64.checked_shl(rem as u32).unwrap_or(0).saturating_sub(1);
    let partial = (val >> full_bits) & partial_mask;
    let full_mask = 1u64
        .checked_shl(full_bits as u32)
        .unwrap_or(0)
        .saturating_sub(1);
    let reversed_full = order_integer_bytes(val & full_mask, full_bits, byte_order);
    (reversed_full << rem) | partial
}

