//! Bidirectional DFDL execution kernel (parser, unparser, layer, state, and validator engines).
//!
//! Coordinates schema-driven, single-pass streaming parsing, infoset-driven unparsing,
//! pluggable DFDL layer extensions, runtime semantic state tracking, and portable fixed-binary
//! validation under strict `#![no_std]` + `alloc` constraints.
//!
//! # Architecture Role
//!
//! The `kernel` module is the runtime execution layer of `dfdl-core`. It consumes compiled
//! `SemanticSchema` plans produced by `schema::builder` and drives bitwise I/O over
//! `BitReader` / `BitWriter`:
//!
//! ```text
//!                    +------------------+
//!                    |  SemanticSchema  |
//!                    +--------+---------+
//!                             |
//!         +-------------------+-------------------+
//!         |                   |                   |
//!         v                   v                   v
//! +---------------+   +---------------+   +-------------------+
//! | ParserEngine  |   |UnparserEngine |   | PortableValidator |
//! +-------+-------+   +-------+-------+   +---------+---------+
//!         |                   |                     |
//!         +---------+---------+                     |
//!                   |                               |
//!                   v                               v
//!        +--------------------+          +--------------------+
//!        | kernel::shared     |          | kernel::state      |
//!        | kernel::layer      |          | (IndexedValueStore)|
//!        +--------------------+          +--------------------+
//!                   |
//!                   v
//!       BitReader / BitWriter <-> InfosetDocument
//! ```
//!
//! - `parser`: Executes single-pass streaming parsing with Point-of-Uncertainty (`PoU`)
//!   backtracking, framing/alignment, delimiter scanning, assertions/discriminators,
//!   and `inputValueCalc` evaluation, emitting an `InfosetDocument`.
//! - `unparser`: Serializes an `InfosetDocument` back to a bitstream, evaluating
//!   `outputValueCalc`, padding/truncation, nillable representations, hidden-group
//!   reconstruction, and deferred suspension resolution.
//! - `layer`: Defines the `dfdlx:layer` extension trait and registry for stream transforms
//!   (such as checksums, framing, or encoding layers) during parse and unparse.
//! - `state`: Provides `SemanticValueView`, `IndexedValueStore`, and `InfosetBuilderView`
//!   so expression evaluation and dispatch keys share identical semantics across full
//!   infoset parsing and lightweight streaming validation.
//! - `shared`: Houses direction-agnostic primitives (numbers, calendars, delimiters,
//!   framing, rounding, coercion) below both `parser` and `unparser` to avoid cyclic
//!   dependencies.
//! - `validator`: Implements `PortableValidator` for allocation-free-on-healthy-path
//!   fixed-binary structural and XSD validation over `&[u8]`.
//!
//! # Key Invariants
//!
//! - **Panic-free `#![no_std]` + `alloc`**: All production kernel paths avoid panics and
//!   propagate structured `DFDLError` values with explicit `DFDLErrorKind` classifications.
//! - **Fail-fast Semantic IR invariants**: Missing or corrupt compiled plans in
//!   `SemanticSchema` surface immediately as `DFDLErrorKind::InternalInvariant`.
//! - **Byte-aligned charset and bit-order boundaries**: Text charset decoding/encoding and
//!   `dfdl:bitOrder` transitions enforce byte alignment unless bit-level alignment applies.
//! - **Round-trip symmetry and hidden-group isolation**: Hidden elements are stripped from
//!   the public infoset per DFDL 1.0 §14.5 on parse and synthesized via
//!   `dfdl:outputValueCalc` on unparse.
//! - **Bounded speculative backtracking**: Choice branches and optional occurrences bracket
//!   mutations with PoU checkpoints so failed branches leave neither residual infoset nodes
//!   nor stale bitstream offsets.
//!
//! # Execution Flow
//!
//! 1. **Compile**: `SchemaBuilder` lowers schema definitions into a `SemanticSchema` with
//!    precomputed framing, occurrence, validation, statement, and choice-dispatch plans.
//! 2. **Bind**: Callers instantiate `ParserEngine::new(&schema, &mut reader)`,
//!    `UnparserEngine::new(&schema, &mut writer)`, or `PortableValidator::new(&plan, config)`.
//! 3. **Execute**:
//!    - Parsing reads bitwise/text data, resolves PoUs and `inputValueCalc`, runs assertions,
//!      and strips hidden elements before returning `InfosetDocument`.
//!    - Unparsing traverses `InfosetDocument`, reconstructs hidden elements via
//!      `outputValueCalc`, applies padding/nil rules, and drains deferred suspensions.
//!    - Validation checks fixed-binary wires directly against `ValidatorPlan` ops.
//!
//! # Error Classification
//!
//! - `DFDLErrorKind::Parse`: Syntax mismatches, EOF/leftover-data errors, failed assertions,
//!   alignment violations, and exhausted choice PoUs during parsing.
//! - `DFDLErrorKind::Unparse`: Missing `nilValue`, unrepresentable values (such as negative
//!   integers in non-base-10 text), and unsupported dynamic encodings during unparsing.
//! - `DFDLErrorKind::InternalInvariant`: Missing or corrupt compiled Semantic IR plans,
//!   failing fast rather than silently falling back to uncompiled defaults.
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
/// Direction-agnostic helpers shared by `dfdl-parser`, `dfdl-unparser`, expressions, and `dfdl-validator`.
#[doc(hidden)]
pub mod shared;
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

