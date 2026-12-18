//! Typed encoding diagnostics and fallible collection helpers.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use crate::EncodingKind;

/// Error returned by encoding name resolution, strict decoding/encoding, or fallible allocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EncodingError {
    /// The encoding identifier string is empty or unrecognized.
    UnknownEncoding(String),
    /// Malformed byte or code-unit sequence encountered under `encodingErrorPolicy="error"`.
    MalformedInput {
        /// Active encoding that detected malformed bytes.
        encoding: EncodingKind,
    },
    /// Unicode scalar value cannot be represented under `encodingErrorPolicy="error"`.
    UnmappableChar {
        /// Target encoding that cannot represent `ch`.
        encoding: EncodingKind,
        /// Unmappable Unicode scalar value.
        ch: char,
    },
    /// Heap reservation failed while decoding or building character offset tables.
    AllocationFailed,
}

impl fmt::Display for EncodingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownEncoding(name) => write!(f, "Unsupported encoding: {name}"),
            Self::MalformedInput { encoding } => {
                write!(
                    f,
                    "Malformed input for encoding {} with encodingErrorPolicy 'error'",
                    encoding.as_str()
                )
            }
            Self::UnmappableChar { encoding, ch } => {
                write!(
                    f,
                    "UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                    ch,
                    *ch as u32,
                    encoding.as_str()
                )
            }
            Self::AllocationFailed => write!(f, "Allocation failure in character encoding codec"),
        }
    }
}

impl core::error::Error for EncodingError {}

/// Specialized result type returned by `dfdl-encodings` codecs and parsers.
pub type EncodingResult<T> = Result<T, EncodingError>;

/// Pushes `val` onto `vec` using fallible `try_reserve(1)`, returning [`EncodingError::AllocationFailed`] on OOM.
#[inline]
pub(crate) fn try_push<T>(vec: &mut Vec<T>, val: T) -> EncodingResult<()> {
    vec.try_reserve(1)
        .map_err(|_| EncodingError::AllocationFailed)?;
    vec.push(val);
    Ok(())
}

/// Extends `vec` from `items` using fallible `try_reserve`, returning [`EncodingError::AllocationFailed`] on OOM.
#[inline]
pub(crate) fn try_extend_from_slice<T: Clone>(vec: &mut Vec<T>, items: &[T]) -> EncodingResult<()> {
    vec.try_reserve(items.len())
        .map_err(|_| EncodingError::AllocationFailed)?;
    vec.extend_from_slice(items);
    Ok(())
}

