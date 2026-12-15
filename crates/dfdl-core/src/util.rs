//! Panic-free utilities: checked arithmetic, checked slicing, and fallible collection operations.
//!
//! Enforces Section B panic-free contract provisions.
//!
//! Normative reference: [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234), [DFDL 1.0 §3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570048).

extern crate alloc;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};

/// Safely attempts to index a slice without panicking.
///
/// # Examples
/// ```rust
/// use dfdl_core::util::get_checked;
/// let data = [10, 20, 30];
/// assert_eq!(get_checked(&data, 1), Ok(&20));
/// assert!(get_checked(&data, 5).is_err());
/// ```
#[inline]
pub fn get_checked<T>(slice: &[T], index: usize) -> DFDLResult<&T> {
    slice.get(index).ok_or_else(|| {
        DFDLError::new(
            DFDLErrorKind::Parse,
            "Index out of bounds in safe slice lookup",
        )
    })
}

/// Safely attempts to slice a range without panicking.
///
/// # Examples
/// ```rust
/// use dfdl_core::util::get_slice_checked;
/// let data = [1, 2, 3, 4, 5];
/// assert_eq!(get_slice_checked(&data, 1, 3), Ok(&[2, 3, 4][..]));
/// assert!(get_slice_checked(&data, 3, 10).is_err());
/// ```
#[inline]
pub fn get_slice_checked<T>(slice: &[T], start: usize, len: usize) -> DFDLResult<&[T]> {
    let end = start.checked_add(len).ok_or_else(|| {
        DFDLError::new(
            DFDLErrorKind::ImplementationLimit,
            "Integer overflow calculating slice range",
        )
    })?;

    slice.get(start..end).ok_or_else(|| {
        DFDLError::new(
            DFDLErrorKind::Parse,
            "Requested slice range exceeds buffer length",
        )
    })
}

/// Pushes an item into a `Vec` using fallible `try_reserve`.
///
/// Returns `DFDLErrorKind::ImplementationLimit` on allocation failure.
#[inline]
pub fn try_push<T>(vec: &mut Vec<T>, item: T) -> DFDLResult<()> {
    vec.try_reserve(1).map_err(|_| {
        DFDLError::new(
            DFDLErrorKind::ImplementationLimit,
            "Allocation failure pushing element into vector",
        )
    })?;
    vec.push(item);
    Ok(())
}

/// Extends a `Vec` from a slice using fallible `try_reserve`.
#[inline]
pub fn try_extend_from_slice<T: Clone>(vec: &mut Vec<T>, items: &[T]) -> DFDLResult<()> {
    vec.try_reserve(items.len()).map_err(|_| {
        DFDLError::new(
            DFDLErrorKind::ImplementationLimit,
            "Allocation failure extending vector from slice",
        )
    })?;
    vec.extend_from_slice(items);
    Ok(())
}

/// Checked integer addition helper returning a typed `DFDLError` on overflow.
#[inline]
pub const fn checked_add_usize(a: usize, b: usize) -> DFDLResult<usize> {
    match a.checked_add(b) {
        Some(val) => Ok(val),
        None => Err(DFDLError::new_static(
            DFDLErrorKind::Parse,
            "Integer overflow in addition",
        )),
    }
}

/// Checked integer multiplication helper returning a typed `DFDLError` on overflow.
#[inline]
pub const fn checked_mul_usize(a: usize, b: usize) -> DFDLResult<usize> {
    match a.checked_mul(b) {
        Some(val) => Ok(val),
        None => Err(DFDLError::new_static(
            DFDLErrorKind::Parse,
            "Integer overflow in multiplication",
        )),
    }
}

/// Checked integer division helper protecting against zero division and overflow.
#[inline]
pub const fn checked_div_usize(a: usize, b: usize) -> DFDLResult<usize> {
    match a.checked_div(b) {
        Some(val) => Ok(val),
        None => Err(DFDLError::new_static(
            DFDLErrorKind::Parse,
            "Division by zero in integer arithmetic",
        )),
    }
}


pub use crate::codec::decimal::scale_decimal_string_exact;
pub(crate) use crate::codec::decimal::{
    cmp_decimal_str_arbitrary, parse_non_neg_integral_decimal,
};
pub use crate::codec::ibm390::{
    decode_ibm390_f32, decode_ibm390_f64, encode_ibm390_f32, encode_ibm390_f64,
};
pub use crate::codec::packed::{
    decode_ibm4690_packed, decode_ibm4690_packed_str, decode_packed_decimal,
    decode_packed_decimal_checked, decode_packed_decimal_with_signs, encode_bcd,
    encode_bcd_digits, encode_ibm4690_packed, encode_ibm4690_packed_digits,
    encode_packed_decimal, encode_packed_decimal_with_signs, parse_packed_sign_codes,
    validate_packed_sign_nibble,
};
pub use crate::infoset::pua::{remap_pua_to_raw_chars, remap_raw_chars_to_pua};
pub(crate) use crate::infoset::value::{
    effective_binary_signed, effective_virtual_point, is_binary_number_type,
};
pub use crate::io::byte_order::{order_integer_bytes, order_integer_bytes_unparse};

/// Formats an unsigned 64-bit integer into a stack buffer without heap allocation.
#[inline]
pub fn format_u64_stack(mut val: u64, buf: &mut [u8; 40]) -> &str {
    if val == 0 {
        return "0";
    }
    let mut idx = buf.len();
    while val > 0 {
        idx = idx.saturating_sub(1);
        if let Some(slot) = buf.get_mut(idx) {
            *slot = b'0'.saturating_add((val.checked_rem(10).unwrap_or(0)) as u8);
        }
        val = val.checked_div(10).unwrap_or(0);
    }
    core::str::from_utf8(buf.get(idx..).unwrap_or(&[])).unwrap_or("")
}

/// Formats a signed 64-bit integer into a stack buffer without heap allocation.
#[inline]
pub fn format_i64_stack(val: i64, buf: &mut [u8; 40]) -> &str {
    if val >= 0 {
        format_u64_stack(val as u64, buf)
    } else {
        let uval = val.unsigned_abs();
        let mut idx = buf.len();
        let mut rem = uval;
        while rem > 0 {
            idx = idx.saturating_sub(1);
            if let Some(slot) = buf.get_mut(idx) {
                *slot = b'0'.saturating_add((rem.checked_rem(10).unwrap_or(0)) as u8);
            }
            rem = rem.checked_div(10).unwrap_or(0);
        }
        idx = idx.saturating_sub(1);
        if let Some(slot) = buf.get_mut(idx) {
            *slot = b'-';
        }
        core::str::from_utf8(buf.get(idx..).unwrap_or(&[])).unwrap_or("")
    }
}


#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn test_format_stack_integers() {
        let mut buf = [0u8; 40];
        assert_eq!(format_u64_stack(0, &mut buf), "0");
        assert_eq!(format_u64_stack(7, &mut buf), "7");
        assert_eq!(format_u64_stack(42, &mut buf), "42");
        assert_eq!(format_u64_stack(1234567890, &mut buf), "1234567890");
        assert_eq!(format_u64_stack(u64::MAX, &mut buf), "18446744073709551615");

        assert_eq!(format_i64_stack(0, &mut buf), "0");
        assert_eq!(format_i64_stack(123, &mut buf), "123");
        assert_eq!(format_i64_stack(-1, &mut buf), "-1");
        assert_eq!(format_i64_stack(-42, &mut buf), "-42");
        assert_eq!(format_i64_stack(i64::MIN, &mut buf), "-9223372036854775808");
        assert_eq!(format_i64_stack(i64::MAX, &mut buf), "9223372036854775807");
    }

    #[test]
    fn test_checked_indexing_and_slicing() {
        let arr = [10, 20, 30, 40, 50];
        assert_eq!(get_checked(&arr, 2), Ok(&30));
        assert!(get_checked(&arr, 10).is_err());

        assert_eq!(get_slice_checked(&arr, 1, 3), Ok(&[20, 30, 40][..]));
        assert!(get_slice_checked(&arr, 3, 5).is_err());
    }

    #[test]
    fn test_fallible_vec_push() {
        let mut v = Vec::new();
        try_push(&mut v, 100).unwrap();
        try_push(&mut v, 200).unwrap();
        assert_eq!(v, [100, 200]);
    }

    #[test]
    fn test_checked_arithmetic_helpers() {
        assert_eq!(checked_add_usize(10, 20), Ok(30));
        assert!(checked_add_usize(usize::MAX, 1).is_err());

        assert_eq!(checked_div_usize(20, 4), Ok(5));
        assert!(checked_div_usize(20, 0).is_err());
    }

    #[test]
    fn test_packed_decimal_codecs_roundtrip() {
        // Positive packed decimal: +12345 -> [0x12, 0x34, 0x5C]
        let pos_encoded = encode_packed_decimal(12345);
        assert_eq!(pos_encoded, vec![0x12, 0x34, 0x5C]);
        let pos_decoded = decode_packed_decimal(&pos_encoded).unwrap();
        assert_eq!(pos_decoded, 12345);

        // Negative packed decimal: -12345 -> [0x12, 0x34, 0x5D]
        let neg_encoded = encode_packed_decimal(-12345);
        assert_eq!(neg_encoded, vec![0x12, 0x34, 0x5D]);
        let neg_decoded = decode_packed_decimal(&neg_encoded).unwrap();
        assert_eq!(neg_decoded, -12345);

        // Zero packed decimal: 0 -> [0x0C]
        let zero_encoded = encode_packed_decimal(0);
        assert_eq!(zero_encoded, vec![0x0C]);
        assert_eq!(decode_packed_decimal(&zero_encoded).unwrap(), 0);

        // Even number of digits (e.g. 1234): padded with leading zero -> [0x01, 0x23, 0x4C]
        let even_encoded = encode_packed_decimal(1234);
        assert_eq!(even_encoded, vec![0x01, 0x23, 0x4C]);
        assert_eq!(decode_packed_decimal(&even_encoded).unwrap(), 1234);

        // Unsigned alternative sign nibble 0x0F
        assert_eq!(decode_packed_decimal(&[0x12, 0x34, 0x5F]).unwrap(), 12345);

        // Negative alternative sign nibble 0x0B
        assert_eq!(decode_packed_decimal(&[0x12, 0x34, 0x5B]).unwrap(), -12345);

        // Invalid BCD digit in data byte (0x1A) returns error
        assert!(decode_packed_decimal(&[0x1A, 0x34, 0x5C]).is_err());
    }

    #[test]
    fn test_ibm4690_packed_codecs_roundtrip() {
        // Negative IBM 4690 packed decimal: D123 -> -123
        let neg_bytes = [0xD1, 0x23];
        assert_eq!(decode_ibm4690_packed(&neg_bytes).unwrap(), -123);

        // Positive even-digit: 1234 -> 1234
        let pos_even = [0x12, 0x34];
        assert_eq!(decode_ibm4690_packed(&pos_even).unwrap(), 1234);

        // Positive odd-digit with 0xF padding: F123 -> 123
        let pos_odd = [0xF1, 0x23];
        assert_eq!(decode_ibm4690_packed(&pos_odd).unwrap(), 123);

        // Roundtrip encoding
        let enc_neg = encode_ibm4690_packed(-123);
        assert_eq!(decode_ibm4690_packed(&enc_neg).unwrap(), -123);
        let enc_pos = encode_ibm4690_packed(1234);
        assert_eq!(decode_ibm4690_packed(&enc_pos).unwrap(), 1234);
    }

    #[test]
    fn test_encode_bcd() {
        // Single digit (odd count) -> prepends leading 0 -> [0x03]
        assert_eq!(encode_bcd(3, None).unwrap(), vec![0x03]);
        // 3 digits (odd count) -> prepends leading 0 -> [0x01, 0x23]
        assert_eq!(encode_bcd(123, None).unwrap(), vec![0x01, 0x23]);
        // 2 digits (even count) -> [0x12]
        assert_eq!(encode_bcd(12, None).unwrap(), vec![0x12]);
        // With min_bytes padding: 11 with min_bytes=4 -> [0x00, 0x00, 0x00, 0x11]
        assert_eq!(
            encode_bcd(11, Some(4)).unwrap(),
            vec![0x00, 0x00, 0x00, 0x11]
        );
        // Exceeding min_bytes returns error
        assert!(encode_bcd(12345, Some(2)).is_err());
    }

    #[test]
    fn test_decode_packed_decimal_with_custom_signs() {
        // With explicit sign codes "C D F C":
        // 0x12, 0x3C is positive 123
        assert_eq!(
            decode_packed_decimal_with_signs(&[0x12, 0x3C], Some("C D F C")).unwrap(),
            123
        );
        // 0x12, 0x3D is negative -123
        assert_eq!(
            decode_packed_decimal_with_signs(&[0x12, 0x3D], Some("C D F C")).unwrap(),
            -123
        );
        // 0x12, 0x3B with "C D F C" should fail because 'B' is not an allowed sign code
        assert!(decode_packed_decimal_with_signs(&[0x12, 0x3B], Some("C D F C")).is_err());
    }

    /// Verifies standard conforming integer byte reordering across all valid byte widths (1..8)
    /// under both BigEndian and LittleEndian according to DFDL v1.0 §13.7.1.4.
    #[test]
    fn test_order_integer_bytes() {
        use crate::io::ByteOrder;

        // BigEndian should always leave the raw bit pattern intact regardless of bit length
        assert_eq!(order_integer_bytes(0x1234, 16, ByteOrder::BigEndian), 0x1234);
        assert_eq!(order_integer_bytes(0x123456, 24, ByteOrder::BigEndian), 0x123456);

        // Sub-byte or single byte values remain unchanged under LittleEndian
        assert_eq!(order_integer_bytes(0x05, 4, ByteOrder::LittleEndian), 0x05);
        assert_eq!(order_integer_bytes(0x7F, 8, ByteOrder::LittleEndian), 0x7F);

        // 16-bit (2-byte) reversal: 0x1234 -> 0x3412
        assert_eq!(order_integer_bytes(0x1234, 16, ByteOrder::LittleEndian), 0x3412);
        // Round-trip property: applying reversal twice returns original value
        assert_eq!(
            order_integer_bytes(order_integer_bytes(0x1234, 16, ByteOrder::LittleEndian), 16, ByteOrder::LittleEndian),
            0x1234
        );

        // 24-bit (3-byte) reversal: 0x123456 -> 0x563412
        assert_eq!(order_integer_bytes(0x123456, 24, ByteOrder::LittleEndian), 0x563412);

        // 32-bit (4-byte) reversal: 0x12345678 -> 0x78563412
        assert_eq!(order_integer_bytes(0x12345678, 32, ByteOrder::LittleEndian), 0x78563412);

        // 40-bit (5-byte) reversal: 0x123456789A -> 0x9A78563412
        assert_eq!(order_integer_bytes(0x123456789A, 40, ByteOrder::LittleEndian), 0x9A78563412);

        // 48-bit (6-byte) reversal: 0x123456789ABC -> 0xBC9A78563412
        assert_eq!(order_integer_bytes(0x123456789ABC, 48, ByteOrder::LittleEndian), 0xBC9A78563412);

        // 56-bit (7-byte) reversal: 0x123456789ABCDE -> 0xDEBC9A78563412
        assert_eq!(order_integer_bytes(0x123456789ABCDE, 56, ByteOrder::LittleEndian), 0xDEBC9A78563412);

        // 64-bit (8-byte) reversal: 0x123456789ABCDEF0 -> 0xF0DEBC9A78563412
        assert_eq!(order_integer_bytes(0x123456789ABCDEF0, 64, ByteOrder::LittleEndian), 0xF0DEBC9A78563412);

        // Non-byte-multiple LittleEndian MSBF integers and unparse inverse roundtrips
        assert_eq!(order_integer_bytes(0x101, 9, ByteOrder::LittleEndian), 384);
        assert_eq!(order_integer_bytes_unparse(384, 9, ByteOrder::LittleEndian), 0x101);
        assert_eq!(order_integer_bytes(0x201, 10, ByteOrder::LittleEndian), 384);
        assert_eq!(order_integer_bytes_unparse(384, 10, ByteOrder::LittleEndian), 0x201);
    }

    /// Verifies checked arithmetic overflow, try_extend_from_slice, and decimal error branches.
    #[test]
    fn test_util_arithmetic_and_codecs_error_branches() {
        // try_extend_from_slice
        let mut v = Vec::new();
        try_extend_from_slice(&mut v, &[1, 2, 3]).unwrap();
        assert_eq!(v, [1, 2, 3]);

        // checked_mul_usize
        assert_eq!(checked_mul_usize(10, 20), Ok(200));
        assert!(checked_mul_usize(usize::MAX, 2).is_err());

        // decode_packed_decimal_with_signs empty bytes
        assert!(decode_packed_decimal_with_signs(&[], None).is_err());

        // decode_packed_decimal invalid high nibble in data byte
        assert!(decode_packed_decimal(&[0xF1, 0x2C]).is_err());

        // decode_packed_decimal invalid low nibble in data byte
        assert!(decode_packed_decimal(&[0x1F, 0x2C]).is_err());

        // decode_packed_decimal invalid high nibble in sign byte
        assert!(decode_packed_decimal(&[0x12, 0xFC]).is_err());

        // decode_packed_decimal invalid sign nibble
        assert!(decode_packed_decimal(&[0x12, 0x31]).is_err());

        // decode_ibm4690_packed empty bytes
        assert!(decode_ibm4690_packed(&[]).is_err());

        // decode_ibm4690_packed pad 0xF after digits
        assert!(decode_ibm4690_packed(&[0x12, 0xF3]).is_err());

        // decode_ibm4690_packed duplicate sign 0xD
        assert!(decode_ibm4690_packed(&[0xD1, 0xD2]).is_err());

        // decode_ibm4690_packed invalid nibble 0xA
        assert!(decode_ibm4690_packed(&[0x1A, 0x23]).is_err());

        // checked_add_usize
        assert_eq!(checked_add_usize(10, 20), Ok(30));
        assert!(checked_add_usize(usize::MAX, 1).is_err());

        // checked_div_usize
        assert_eq!(checked_div_usize(20, 10), Ok(2));
        assert!(checked_div_usize(20, 0).is_err());

        // encode_bcd length overflow
        assert!(encode_bcd(12345, Some(1)).is_err());

        // decode_packed_decimal_with_signs incomplete sign spec rejected per §13.7.1.2
        assert!(decode_packed_decimal_with_signs(&[0x12, 0x3C], Some("C D")).is_err());

        // decode_packed_decimal_with_signs invalid custom sign
        assert!(decode_packed_decimal_with_signs(&[0x12, 0x3E], Some("C D F C")).is_err());

        // decode_packed_decimal alternative sign codes (0x0B negative, 0x0A and 0x0E positive)
        assert_eq!(decode_packed_decimal(&[0x12, 0x3B]), Ok(-123));
        assert_eq!(decode_packed_decimal(&[0x12, 0x3A]), Ok(123));
        assert_eq!(decode_packed_decimal(&[0x12, 0x3E]), Ok(123));

        // PUA character remapping roundtrip
        let raw = "\x01\x1Fhello\t\r\n";
        let pua = remap_raw_chars_to_pua(raw);
        let back = remap_pua_to_raw_chars(&pua);
        assert_eq!(back, raw);
        assert_eq!(remap_pua_to_raw_chars("\u{E07F}"), "\x7F");

        // get_slice_checked overflow
        assert!(get_slice_checked(&[1, 2], usize::MAX, 1).is_err());

        // encode_bcd with target_len > bytes.len() (padding zeros)
        let bcd_padded = encode_bcd(42, Some(3)).unwrap();
        assert_eq!(bcd_padded, [0x00, 0x00, 0x42]);

        // encode_ibm4690_packed with odd nibble count (F padding)
        let ibm_pos = encode_ibm4690_packed(42);
        assert_eq!(ibm_pos.len(), 1);
        let ibm_neg = encode_ibm4690_packed(-42);
        assert_eq!(ibm_neg.len(), 2);

        // try_extend_from_slice
        let mut v_ext = Vec::new();
        assert!(try_extend_from_slice(&mut v_ext, &[10, 20, 30]).is_ok());
        assert_eq!(v_ext, [10, 20, 30]);

        // Packed decimal integer overflow
        let huge_packed = [0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x9C];
        assert!(decode_packed_decimal(&huge_packed).is_err());

        // IBM 4690 integer overflow
        let mut huge_ibm = alloc::vec![0x0D];
        huge_ibm.extend_from_slice(&[0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99]);
        assert!(decode_ibm4690_packed(&huge_ibm).is_err());

        // Legal XML 1.0 C1 control characters (0x80..=0x9F) remain unmapped; PUA U+E080..=U+E09F still decode to C1.
        let c1_raw = "\u{0080}\u{0085}\u{009F}";
        assert_eq!(remap_raw_chars_to_pua(c1_raw), c1_raw);
        assert_eq!(remap_pua_to_raw_chars("\u{E080}\u{E085}\u{E09F}"), c1_raw);

        // Verifies zero-padding branch in encode_bcd when target length exceeds byte length.
        let pad_bcd = encode_bcd(42, Some(4)).unwrap();
        assert_eq!(pad_bcd, [0x00, 0x00, 0x00, 0x42]);

        // Verifies encode_bcd when target length matches encoded byte length exactly.
        let exact_bcd = encode_bcd(42, Some(1)).unwrap();
        assert_eq!(exact_bcd, [0x42]);

        // Verifies checked_div_usize error on division by zero.
        assert!(checked_div_usize(42, 0).is_err());

        // Verifies PUA codepoint 0xE07F mapping back to ASCII DEL character (0x7F).
        assert_eq!(remap_pua_to_raw_chars("\u{E07F}"), "\x7F");

        // Verifies standard ASCII characters pass through unchanged in PUA remapping.
        assert_eq!(remap_raw_chars_to_pua("Hello, World!"), "Hello, World!");
        assert_eq!(remap_pua_to_raw_chars("Hello, World!"), "Hello, World!");

        // Verifies XML-illegal U+FFFE and U+FFFF round-trip via U+F0FE and U+F0FF.
        assert_eq!(remap_raw_chars_to_pua("\u{FFFE}\u{FFFF}"), "\u{F0FE}\u{F0FF}");
        assert_eq!(remap_pua_to_raw_chars("\u{F0FE}\u{F0FF}"), "\u{FFFE}\u{FFFF}");

        // P1-1: Strict packed sign codes on unsigned zero & Lax custom sign precedence
        assert!(validate_packed_sign_nibble(
            0x0C,
            true,
            Some("C D F C"),
            crate::schema::ir::BinaryNumberCheckPolicy::Strict,
            false,
        )
        .is_ok());
        assert_eq!(
            validate_packed_sign_nibble(
                0x0D,
                false,
                Some("D C F D"),
                crate::schema::ir::BinaryNumberCheckPolicy::Lax,
                true,
            )
            .unwrap_err()
            .kind,
            DFDLErrorKind::SchemaDefinition
        );
        assert!(
            !validate_packed_sign_nibble(
                0x0A,
                false,
                Some("A B F A"),
                crate::schema::ir::BinaryNumberCheckPolicy::Lax,
                true,
            )
            .unwrap()
        );
        assert!(
            validate_packed_sign_nibble(
                0x0B,
                false,
                Some("A B F A"),
                crate::schema::ir::BinaryNumberCheckPolicy::Lax,
                true,
            )
            .unwrap()
        );
    }

    #[test]
    fn test_wave_pu46_packed_zero_sign_codes() {
        assert_eq!(decode_packed_decimal_with_signs(&[0x00], Some("C D F 0")).unwrap(), 0);
        assert_eq!(decode_packed_decimal_with_signs(&[0x0E], Some("C D F E")).unwrap(), 0);
        assert!(decode_packed_decimal_with_signs(&[0x1E], Some("C D F E")).is_err());
    }
}
