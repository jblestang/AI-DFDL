//! Panic-free utilities: checked arithmetic, checked slicing, and fallible collection operations.
//!
//! # Architecture Role
//!
//! Enforces `dfdl-core`'s `#![no_std]` + `alloc` and Section B panic-free contract
//! provisions across parsing, unparsing, schema compilation, and expression evaluation.
//! Runtime code paths must never invoke `.unwrap()`, `.expect()`, unchecked slice
//! indexing (`slice[i]`), or infallible heap growth (`Vec::push`) that could abort on
//! malformed input or constrained memory. In addition to core bounds-checked and
//! stack-formatting primitives, this module re-exports curated codec, PUA remapping,
//! infoset scalar, and byte-order helpers for ergonomic access across the workspace.
//!
//! # Key Invariants
//!
//! - Every indexing, slicing, and `usize` arithmetic helper maps out-of-bounds or
//!   overflow conditions to typed `DFDLError` values (`DFDLErrorKind::Parse` or
//!   `DFDLErrorKind::ImplementationLimit`) rather than panicking.
//! - Collection helpers (`try_push`, `try_extend_from_slice`) perform fallible
//!   `try_reserve` before mutating the backing vector, returning
//!   `DFDLErrorKind::ImplementationLimit` on allocation failure.
//! - Stack integer formatters (`format_u64_stack`, `format_i64_stack`) write ASCII
//!   digits into a caller-owned `[u8; 40]` buffer using checked operations with zero
//!   heap allocations.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570048) — Conformance and runtime error boundaries
//! - [DFDL 1.0 §11.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570138) — Character encoding and Infoset preservation
//! - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) — Binary number representation properties (byte order, packed decimal, virtual decimal point)
//! - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) — Binary floating-point properties (`ibm390` HFP)
//! - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) — XML Infoset Private Use Area (PUA) character mapping
//! - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) — Error handling and diagnostics

extern crate alloc;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};

/// Safely attempts to index a slice without panicking.
///
/// Replaces unchecked `slice[index]` access so truncated bitstreams or invalid
/// schema table offsets produce a recoverable parse diagnostic instead of aborting.
///
/// # Arguments
///
/// * `slice` - Source slice to index into.
/// * `index` - 0-based element offset within `slice`.
///
/// # Returns
///
/// Shared reference `&T` to the element at `index` when `index < slice.len()`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Parse` if `index` is greater than or equal to `slice.len()`.
///
/// # Normative References
///
/// - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) — Parse error reporting without runtime aborts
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
    // Use `slice::get` to avoid panic on out-of-bounds indexing and convert `None` into a parse error.
    slice.get(index).ok_or_else(|| {
        DFDLError::new(
            DFDLErrorKind::Parse,
            "Index out of bounds in safe slice lookup",
        )
    })
}

/// Safely attempts to slice a range without panicking.
///
/// Guards both the `start + len` endpoint calculation against `usize` wrap-around and
/// the resulting `[start..end]` slice access against buffer underruns.
///
/// # Arguments
///
/// * `slice` - Source slice from which to borrow a contiguous subslice.
/// * `start` - 0-based starting element index.
/// * `len` - Number of elements requested (`0` yields an empty slice when `start <= slice.len()`).
///
/// # Returns
///
/// Subslice `&[T]` covering `start..start + len`.
///
/// # Errors
///
/// * `DFDLErrorKind::ImplementationLimit` if `start + len` overflows `usize`.
/// * `DFDLErrorKind::Parse` if `start + len` exceeds `slice.len()`.
///
/// # Normative References
///
/// - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) — Bounds-checked failure diagnostics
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
    // Compute the exclusive end index with checked addition to prevent silent `usize` wrap-around.
    let end = start.checked_add(len).ok_or_else(|| {
        DFDLError::new(
            DFDLErrorKind::ImplementationLimit,
            "Integer overflow calculating slice range",
        )
    })?;

    // Borrow the bounded range via `slice::get`, translating out-of-range spans into `Parse` errors.
    slice.get(start..end).ok_or_else(|| {
        DFDLError::new(
            DFDLErrorKind::Parse,
            "Requested slice range exceeds buffer length",
        )
    })
}

/// Pushes an item into a `Vec` using fallible `try_reserve`.
///
/// Ensures heap exhaustion or `isize::MAX` capacity overflow is reported cleanly via
/// `DFDLError` rather than triggering a global allocator abort in `#![no_std]` builds.
///
/// # Arguments
///
/// * `vec` - Mutable destination vector to append to.
/// * `item` - Value to push onto the end of `vec`.
///
/// # Returns
///
/// `Ok(())` after `item` has been appended.
///
/// # Errors
///
/// Returns `DFDLErrorKind::ImplementationLimit` on allocation failure.
///
/// # Normative References
///
/// - [DFDL 1.0 §3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570048) — Resource/implementation limit handling
/// - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) — Recoverable error reporting
#[inline]
pub fn try_push<T>(vec: &mut Vec<T>, item: T) -> DFDLResult<()> {
    // Reserve space for one element fallibly first so the subsequent `push` cannot panic on OOM.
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
///
/// Pre-reserves exact capacity for all incoming items in a single allocation check so
/// bulk byte or token appends never panic under memory pressure.
///
/// # Arguments
///
/// * `vec` - Mutable destination vector to extend.
/// * `items` - Slice of elements cloned onto the tail of `vec`.
///
/// # Returns
///
/// `Ok(())` once all elements from `items` have been appended.
///
/// # Errors
///
/// Returns `DFDLErrorKind::ImplementationLimit` if `try_reserve(items.len())` fails.
///
/// # Normative References
///
/// - [DFDL 1.0 §3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570048) — Implementation resource limits
/// - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) — Recoverable error diagnostics
#[inline]
pub fn try_extend_from_slice<T: Clone>(vec: &mut Vec<T>, items: &[T]) -> DFDLResult<()> {
    // Reserve the full slice length upfront so `extend_from_slice` performs zero further reallocations.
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
///
/// Usable in `const` contexts as well as runtime bit-offset and byte-length arithmetic
/// to prevent wrapping or debug-mode overflow panics.
///
/// # Arguments
///
/// * `a` - First unsigned `usize` addend.
/// * `b` - Second unsigned `usize` addend.
///
/// # Returns
///
/// Exact sum `a + b` when it fits within `usize`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Parse` (static message) if `a + b > usize::MAX`.
///
/// # Normative References
///
/// - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) — Overflow-safe parse diagnostics
#[inline]
pub const fn checked_add_usize(a: usize, b: usize) -> DFDLResult<usize> {
    // Delegate to `usize::checked_add` and map overflow to a zero-allocation static `DFDLError`.
    match a.checked_add(b) {
        Some(val) => Ok(val),
        None => Err(DFDLError::new_static(
            DFDLErrorKind::Parse,
            "Integer overflow in addition",
        )),
    }
}

/// Checked integer multiplication helper returning a typed `DFDLError` on overflow.
///
/// Used when converting element counts, bit widths, or array strides into byte/bit
/// offsets without risking silent wrap-around or panic.
///
/// # Arguments
///
/// * `a` - First unsigned `usize` factor.
/// * `b` - Second unsigned `usize` factor.
///
/// # Returns
///
/// Exact product `a * b` when it fits within `usize`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Parse` (static message) if `a * b > usize::MAX`.
///
/// # Normative References
///
/// - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) — Overflow-safe parse diagnostics
#[inline]
pub const fn checked_mul_usize(a: usize, b: usize) -> DFDLResult<usize> {
    // Delegate to `usize::checked_mul` and emit a static parse error on overflow.
    match a.checked_mul(b) {
        Some(val) => Ok(val),
        None => Err(DFDLError::new_static(
            DFDLErrorKind::Parse,
            "Integer overflow in multiplication",
        )),
    }
}

/// Checked integer division helper protecting against zero division and overflow.
///
/// Ensures bit-width alignments and occurrence-count scaling never divide by zero.
///
/// # Arguments
///
/// * `a` - Unsigned dividend (`usize`).
/// * `b` - Unsigned divisor (`usize`).
///
/// # Returns
///
/// Integer quotient `a / b` truncated toward zero when `b > 0`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Parse` (static message) when `b == 0`.
///
/// # Normative References
///
/// - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) — Division-by-zero error reporting
#[inline]
pub const fn checked_div_usize(a: usize, b: usize) -> DFDLResult<usize> {
    // Guard against divisor == 0 with `checked_div` and return a static `DFDLError`.
    match a.checked_div(b) {
        Some(val) => Ok(val),
        None => Err(DFDLError::new_static(
            DFDLErrorKind::Parse,
            "Division by zero in integer arithmetic",
        )),
    }
}


/// Re-export exact arbitrary-precision decimal string scaling for `dfdl:binaryDecimalVirtualPoint` (§13.7.1).
pub use crate::codec::decimal::scale_decimal_string_exact;
// Crate-internal arbitrary-precision decimal comparison and non-negative integral parsing helpers.
pub(crate) use crate::codec::decimal::{
    cmp_decimal_str_arbitrary, parse_non_neg_integral_decimal,
};
/// Re-export IBM System/390 hexadecimal floating-point (`ibm390`) codecs (§13.8).
pub use crate::codec::ibm390::{
    decode_ibm390_f32, decode_ibm390_f64, encode_ibm390_f32, encode_ibm390_f64,
};
/// Re-export Comp-3 packed decimal, BCD, and IBM 4690 packed binary-number codecs (§13.7.1).
pub use crate::codec::packed::{
    decode_ibm4690_packed, decode_ibm4690_packed_str, decode_packed_decimal,
    decode_packed_decimal_checked, decode_packed_decimal_with_signs, encode_bcd,
    encode_bcd_digits, encode_ibm4690_packed, encode_ibm4690_packed_digits,
    encode_packed_decimal, encode_packed_decimal_with_signs, parse_packed_sign_codes,
    validate_packed_sign_nibble,
};
/// Re-export XML 1.0 Private Use Area (PUA) control-character remapping functions (§22).
pub use crate::infoset::pua::{remap_pua_to_raw_chars, remap_raw_chars_to_pua};
// Crate-internal DFDL §13.7 binary number signedness, virtual point, and type classification helpers.
pub(crate) use crate::infoset::value::{
    effective_binary_signed, effective_virtual_point, is_binary_number_type,
};
/// Re-export arbitrary-width (`1..=64` bit) integer byte-order swapping helpers (§13.7.1.4).
pub use crate::io::byte_order::{order_integer_bytes, order_integer_bytes_unparse};

/// Formats an unsigned 64-bit integer into a stack buffer without heap allocation.
///
/// Writes base-10 ASCII digits right-to-left from the end of `buf` using checked division
/// and remainder so formatting never allocates or panics in `#![no_std]` contexts.
///
/// # Arguments
///
/// * `val` - Unsigned 64-bit integer to format (`0..=u64::MAX`, up to 20 decimal digits).
/// * `buf` - Caller-owned 40-byte scratch buffer (`20` digits max fits with ample margin).
///
/// # Returns
///
/// A UTF-8 `&str` slice representing `val` in base 10: `"0"` for zero, or a subslice
/// borrowing the formatted tail of `buf`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570164) — Simple numeric type lexical values
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — Canonical `xs:unsignedLong` representation
#[inline]
pub fn format_u64_stack(mut val: u64, buf: &mut [u8; 40]) -> &str {
    // Fast-path zero to return a static literal without touching the scratch buffer.
    if val == 0 {
        return "0";
    }
    // Emit ASCII digits backwards from the tail of `buf` to avoid a subsequent reversal pass.
    let mut idx = buf.len();
    while val > 0 {
        idx = idx.saturating_sub(1);
        if let Some(slot) = buf.get_mut(idx) {
            *slot = b'0'.saturating_add((val.checked_rem(10).unwrap_or(0)) as u8);
        }
        val = val.checked_div(10).unwrap_or(0);
    }
    // All written bytes are ASCII `'0'..='9'`, so UTF-8 validation always succeeds on the tail slice.
    core::str::from_utf8(buf.get(idx..).unwrap_or(&[])).unwrap_or("")
}

/// Formats a signed 64-bit integer into a stack buffer without heap allocation.
///
/// Handles `i64::MIN` (`-9223372036854775808`) safely by converting negative values via
/// `i64::unsigned_abs()` prior to base-10 digit extraction, avoiding two's-complement
/// negation overflow.
///
/// # Arguments
///
/// * `val` - Signed 64-bit integer to format (`i64::MIN..=i64::MAX`, up to 19 digits plus `'-'`).
/// * `buf` - Caller-owned 40-byte scratch buffer.
///
/// # Returns
///
/// A UTF-8 `&str` slice representing `val` in canonical base-10 lexical form.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570164) — Simple numeric type lexical values
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — Canonical `xs:long` representation
#[inline]
pub fn format_i64_stack(val: i64, buf: &mut [u8; 40]) -> &str {
    if val >= 0 {
        // Non-negative values share the unsigned formatting path (including `"0"` fast-path).
        format_u64_stack(val as u64, buf)
    } else {
        // Use `unsigned_abs()` so `i64::MIN` maps cleanly to `2^63` without signed overflow.
        let uval = val.unsigned_abs();
        let mut idx = buf.len();
        let mut rem = uval;
        // Emit magnitude digits right-to-left using panic-free bounds and division primitives.
        while rem > 0 {
            idx = idx.saturating_sub(1);
            if let Some(slot) = buf.get_mut(idx) {
                *slot = b'0'.saturating_add((rem.checked_rem(10).unwrap_or(0)) as u8);
            }
            rem = rem.checked_div(10).unwrap_or(0);
        }
        // Prepend the ASCII minus sign immediately before the most-significant digit.
        idx = idx.saturating_sub(1);
        if let Some(slot) = buf.get_mut(idx) {
            *slot = b'-';
        }
        // All emitted bytes are `'-'` and `'0'..='9'`, yielding valid ASCII UTF-8.
        core::str::from_utf8(buf.get(idx..).unwrap_or(&[])).unwrap_or("")
    }
}


/// Unit test suite for panic-free utilities, stack formatters, and re-exported DFDL codecs.
///
/// Covers bounds-checked slicing, fallible vector growth, checked arithmetic, packed/BCD/IBM4690
/// decimal roundtrips, byte-order swapping, PUA XML remapping, and sign-code validation policies.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use alloc::vec;

    /// Verifies `format_u64_stack` and `format_i64_stack` across zero, small integers, and 64-bit extrema.
    ///
    /// Confirms `u64::MAX`, `i64::MIN`, and `i64::MAX` format without heap allocation or overflow.
    #[test]
    fn test_format_stack_integers() {
        // Arrange: allocate a shared 40-byte stack scratch buffer reused across cases.
        let mut buf = [0u8; 40];
        // Act & Assert: unsigned values including `0` fast-path and `u64::MAX`.
        assert_eq!(format_u64_stack(0, &mut buf), "0");
        assert_eq!(format_u64_stack(7, &mut buf), "7");
        assert_eq!(format_u64_stack(42, &mut buf), "42");
        assert_eq!(format_u64_stack(1234567890, &mut buf), "1234567890");
        assert_eq!(format_u64_stack(u64::MAX, &mut buf), "18446744073709551615");

        // Act & Assert: signed values including negative numbers and `i64::MIN` boundary.
        assert_eq!(format_i64_stack(0, &mut buf), "0");
        assert_eq!(format_i64_stack(123, &mut buf), "123");
        assert_eq!(format_i64_stack(-1, &mut buf), "-1");
        assert_eq!(format_i64_stack(-42, &mut buf), "-42");
        assert_eq!(format_i64_stack(i64::MIN, &mut buf), "-9223372036854775808");
        assert_eq!(format_i64_stack(i64::MAX, &mut buf), "9223372036854775807");
    }

    /// Verifies `get_checked` and `get_slice_checked` return references on valid bounds and `Err` out of bounds.
    #[test]
    fn test_checked_indexing_and_slicing() {
        // Arrange: five-element fixed array.
        let arr = [10, 20, 30, 40, 50];
        // Act & Assert: single-element lookup within and beyond bounds.
        assert_eq!(get_checked(&arr, 2), Ok(&30));
        assert!(get_checked(&arr, 10).is_err());

        // Act & Assert: subslice lookup within and exceeding array length.
        assert_eq!(get_slice_checked(&arr, 1, 3), Ok(&[20, 30, 40][..]));
        assert!(get_slice_checked(&arr, 3, 5).is_err());
    }

    /// Verifies `try_push` appends items in order when capacity reservation succeeds.
    #[test]
    fn test_fallible_vec_push() {
        // Arrange: empty vector.
        let mut v = Vec::new();
        // Act: append two elements via fallible reservation.
        try_push(&mut v, 100).unwrap();
        try_push(&mut v, 200).unwrap();
        // Assert: vector contents match insertion order.
        assert_eq!(v, [100, 200]);
    }

    /// Verifies `checked_add_usize` and `checked_div_usize` succeed normally and reject overflow or zero divisors.
    #[test]
    fn test_checked_arithmetic_helpers() {
        // Addition happy path and `usize::MAX` overflow guard.
        assert_eq!(checked_add_usize(10, 20), Ok(30));
        assert!(checked_add_usize(usize::MAX, 1).is_err());

        // Division happy path and divisor-zero guard.
        assert_eq!(checked_div_usize(20, 4), Ok(5));
        assert!(checked_div_usize(20, 0).is_err());
    }

    /// Verifies Comp-3 packed decimal encoding and decoding roundtrips, sign nibbles, and digit validation.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) — Packed decimal representation and sign codes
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

    /// Verifies IBM 4690 packed decimal decoding and encoding with `0xD` sign and `0xF` padding nibbles.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) — `dfdl:binaryNumberRep="ibm4690Packed"`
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

    /// Verifies unsigned BCD encoding, leading-zero byte padding, and `min_bytes` overflow detection.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) — `dfdl:binaryNumberRep="bcd"`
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

    /// Verifies custom `dfdl:binaryPackedSignCodes` acceptance and rejection during packed decimal decoding.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) — `dfdl:binaryPackedSignCodes`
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

    /// Verifies standard conforming integer byte reordering across all valid byte widths (`1..=8`)
    /// under both `BigEndian` and `LittleEndian` according to DFDL v1.0 §13.7.1.4.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) — Byte order semantics
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) — Binary integer byte-order reordering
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

    /// Verifies checked arithmetic overflow, `try_extend_from_slice`, decimal error branches,
    /// PUA XML 1.0 remapping edge cases, and `validate_packed_sign_nibble` strict/lax policies.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) — Packed decimal sign codes and `binaryNumberCheckPolicy`
    /// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) — PUA character remapping for XML 1.0 Infosets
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

    /// Verifies custom zero-sign nibbles (`0` and `E`) are accepted only when the decoded magnitude is zero.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) — Fourth `dfdl:binaryPackedSignCodes` zero-sign token
    #[test]
    fn test_wave_pu46_packed_zero_sign_codes() {
        // Zero-value packed bytes with matching custom zero-sign nibbles (`0` and `E`) decode to `0`.
        assert_eq!(decode_packed_decimal_with_signs(&[0x00], Some("C D F 0")).unwrap(), 0);
        assert_eq!(decode_packed_decimal_with_signs(&[0x0E], Some("C D F E")).unwrap(), 0);
        // Non-zero magnitude (`1`) with the zero-only sign nibble `E` must be rejected.
        assert!(decode_packed_decimal_with_signs(&[0x1E], Some("C D F E")).is_err());
    }
}
