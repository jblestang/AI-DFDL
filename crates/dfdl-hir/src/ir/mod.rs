//! Compiled High-Level Schema Intermediate Representation (HIR).
//!
//! # Architecture Role
//!
//! Provides the immutable, executable schema graph (`CompiledSchema`, `CompiledTerm`, and
//! resolved DFDL property tables) produced by schema compilation and consumed by both static
//! path validation and Semantic IR (SIR) lowering (`dfdl_sir::semantic`).
//!
//! # Key Invariants
//!
//! - **DOM Independence**: Graph nodes reference one another via dense `NodeId` indices rather
//!   than XML DOM pointers, keeping the representation `no_std`/`alloc`-compatible.
//! - **Scoped Property Resolution**: Format properties are resolved and interned into shared
//!   `ResolvedProperties` instances per term according to DFDL scoping rules.
//! - **Static Path Parity**: Path matching helpers in `path_match` mirror runtime infoset
//!   navigation so compile-time path validation and SIR expression binding agree with runtime.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Structure)
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (Property Scoping Rules)
//! - [DFDL 1.0 §8](https://daffodil.apache.org/docs/dfdl/#_Toc62570094) (Schema Compilation & Validation)
//! - [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132) (Core Representation Properties)

// Required for `alloc` containers in `#![no_std]` builds.
extern crate alloc;

// Shared namespace-aware path step matching and direct-child traversal for HIR and SIR.
pub(crate) mod path_match;
// Static XPath path-target and expression signature validation over `CompiledSchema`.
mod path_validation;
// Pre-compiled DFDL property wrappers (`DfdlProp`) and interned `ResolvedProperties` tables.
mod properties;
// Core HIR graph types (`CompiledSchema`, `CompiledTerm`, `TermKind`, etc.).
pub(crate) mod schema;
// Pure-HIR sequence delimiter encoding compatibility and member warning checks.
pub mod sequence_validation;
// Structural HIR and post-lowering SIR validation routines.
pub mod validation;

// Unit tests covering compiled HIR construction, property resolution, and path validation.
#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests;

// Re-export shared schema IR descriptors, delimiters, facets, and pattern types.
pub use dfdl_sir::common::*;
// Re-export `ResolvedProperties`, `DfdlProp`, and category property sub-structs.
pub use properties::*;
// Re-export the core HIR graph types at `schema::ir` for builder and lowering callers.
pub use schema::{
    CompiledChoice, CompiledElement, CompiledSchema, CompiledSequence, CompiledTerm, CompiledType,
    TermKind,
};
