//! `dfdl-sir`: Compiled DFDL 1.0 Semantic Intermediate Representation (SIR).
//!
//! Aligned with DFDL 1.0 §§5–8 semantic model.
//!
//! Extracted from `dfdl-core` so downstream crates (`dfdl-validator`, `dfdl-jit`,
//! `dfdl-payload-generator`, `dfdl-schema`, etc.) depend on pure compiled IR plans without
//! pulling in runtime ICU/jiff calendar and number formatters (`dfdl-kernel`).
//!
//! # Architecture Role
//!
//! - `common`: Neutral value types, pre-compiled ICU patterns, delimiter tables, escape schemes,
//!   facets, and `schema`-typed property parsers shared between HIR and SIR.
//! - `semantic`: Lowered Semantic IR (SIR) plans (`SemanticSchema`, `TermAnalysis`,
//!   `PhysicalCodecPlan`, framing/format/choice/expression pools) consumed directly by
//!   `dfdl-parser`, `dfdl-unparser`, `dfdl-validator`, and `dfdl-jit`.
//! - `types`: Pure structural enums and descriptors (`NodeId`, `LengthKind`, `AlignmentKind`,
//!   `Representation`, `EmptyElementParsePolicy`) imported by all backends.
//!
//! # Key Invariants
//!
//! - Zero `unsafe` code anywhere in the crate (`#![forbid(unsafe_code)]`).
//! - `#![no_std]` compatible by default, requiring only `core` and `alloc`.
//! - Zero runtime dependency on `icu_*`, `jiff`, or `dfdl-kernel`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Structure)
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (Property Scoping Rules)
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Schema Component Validation)
//! - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Compiled Schema Construction)

#![cfg_attr(not(any(feature = "std", test)), no_std)]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

/// Shared pre-compiled schema descriptors, patterns, delimiters, escape schemes, and property parsers.
pub mod common;
/// Lowered Semantic Intermediate Representation (SIR) plans and static term analyses.
pub mod semantic;
/// Pure DFDL enumerations, property wrappers, and node identifiers shared across IR layers and backends.
pub mod types;

// Re-export core Semantic IR (SIR) types for convenient top-level `dfdl_sir::*` imports.
pub use common::{parse_binary_float_rep, validate_binary_calendar_pattern};
pub use semantic::{
    BitLengthBounds, EffectFlags, PhysicalCodecPlan, Presence, SemanticSchema, SemanticTerm,
    SemanticTermKind, TermAnalysis,
};
// Re-export foundational schema enums and node IDs used across parsers, unparsers, and validators.
pub use types::{AlignmentKind, EmptyElementParsePolicy, LengthKind, NodeId, Representation};
