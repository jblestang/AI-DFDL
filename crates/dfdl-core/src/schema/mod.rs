//! Compiled Schema Intermediate Representation (IR) module.
//!
//! Aligned with DFDL 1.0 §§5–8 semantic model.
//!
//! # Architecture Role
//!
//! Organizes the schema compilation pipeline into layered, `no_std`/`alloc`-compatible
//! representations:
//! - `builder` & `ir`: High-Level Schema IR (HIR) construction and immutable resolved property
//!   graph built from XSD/DFDL schema definitions.
//! - `common`: Neutral value types, pre-compiled ICU patterns, delimiter tables, escape schemes,
//!   and facets shared between HIR and SIR without coupling them.
//! - `semantic`: Semantic IR (SIR) lowering and interned execution plans (`SemanticSchema`,
//!   `TermAnalysis`, `PhysicalCodecPlan`, framing/format/choice/expression pools) consumed
//!   directly by `ParserEngine`, `UnparserEngine`, `PortableValidator`, and `dfdl-jit`.
//! - `types`: Pure structural enums and descriptors (`NodeId`, `LengthKind`, `AlignmentKind`,
//!   `Representation`, `EmptyElementParsePolicy`) imported by all backends.
//!
//! # Feature Gates
//!
//! When the `frontend-hir` feature is enabled, `builder`, `ir`, and `SchemaBuilder` are
//! exposed publicly (marked `#[doc(hidden)]`) for schema frontend crates and integration tests.
//! Otherwise, `builder` and `ir` remain `pub(crate)` so execution backends depend solely on
//! `semantic` and `types`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Structure)
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (Property Scoping Rules)
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Schema Component Validation)
//! - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Compiled Schema Construction)

// HIR builder frontend: public (hidden) when `frontend-hir` is active, crate-internal otherwise.
#[cfg(feature = "frontend-hir")]
#[doc(hidden)]
pub mod builder;
#[cfg(not(feature = "frontend-hir"))]
#[cfg_attr(not(feature = "frontend-hir"), allow(dead_code))]
pub(crate) mod builder;

// Compiled HIR graph and property resolution: public (hidden) under `frontend-hir`, crate-internal otherwise.
#[cfg(feature = "frontend-hir")]
#[doc(hidden)]
pub mod ir;
#[cfg(not(feature = "frontend-hir"))]
#[cfg_attr(not(feature = "frontend-hir"), allow(dead_code))]
pub(crate) mod ir;

/// Shared pre-compiled schema descriptors, patterns, delimiters, and escape schemes.
pub mod common;
/// Lowered Semantic Intermediate Representation (SIR) plans and static term analyses.
#[cfg_attr(not(feature = "frontend-hir"), allow(dead_code))]
pub mod semantic;
/// Pure DFDL enumerations, property wrappers, and node identifiers shared across IR layers and backends.
pub mod types;

// Re-export the HIR builder entry point when `frontend-hir` is enabled.
#[cfg(feature = "frontend-hir")]
#[doc(hidden)]
pub use builder::SchemaBuilder;

// Re-export core Semantic IR (SIR) types for convenient top-level `schema::*` imports.
pub use semantic::{
    BitLengthBounds, EffectFlags, PhysicalCodecPlan, Presence, SemanticSchema, SemanticTerm,
    SemanticTermKind, TermAnalysis,
};
// Re-export foundational schema enums and node IDs used across parsers, unparsers, and validators.
pub use types::{AlignmentKind, EmptyElementParsePolicy, LengthKind, NodeId, Representation};
