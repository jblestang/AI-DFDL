//! `dfdl-core`: Core vocabulary, types, diagnostics, limits, and panic-free utilities.
//!
//! # Architecture Role
//! Serves as the foundational `#![no_std]` + `alloc` crate of the DFDL 1.0 execution engine.
//! It defines the shared diagnostic types, resource and compiler safety bounds, XML/DFDL
//! qualified-name and offset vocabulary, character-encoding codecs, transactional bit/byte
//! I/O traits, Infoset representation, XPath/DFDL expression AST/parser, Section 19 pattern
//! engine, and kernel layer/state contracts.
//!
//! # Key Invariants
//! - Zero `unsafe` code anywhere in the crate (`#![forbid(unsafe_code)]`).
//! - `#![no_std]` compatible by default, requiring only `core` and `alloc`; enabling the
//!   `std` feature (or compiling unit tests) opts into standard-library integrations.
//! - Public APIs enforce `#![warn(missing_docs)]` and rely on checked arithmetic and fallible
//!   collection growth (`checked_*`, `try_push`, `get_checked`) so untrusted schemas or inputs
//!   never trigger panics or unbounded allocations.
//!
//! # Normative References
//! - [DFDL 1.0 §1](https://daffodil.apache.org/docs/dfdl/#_Toc62570039) (Introduction and Scope)
//! - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045) (DFDL Architecture and Terminology)
//! - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) (Conformance)
//! - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (Optional DFDL Features)

// Enforce `no_std` except when the `std` feature or Rust test harness is enabled.
#![cfg_attr(not(any(feature = "std", test)), no_std)]
// Guarantee memory safety across all parsing, unparsing, and schema-lowering paths.
#![forbid(unsafe_code)]
// Require rustdoc documentation on all public items exported by this crate.
#![warn(missing_docs)]

// Heap-backed collections and smart pointers (`Vec`, `String`, `Arc`, `BTreeMap`) for `no_std`.
extern crate alloc;

// Internal binary/packed numeric and calendar codecs re-exported from `dfdl-io`.
#[doc(hidden)]
pub use dfdl_io::codec;
// Character-set encoding/decoding tables, BOM handling, and DFDL encoding properties.
pub mod encoding;
// Structured DFDL diagnostics re-exported from `dfdl-types`.
pub use dfdl_types::error;
// DFDL expression AST, parser, path, variables, function-signature metadata, and property vocabulary
// (evaluation lives in `dfdl-expression`; resolution lives in `dfdl-hir::properties`).
pub mod expr;
// Logical XML Infoset tree, cursor builders, and value representations.
pub mod infoset;
// Transactional bit- and byte-addressed I/O traits and stream adapters re-exported from `dfdl-io`.
pub use dfdl_io::io;
// Runtime layer, state, and validation-mode contracts (`dfdl-kernel` holds shared runtime helpers).
pub mod kernel;
// Execution, memory, and schema-compilation safety bounds re-exported from `dfdl-types`.
pub use dfdl_types::limits;
// DFDL 1.0 Section 19 regular-expression engine re-exports and regression tests.
pub mod pattern;
// DFDL schema property keys, string-literal entity decoders, and parsers.
pub mod properties;
// Normative DFDL 1.0 baseline metadata, conformance levels, and feature profiles.
pub mod spec;
// Core domain types (`BitOffset`, `ByteOffset`, `QName`, `Namespace`, `InfosetPath`).
pub mod types;
// Panic-free checked arithmetic, slice indexing, and fallible `Vec` helpers.
pub mod util;

// Re-export diagnostic error types and result alias at the crate root.
pub use error::{
    DFDLError, DFDLErrorCode, DFDLErrorKind, DFDLResult, ErrorClass, ErrorMessage, ExprKind,
    LimitKind, ParseKind, RecoverableKind, SdeKind, TypeErrorKind, UnparseKind, ValidationKind,
};
// Re-export execution resource limits configuration.
pub use limits::ResourceLimits;
// Re-export normative DFDL specification baseline and conformance profile types.
pub use spec::{ConformanceLevel, FeatureProfile, SpecBaseline, DFDL_1_0_BASELINE};
// Re-export core vocabulary identifiers, offsets, and source-location types.
pub use types::{
    BitOffset, ByteOffset, InfosetPath, Namespace, QName, QNameInner, QNameRef, SourceLocation,
    SymbolId,
};
// Re-export panic-free arithmetic, formatting, and checked-collection helpers.
pub use util::{
    checked_add_usize, checked_div_usize, checked_mul_usize, format_i64_stack, format_u64_stack,
    get_checked, get_slice_checked, try_extend_from_slice, try_push,
};
