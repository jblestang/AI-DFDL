//! Error types for the DFDL JIT compiler and runtime.
//!
//! Normative reference: [DFDL 1.0 §3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570048), [DFDL 1.0 §9.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570106).

use std::fmt;

/// Result type for JIT operations.
pub type JitResult<T> = Result<T, JitError>;

/// Errors that can occur during JIT compilation or execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JitError {
    /// The input wire buffer is too short.
    BufferTooShort {
        /// Expected minimum number of bytes.
        expected: usize,
        /// Actual number of bytes available.
        actual: usize,
    },
    /// The destination output buffer is smaller than the required record size.
    DestinationTooSmall {
        /// Required size in bytes.
        required: usize,
        /// Actual size in bytes.
        actual: usize,
    },
    /// The schema contains constructs not currently supported by the JIT compiler.
    UnsupportedSchema(String),
    /// Cranelift JIT compilation or linking failed.
    CompilationFailed(String),
    /// Discriminator or choice branch failed to match wire data.
    UnknownBranch {
        /// The discriminator value found on wire.
        tag: u64,
    },
}

impl fmt::Display for JitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BufferTooShort { expected, actual } => {
                write!(f, "JIT Decode Error: buffer too short: expected at least {expected} bytes, got {actual}")
            }
            Self::DestinationTooSmall { required, actual } => {
                write!(f, "JIT Decode Error: destination buffer too small: required {required} bytes, got {actual}")
            }
            Self::UnsupportedSchema(msg) => {
                write!(f, "JIT Compilation Error: unsupported schema feature: {msg}")
            }
            Self::CompilationFailed(msg) => {
                write!(f, "JIT Compilation Error: {msg}")
            }
            Self::UnknownBranch { tag } => {
                write!(f, "JIT Decode Error: unknown choice branch discriminator: 0x{tag:X} ({tag})")
            }
        }
    }
}

impl std::error::Error for JitError {}

