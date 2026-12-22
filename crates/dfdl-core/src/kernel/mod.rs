//! Runtime kernel contracts and shared execution primitives.
//!
//! Hosts the pluggable `dfdlx:layer` extension trait/registry, runtime semantic value-state
//! abstractions, `ValidationMode`, and direction-agnostic runtime primitives consumed by the
//! sibling engine crates (`dfdl-parser`, `dfdl-unparser`, `dfdl-validator`, and `dfdl-expression`)
//! under strict `#![no_std]` + `alloc` constraints.
//!
//! # Architecture Role
//!
//! - `layer`: Defines the `dfdlx:layer` extension trait and registry for stream transforms
//!   (such as checksums, framing, or encoding layers) during parse and unparse.
//! - `state`: Provides `SemanticValueView`, `IndexedValueStore`, and `InfosetBuilderView`
//!   so expression evaluation and dispatch keys share identical semantics across full
//!   infoset parsing (`dfdl-parser`) and lightweight streaming validation (`dfdl-validator`).
//! - `ValidationMode`: Selects validation strength (`Off`, `Limited`, `Full`) across engines.
//!
//! # Key Invariants
//!
//! - **Panic-free `#![no_std]` + `alloc`**: All production kernel paths avoid panics and
//!   propagate structured `DFDLError` values with explicit `DFDLErrorKind` classifications.
//! - **Engine decoupling**: Direction-agnostic runtime primitives live in `dfdl-kernel`, and
//!   concrete parser (`dfdl-parser`), unparser (`dfdl-unparser`), and portable validator
//!   (`dfdl-validator`) engines live in sibling crates above this layer.
//!
//! # Target Environment
//!
//! All modules under `kernel` compile cleanly under `#![no_std]` with `alloc`, avoiding
//! `std`-only synchronization, I/O, or formatting dependencies.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Overview of Parsing and Unparsing)
//! - [DFDL 1.0 §9.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570104) (Parsing Overview)
//! - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Processing Errors)
//! - [DFDL 1.0 §9.4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570124) (Unparsing Overview)
//! - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Unparser Suspensions)
//! - [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132) (Syntax and Representation Basics)
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Encoding, Byte Order, and Bit Order)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing, Alignment, Delimiters, and Length)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated Values)

/// DFDL `dfdlx:layer` extension trait, context types, and runtime layer registry.
///
/// Supports pluggable pre-parse and post-unparse byte-stream transformations
/// without hardcoding format-specific transforms inside `ParserEngine` or `UnparserEngine`.
pub mod layer;
/// Runtime semantic value-state abstractions (`SemanticValueView` and slot storage).
///
/// Decouples expression lookup and choice-dispatch key resolution from concrete
/// infoset tree storage, enabling both full parsing and zero-allocation validation.
pub mod state;

/// DFDL validation mode controlling schema facet and type checking during parsing and unparsing.
///
/// # Normative References
/// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130) (Validation)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ValidationMode {
    /// Validation is disabled (default); XML Schema facet mismatches do not produce diagnostics.
    #[default]
    Off,
    /// Limited validation checking DFDL simple-type facets (`minInclusive`, `pattern`, `enumeration`, etc.).
    Limited,
    /// Full XML Schema validation checking facets as well as structural constraints.
    Full,
}

/// Re-export runtime value-state traits, slot identifiers, scope tokens, and error types:
/// - `SemanticValueView` and `InfosetBuilderView` / `IndexedValueStore` implementations;
/// - `ValueSlotId`, `ScopeId`, `ScopeToken`, `SlotBinding`, and `SlotScopeFilter` for scoped lookup;
/// - `CompactScalar`, `SlotValue`, `BoundSlotReading`, `SemanticCheckpoint`, `StoreLimits`, and `SlotError`;
/// - `read_dispatch_int_key` and `read_non_negative_usize` for expression-driven dispatch/lengths.
pub use state::{
    read_dispatch_int_key, read_non_negative_usize, BoundSlotReading, CompactScalar,
    IndexedValueStore, InfosetBuilderView, ScopeId, ScopeToken, SemanticCheckpoint,
    SemanticValueView, SlotBinding, SlotError, SlotScopeFilter, SlotValue, StoreLimits,
    ValueSlotId,
};
