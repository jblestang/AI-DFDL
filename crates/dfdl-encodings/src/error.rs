//! Typed encoding diagnostics and fallible `#![no_std]` collection helpers.
//!
//! # Architecture Role
//! Provides the shared error type (`EncodingError`), result alias (`EncodingResult<T>`),
//! and `alloc`-backed capacity-checked vector helpers used across `EncodingKind`, the
//! `Encoding` trait, and every byte/multi-byte/sub-byte codec in `dfdl-encodings`.
//!
//! # Key Invariants
//! - **No silent encoding fallback**: Empty or unrecognized `dfdl:encoding` identifiers
//!   are rejected explicitly with `EncodingError::UnknownEncoding`.
//! - **Strict error policy enforcement**: `MalformedInput` and `UnmappableChar` are raised
//!   only when `dfdl:encodingErrorPolicy="error"`; `"replace"` mode substitutes the codec's
//!   replacement character instead.
//! - **OOM-safe buffering**: Codecs grow output and offset buffers through `try_push`,
//!   `try_push_char`, `try_reserve_string`, `try_reserve_vec`, and `try_extend_from_slice`
//!   (`try_reserve`), surfacing allocator exhaustion as `EncodingError::AllocationFailed`
//!   in fallible APIs (and stopping cleanly without panicking in infallible trait methods).
//!
//! # Normative References
//! - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) — Processing Errors
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) — Properties Common to Content and Framing (`dfdl:encoding`)
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) — Character Encoding and Decoding Errors (`dfdl:encodingErrorPolicy`)

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use crate::EncodingKind;

/// Error returned by encoding name resolution, strict decoding/encoding, or fallible allocation.
///
/// Represents both compile-time configuration errors (`UnknownEncoding`), runtime data/policy
/// failures (`MalformedInput`, `UnmappableChar`), and allocator exhaustion (`AllocationFailed`)
/// in `#![no_std]` + `alloc` contexts.
///
/// # Normative References
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) — `dfdl:encoding`
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) — `dfdl:encodingErrorPolicy`
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EncodingError {
    /// The encoding identifier string is empty or unrecognized.
    ///
    /// Carries the raw, unnormalized encoding string supplied by the schema or caller.
    UnknownEncoding(String),
    /// Malformed byte or code-unit sequence encountered under `encodingErrorPolicy="error"`.
    ///
    /// Raised by variable-width or strict codecs (e.g., UTF-8 invalid sequences, unpaired UTF-16
    /// surrogates, out-of-range UTF-32 code units, or non-ASCII bytes above `0x7F`).
    MalformedInput {
        /// Active `EncodingKind` that detected the malformed byte or code-unit sequence.
        encoding: EncodingKind,
    },
    /// Unicode scalar value cannot be represented under `encodingErrorPolicy="error"`.
    ///
    /// Raised during encoding/unparsing when `ch` has no valid mapping in `encoding`.
    UnmappableChar {
        /// Target `EncodingKind` that lacks a representation for `ch`.
        encoding: EncodingKind,
        /// Unmappable Unicode scalar value (`char`) that triggered the strict error.
        ch: char,
    },
    /// Heap reservation failed while decoding, encoding, or building character offset tables.
    ///
    /// Produced when `Vec::try_reserve` returns an error under memory pressure or size limits.
    AllocationFailed,
}

impl fmt::Display for EncodingError {
    /// Formats a human-readable diagnostic message suitable for DFDL processing errors.
    ///
    /// Includes the offending encoding name, canonical `encoding.as_str()` label, or
    /// `U+{:04X}` Unicode code point for unmappable characters.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // Preserve the caller's exact unrecognized identifier to aid schema debugging.
            Self::UnknownEncoding(name) => write!(f, "Unsupported encoding: {name}"),
            Self::MalformedInput { encoding } => {
                // Report the canonical DFDL encoding name alongside the strict policy trigger.
                write!(
                    f,
                    "Malformed input for encoding {} with encodingErrorPolicy 'error'",
                    encoding.as_str()
                )
            }
            Self::UnmappableChar { encoding, ch } => {
                // Format with Daffodil-compatible UnmappableCharacterException prefix and hex code point.
                write!(
                    f,
                    "UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                    ch,
                    *ch as u32,
                    encoding.as_str()
                )
            }
            // Surface allocator failure clearly without panicking in no_std environments.
            Self::AllocationFailed => write!(f, "Allocation failure in character encoding codec"),
        }
    }
}

// Implement `core::error::Error` directly so callers in `#![no_std]` crates can compose errors.
impl core::error::Error for EncodingError {}

/// Specialized result type returned by `dfdl-encodings` codecs, offset mappers, and name parsers.
///
/// Alias for `Result<T, EncodingError>`.
pub type EncodingResult<T> = Result<T, EncodingError>;

/// Pushes a single element onto `vec` using fallible capacity reservation.
///
/// Reserves space for 1 additional item via `Vec::try_reserve(1)` before pushing `val`,
/// converting allocator errors into `EncodingError::AllocationFailed` rather than aborting.
///
/// # Arguments
/// * `vec` - Destination `Vec<T>` buffer to append to.
/// * `val` - Value to push after capacity reservation succeeds.
///
/// # Returns
/// `Ok(())` once `val` has been appended to `vec`.
///
/// # Errors
/// Returns `EncodingError::AllocationFailed` if `vec.try_reserve(1)` fails due to OOM or
/// capacity overflow.
#[inline]
pub(crate) fn try_push<T>(vec: &mut Vec<T>, val: T) -> EncodingResult<()> {
    // Check capacity fallibly first so `Vec::push` cannot abort on allocation failure.
    vec.try_reserve(1)
        .map_err(|_| EncodingError::AllocationFailed)?;
    vec.push(val);
    Ok(())
}

/// Appends a slice of elements onto `vec` using fallible capacity reservation.
///
/// Reserves `items.len()` additional slots via `Vec::try_reserve` before cloning elements from
/// `items`, ensuring multi-byte/multi-unit writes fail cleanly on OOM.
///
/// # Arguments
/// * `vec` - Destination `Vec<T>` buffer to extend.
/// * `items` - Source slice whose elements are cloned onto the end of `vec`.
///
/// # Returns
/// `Ok(())` once all elements of `items` have been appended to `vec`.
///
/// # Errors
/// Returns `EncodingError::AllocationFailed` if `vec.try_reserve(items.len())` fails due to OOM
/// or `isize::MAX` byte-capacity overflow.
#[inline]
pub(crate) fn try_extend_from_slice<T: Clone>(vec: &mut Vec<T>, items: &[T]) -> EncodingResult<()> {
    // Reserve the full slice length up front to avoid partial writes on allocation failure.
    vec.try_reserve(items.len())
        .map_err(|_| EncodingError::AllocationFailed)?;
    vec.extend_from_slice(items);
    Ok(())
}

/// Reserves capacity for at least `additional` bytes in `s` without panicking on OOM.
#[inline]
pub(crate) fn try_reserve_string(s: &mut String, additional: usize) -> EncodingResult<()> {
    s.try_reserve(additional)
        .map_err(|_| EncodingError::AllocationFailed)
}

/// Appends a single Unicode scalar `ch` onto `s` using fallible UTF-8 byte reservation.
#[inline]
pub(crate) fn try_push_char(s: &mut String, ch: char) -> EncodingResult<()> {
    try_reserve_string(s, ch.len_utf8())?;
    s.push(ch);
    Ok(())
}

/// Reserves capacity for at least `additional` elements in `vec` without panicking on OOM.
#[inline]
pub(crate) fn try_reserve_vec<T>(vec: &mut Vec<T>, additional: usize) -> EncodingResult<()> {
    vec.try_reserve(additional)
        .map_err(|_| EncodingError::AllocationFailed)
}
