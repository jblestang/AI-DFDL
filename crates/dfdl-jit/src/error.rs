//! Error types for the DFDL JIT compiler and runtime.
//!
//! This module defines [`JitResult`] and [`JitError`], which unify compile-time
//! schema/Cranelift diagnostics and zero-allocation runtime execution failures
//! returned by [`crate::JitDecoder`] and [`crate::JitEncoder`].
//!
//! # Architecture & ABI Mapping
//! - **Compile-time errors** (`UnsupportedSchema`, `CompilationFailed`) are
//!   produced during layout planning, optimization, or Cranelift IR lowering.
//! - **Runtime errors** (`BufferTooShort`, `DestinationTooSmall`, `UnknownBranch`)
//!   are translated from upfront Rust slice-length checks or negative `i64`
//!   sentinel values returned by the generated `extern "C"` codec function
//!   (`-1`, `-2`, and `<= -1000` respectively).
//!
//! # Normative References
//! - [DFDL 1.0 §3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570048) (Processing Errors and Schema Definition Errors)
//! - [DFDL 1.0 §9.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570106) (Validation and Data Format Errors)
//! - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Branch Selection)

use std::fmt;

/// Result type alias for all DFDL JIT compilation, layout, and runtime operations.
///
/// Wraps `T` with [`JitError`] across schema compilation, Cranelift machine-code
/// emission, and native `decode`/`encode` entry points.
pub type JitResult<T> = Result<T, JitError>;

/// Errors that can occur during DFDL JIT compilation or native execution.
///
/// Implements `Debug`, `Clone`, `PartialEq`, `Eq`, [`fmt::Display`], and
/// [`std::error::Error`] so callers can match programmatically on runtime
/// buffer/branch conditions or surface human-readable diagnostics.
///
/// # Normative References
/// - [DFDL 1.0 §3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570048)
/// - [DFDL 1.0 §9.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570106)
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JitError {
    /// The input wire (or decode source) buffer contains fewer bytes than required.
    ///
    /// Triggered either by the Rust pre-flight length check against the global
    /// minimum wire size or when the JIT prologue returns sentinel `-1` for a
    /// choice branch whose wire footprint exceeds the global minimum.
    BufferTooShort {
        /// Minimum number of bytes required from the input buffer, in bytes.
        expected: usize,
        /// Actual byte length of the caller-supplied input slice, in bytes.
        actual: usize,
    },
    /// The destination output buffer is smaller than the required target capacity.
    ///
    /// During decoding, `required` is the host record size in bytes; during
    /// encoding, `required` is the wire payload size in bytes. Corresponds to
    /// JIT prologue sentinel `-2` when detected inside generated code.
    DestinationTooSmall {
        /// Minimum required capacity of the destination buffer, in bytes.
        required: usize,
        /// Actual byte length of the caller-supplied destination slice, in bytes.
        actual: usize,
    },
    /// The schema contains DFDL constructs not currently supported by the JIT compiler.
    ///
    /// Returned during schema analysis or layout planning when a schema uses
    /// dynamic/variable-length encodings, unsupported simple types, or invalid
    /// choice dispatch configurations, allowing callers to fall back to the
    /// general interpreter.
    UnsupportedSchema(String),
    /// Cranelift IR construction, target configuration, or machine-code linking failed.
    ///
    /// Also returned when static byte or bit offsets overflow `i32`/`i64`
    /// displacement bounds during Cranelift IR emission.
    CompilationFailed(String),
    /// Choice discriminator or branch tag failed to match any compiled branch.
    ///
    /// Decoded from negative JIT return sentinels at or below
    /// `UNKNOWN_BRANCH_ERR_BASE` (`-1000 - tag`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194)
    UnknownBranch {
        /// The unrecognized discriminator value read from the wire or host record.
        tag: u64,
    },
}

impl fmt::Display for JitError {
    /// Formats a human-readable diagnostic prefixed by error phase (`Decode` vs `Compilation`).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // Runtime input-shortfall diagnostic with expected vs actual byte counts.
            Self::BufferTooShort { expected, actual } => {
                write!(f, "JIT Decode Error: buffer too short: expected at least {expected} bytes, got {actual}")
            }
            // Runtime output-capacity diagnostic with required vs actual byte counts.
            Self::DestinationTooSmall { required, actual } => {
                write!(f, "JIT Decode Error: destination buffer too small: required {required} bytes, got {actual}")
            }
            // Compile-time schema feature gap diagnostic.
            Self::UnsupportedSchema(msg) => {
                write!(
                    f,
                    "JIT Compilation Error: unsupported schema feature: {msg}"
                )
            }
            // Compile-time Cranelift backend or offset-bounds diagnostic.
            Self::CompilationFailed(msg) => {
                write!(f, "JIT Compilation Error: {msg}")
            }
            // Runtime choice-dispatch failure showing both hex and decimal tag values.
            Self::UnknownBranch { tag } => {
                write!(
                    f,
                    "JIT Decode Error: unknown choice branch discriminator: 0x{tag:X} ({tag})"
                )
            }
        }
    }
}

// Uses default `std::error::Error` implementation (no inner `source()` error).
impl std::error::Error for JitError {}
