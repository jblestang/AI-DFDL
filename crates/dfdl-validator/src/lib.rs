//! Portable, allocation-free-on-healthy-path fixed-binary streaming validator (Gate 7A).
//!
//! Compiles a `CapabilityReport`-checked validation plan (`ValidatorPlan`) from Semantic IR
//! (`SemanticSchema`) metadata and executes checked fixed-binary structural, representation
//! (`dfdlx:repType`), choice-dispatch, and XSD logical validation checks directly over `&[u8]`
//! without allocating an infoset tree.
//!
//! # Architecture Role
//!
//! This module forms the streaming validation kernel for schemas satisfying
//! `BackendProfile::PortableBinaryValidator`:
//!
//! - `plan` compiles a `SemanticSchema` into a flat, branch-structured `ValidatorPlan` with
//!   statically resolved bit offsets, `ValueSlotId` bindings for `choiceDispatchKey` inputs,
//!   and bit-skipping coalescing for unreferenced, unconstrained fixed fields.
//! - `engine` executes a compiled `ValidatorPlan` via `PortableValidator` using a preallocated
//!   `IndexedValueStore` and bounded `ValidationIssue` buffer (`ValidatorConfig`).
//!
//! # Key Invariants
//!
//! - **Zero steady-state heap allocation**: Healthy-path validation performs no heap allocations
//!   after `PortableValidator::new` preallocates slot and diagnostic storage.
//! - **Normative vs. XSD diagnostic separation**: Framing, truncation, choice-dispatch,
//!   `dfdlx:repValues`, boolean representation, and `US-ASCII` violations abort immediately as
//!   `ProcessingFailure`, whereas XSD `fixed`, `enumeration`, and numeric range facet mismatches
//!   emit configurable `ValidationIssue` diagnostics and continue validating.
//! - **Bit-accurate checked cursor**: All bit offsets and spans use overflow-checked arithmetic
//!   so malformed lengths or truncated slices fail deterministically without panicking.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (Simple Types)
//! - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) (Processing Errors)
//! - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) (Validation Errors)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Byte Order and Bit Order)
//! - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (Choice Dispatch Key)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Constraining Facets)

#![cfg_attr(not(any(feature = "std", test)), no_std)]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;
/// Runtime execution engine (`PortableValidator`), failure types, outcomes, and configuration.
pub mod engine;
/// Zero-allocation stack bytecode mini-VM for IPS v2 dynamic bounds and predicates.
pub mod expr;
/// Unified 100%-DFDL protocol-inspection facade combining IPS v2 compiled plans with `ParserEngine` fallbacks.
#[cfg(feature = "inspector")]
pub mod inspector;
/// Cursor-relative IPS v2 protocol-inspector plan compiler (`ValidatorPlan::compile_protocol_inspector`).
mod inspector_plan;
/// Compile-time `ValidatorPlan` builder lowering `SemanticSchema` into `ValidatorOp` sequences.
pub mod plan;

/// Unit and integration tests covering plan compilation, bit framing, facets, and choice rollback.
#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests;

// Re-export runtime execution types at the `validator` module root for downstream callers.
pub use engine::{
    PortableValidator, ProcessingFailure, ProcessingFailureKind, ValidationOutcome,
    ValidatorConfig, DEFAULT_MAX_DYNAMIC_BITS, DEFAULT_MAX_DYNAMIC_OCCURS,
};
// Re-export mini-VM expression IR for IPS v2 plans.
pub use expr::{SlotExpr, SlotExprOp, MAX_EXPR_STACK};
// Re-export unified 100%-DFDL IPS facade.
#[cfg(feature = "inspector")]
pub use inspector::{InspectorBackend, ProtocolInspector};
// Re-export plan compilation IR types at the `validator` module root.
pub use plan::{
    AsciiFacetSpec, ChoiceBranchOps, ChoiceTagSource, CursorChoiceBranch, ScalarCheckOp,
    ScalarConst, ScalarRange, ValidatorOp, ValidatorPlan, WireKind,
};
