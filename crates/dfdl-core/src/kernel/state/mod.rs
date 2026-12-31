//! Runtime semantic value-state abstractions decoupling live semantic execution state
//! from output tree materialization (`InfosetBuilder` / `InfosetDocument`).
//!
//! # Architecture Role
//!
//! During DFDL schema compilation and execution, expressions such as `dfdl:choiceDispatchKey`,
//! `dfdl:occursCount`, discriminators, and length expressions often depend only on scalar values
//! already parsed earlier in the input stream. Both `IndexedValueStore` (preallocated slot
//! storage with bounded undo-log rollback for fast streaming validation) and `InfosetBuilderView`
//! (a read-only tree-backed adapter for the general infoset parser) implement `SemanticValueView`.
//! Shared expression helpers such as `read_dispatch_int_key` and `read_non_negative_usize`
//! therefore execute identically across streaming validation and full infoset construction.
//!
//! # Key Invariants
//!
//! - **Zero heap reallocation (`RT-02`)**: `IndexedValueStore` preallocates all internal vectors
//!   from `StoreLimits` at construction time; mutations check capacity before writing so errors
//!   (`JournalExhausted`, `ScopeDepthExhausted`, `ScopeSavedExhausted`, `TxDepthExhausted`) leave
//!   state untouched without growing heap buffers.
//! - **Capability-token isolation (`RT-01`, `RT-05`)**: `ScopeToken` and `SemanticCheckpoint` are
//!   move-only tokens stamped with `(store_id, generation)` to reject stale post-reset tokens,
//!   cross-store tokens, and out-of-order (non-LIFO) pops, commits, or rollbacks.
//! - **Occurrence scope isolation (`RT-03`)**: `push_scope` / `pop_scope` isolate repeated array
//!   or group occurrences via `scope_saved`, preventing stale reads from an earlier occurrence
//!   while retaining `occursIndex` provenance in `BoundSlotReading`.
//! - **Speculative backtracking**: `checkpoint`, `commit`, and `rollback` manage nested DFDL
//!   Points of Uncertainty by journaling slot writes and scope pushes in a bounded undo log.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) — DFDL Infoset
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) — Points of Uncertainty
//! - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) — Choice Dispatch Key
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) — Arrays and Optional Elements
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) — DFDL Expression Language
//! - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) — DFDL Path Expressions

pub mod indexed_store;
pub mod infoset_views;
pub mod view;

pub use indexed_store::{IndexedValueStore, ScopeToken, SemanticCheckpoint};
pub use infoset_views::{InfosetArenaView, InfosetBuilderView, SlotBinding};
pub use view::{
    read_dispatch_int_key, read_non_negative_usize, BoundSlotReading, CompactScalar, ScopeId,
    SemanticValueView, SlotError, SlotScopeFilter, SlotValue, StoreLimits, ValueSlotId,
};
