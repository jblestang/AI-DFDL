//! Compiled Schema Semantic Intermediate Representation (SIR) module.
//!
//! Aligned with DFDL 1.0 §§5–8 semantic model.
//!
//! Compile-time HIR construction (`SchemaBuilder`, `CompiledSchema`, `CompiledTerm`,
//! `ResolvedProperties`, static path validation, and `SemanticLowerer`) lives in `dfdl-hir`.
//!
//! # Architecture Role
//!
//! - `common`: Neutral value types, pre-compiled ICU patterns, delimiter tables, escape schemes,
//!   and facets shared between HIR and SIR without coupling them.
//! - `semantic`: Lowered Semantic IR (SIR) plans (`SemanticSchema`, `TermAnalysis`,
//!   `PhysicalCodecPlan`, framing/format/choice/expression pools) consumed directly by
//!   `ParserEngine`, `UnparserEngine`, `PortableValidator`, and `dfdl-jit`.
//! - `types`: Pure structural enums and descriptors (`NodeId`, `LengthKind`, `AlignmentKind`,
//!   `Representation`, `EmptyElementParsePolicy`) imported by all backends.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Structure)
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (Property Scoping Rules)
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Schema Component Validation)
//! - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Compiled Schema Construction)

/// Shared pre-compiled schema descriptors, patterns, delimiters, and escape schemes.
pub mod common;
/// Lowered Semantic Intermediate Representation (SIR) plans and static term analyses.
pub mod semantic;
/// Pure DFDL enumerations, property wrappers, and node identifiers shared across IR layers and backends.
pub mod types;

// Re-export core Semantic IR (SIR) types for convenient top-level `schema::*` imports.
pub use semantic::{
    BitLengthBounds, EffectFlags, PhysicalCodecPlan, Presence, SemanticSchema, SemanticTerm,
    SemanticTermKind, TermAnalysis,
};
// Re-export foundational schema enums and node IDs used across parsers, unparsers, and validators.
pub use types::{AlignmentKind, EmptyElementParsePolicy, LengthKind, NodeId, Representation};
