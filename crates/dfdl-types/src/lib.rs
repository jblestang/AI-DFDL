//! `dfdl-types`: Shared `#![no_std]` foundation types, diagnostics, limits, and utilities.
//!
//! Provides the zero-overhead vocabulary layer shared by `dfdl-io`, `dfdl-infoset`,
//! `dfdl-core`, `dfdl-hir`, `dfdl-expression`, and all runtime backends without
//! pulling in schema IR, expressions, or execution engines.

#![cfg_attr(not(any(feature = "std", test)), no_std)]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

/// Structured DFDL diagnostics (`DFDLError`, `DFDLErrorKind`, `DFDLErrorSubtype`, `DFDLResult`).
pub mod error;
/// Execution, memory, and schema-compilation safety bounds (`ResourceLimits`).
pub mod limits;
/// Core AST-free identifier, offset, namespace, and policy types.
pub mod types;
/// Panic-free checked arithmetic, slice indexing, stack formatters, and fallible `Vec` helpers.
pub mod util;

pub use error::{
    DFDLError, DFDLErrorKind, DFDLErrorSubtype, DFDLResult, ErrorMessage, LimitKind,
    ProcessingKind, SdeKind, ValidationKind,
};
pub use limits::{ResourceLimits, DEFAULT_MAX_SKIP_LENGTH_IN_BYTES};
pub use types::{
    resolve_prefix_namespace, BinaryNumberCheckPolicy, BitOffset, ByteOffset, Namespace, QName,
    QNameInner, QNameRef, SourceLocation, SymbolId, UnqualifiedPathStepPolicy,
};
pub use util::{
    checked_add_usize, checked_div_usize, checked_mul_usize, decode_hex_bytes,
    eq_unicode_ignore_case, format_i64_stack, format_u64_stack, get_checked, get_slice_checked,
    strip_prefix_ignore_case, try_extend_from_slice, try_push,
};
