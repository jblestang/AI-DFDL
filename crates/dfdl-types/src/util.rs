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

use crate::error::{DFDLError, DFDLResult};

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
/// use dfdl_types::util::get_checked;
/// let data = [10, 20, 30];
/// assert_eq!(get_checked(&data, 1), Ok(&20));
/// assert!(get_checked(&data, 5).is_err());
/// ```
#[inline]
pub fn get_checked<T>(slice: &[T], index: usize) -> DFDLResult<&T> {
    // Use `slice::get` to avoid panic on out-of-bounds indexing and convert `None` into a parse error.
    slice.get(index).ok_or_else(|| {
        DFDLError::parse(
            crate::ParseKind::ArrayIndexOutOfRange,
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
/// use dfdl_types::util::get_slice_checked;
/// let data = [1, 2, 3, 4, 5];
/// assert_eq!(get_slice_checked(&data, 1, 3), Ok(&[2, 3, 4][..]));
/// assert!(get_slice_checked(&data, 3, 10).is_err());
/// ```
#[inline]
pub fn get_slice_checked<T>(slice: &[T], start: usize, len: usize) -> DFDLResult<&[T]> {
    // Compute the exclusive end index with checked addition to prevent silent `usize` wrap-around.
    let end = start.checked_add(len).ok_or_else(|| {
        DFDLError::limit(
            crate::LimitKind::General,
            "Integer overflow calculating slice range",
        )
    })?;

    // Borrow the bounded range via `slice::get`, translating out-of-range spans into `Parse` errors.
    slice.get(start..end).ok_or_else(|| {
        DFDLError::parse(
            crate::ParseKind::ValueOutOfRange,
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
        DFDLError::limit(
            crate::LimitKind::OutOfMemory,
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
        DFDLError::limit(
            crate::LimitKind::OutOfMemory,
            "Allocation failure extending vector from slice",
        )
    })?;
    vec.extend_from_slice(items);
    Ok(())
}

/// Appends a single Unicode scalar `ch` to `out` using fallible `try_reserve`.
///
/// Guarantees panic-free growth under memory-constrained `#![no_std]` builds.
///
/// # Errors
///
/// Returns `DFDLErrorKind::ImplementationLimit` (`LimitKind::OutOfMemory`) if reservation fails.
#[inline]
pub fn try_push_char(out: &mut alloc::string::String, ch: char) -> DFDLResult<()> {
    out.try_reserve(ch.len_utf8()).map_err(|_| {
        DFDLError::limit_static(
            crate::LimitKind::OutOfMemory,
            "Allocation failure pushing character into string",
        )
    })?;
    out.push(ch);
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
        None => Err(DFDLError::parse_static(
            crate::ParseKind::ValueOutOfRange,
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
        None => Err(DFDLError::parse_static(
            crate::ParseKind::ValueOutOfRange,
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
        None => Err(DFDLError::parse_static(
            crate::ParseKind::IntegerDivByZero,
            "Division by zero in integer arithmetic",
        )),
    }
}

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

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests {
    use super::*;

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

    /// Verifies `try_push_char` appends ASCII and multibyte characters cleanly.
    #[test]
    fn test_try_push_char() {
        let mut s = alloc::string::String::new();
        try_push_char(&mut s, 'a').unwrap();
        try_push_char(&mut s, '\u{E000}').unwrap();
        assert_eq!(s, "a\u{E000}");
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
}
