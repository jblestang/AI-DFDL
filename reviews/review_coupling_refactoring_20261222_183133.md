# Quality Coupling Refactoring Review — AI-DFDL Workspace

- **Timestamp**: `2026-12-22 18:31:33 +0100` (`20261222_183133`)
- **Workspace**: `/Users/jean-baptiste/AI-DFDL` (23 crates)
- **Scope**: 6-wave coupling & encapsulation refactoring (Waves 1–6)

---

## 1. Executive Summary

All 6 refactoring waves completed cleanly with zero public API breakage, zero clippy warnings (`-D warnings`), 12/12 `#![no_std]` crates compiling cleanly with `--no-default-features`, **1,012 passed / 0 failed** workspace tests (excluding `dfdl-tests` and `dfdl-fallback-conformance`), and **0 failed test cases** across the official Apache Daffodil TDML conformance suite (**4,608 passed / 79 XFailed / 0 failed** out of 4,687 cases).

During Wave 4 verification, Cargo hit `ENOSPC` due to stale build caches; removing `target/debug/incremental` (~8.7 GB) and `target/llvm-cov-target` (~4.1 GB) freed ~12.8 GB (leaving 13 GiB available).

---

## 2. Before vs. After Coupling Metrics

| Metric | Before | After | Delta |
|---|---:|---:|---:|
| `dfdl-sir` `#[doc(hidden)]` attributes | `72` (25 on `SemanticSchema` fields) | `49` (0 on `SemanticSchema` fields) | **-23** (`-25` field backdoors, `+2` helper methods) |
| Dual-path `dfdl_core::{error,types,limits}` in `dfdl-sir` | `49` | **`0`** | **-49** |
| Dual-path `dfdl_core::{error,types,limits}` in `dfdl-kernel` | `4` | **`0`** | **-4** |
| Dual-path `dfdl_core::{error,types,limits}` in `dfdl-expression` | `62` | **`0`** | **-62** |
| Dual-path `dfdl_core::{error,types,limits}` in `dfdl-hir` | `16` | **`0`** | **-16** |
| Dual-path `dfdl_core::infoset` in `dfdl-sir` | `43` | **`0`** | **-43** |
| Dual-path `dfdl_core::infoset` in `dfdl-kernel` | `34` | **`0`** | **-34** |
| `dfdl_core::infoset` in `dfdl-expression` / `dfdl-hir` | `11` / `1` | `8` / `1` (core-owned `InfosetBuilder`, `InfosetDocumentQueryExt`, `tree::query` only) | `-3` non-core |
| `ParserEngine` flat fields (`pub(crate)`) | `36` (`35`) | `30` (`29`) | **-6** |
| `UnparserEngine` flat fields (`pub(crate)`) | `37` (`35`) | `33` (`31`) | **-4** |
| Real-code intra-crate SCCs in `dfdl-regex` | `['compiler', 'vm']` | **`[]`** | **Eliminated** |
| Real-code intra-crate SCCs in `dfdl-infoset` | `['calendar', 'iso_calendar', 'value']` | **`[]`** | **Eliminated** |
| Real-code intra-crate SCCs in `dfdl-xml` | `[]` (doc-comment ref only) | **`[]`** | Unchanged |
| `EncodingKind::Utf16Be \| Utf16Le` pairs outside `dfdl-encodings` | Scattered across 7 crates | `2` | Consolidated |

> **Follow-up observation (outside Wave 1–6 scope)**: The post-refactoring module SCC scan also detected `['builder', 'ir', 'properties']` in `dfdl-hir`. It was intentionally not modified here to keep changes surgical and within the approved plan; consider addressing it in a future `dfdl-hir`-scoped pass.

---

## 3. Wave-by-Wave Change Log

### Wave 1 — Centralize `EncodingKind` Predicates
- Added `const fn` family/width/endianness predicates on `EncodingKind` in [kind.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-encodings/src/kind.rs) (`is_utf16`, `is_ucs2`, `is_utf16_or_ucs2`, `is_utf32`, `is_big_endian_multibyte`, `is_fixed_utf16`), reusing the existing `code_unit_bytes(self) -> Option<usize>` (removed duplicate definition discovered during compilation) and `is_variable_width_with_utf16`.
- Replaced duplicated `Utf16Be | Utf16Le` / `Utf32Be | Utf32Le` match arms across `dfdl-expression`, `dfdl-kernel`, `dfdl-schema`, `dfdl-parser`, and `dfdl-unparser`, including [lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/lib.rs) (3 locations), [encoding_helpers.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/element/text/encoding_helpers.rs) (using `match` for `const fn` compatibility), [nil.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/element/occurrence/nil.rs), and removed unused `TextTrimKind` import in [prefix.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/element/checks/prefix.rs).
- Added unit test `kind_predicate_tests::test_encoding_kind_predicates`.

### Wave 2 — Centralize `PrefixLengthDescriptor` Resolvers
- Added 6 `effective_*` resolver methods on `PrefixLengthDescriptor` in [enums.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/common/enums.rs) (`effective_alignment_kind`, `effective_alignment_bits`, `effective_decimal_separator`, `effective_grouping_separator`, `effective_trim_kind`, `effective_check_policy`) with unit test `prefix_descriptor_resolver_tests::test_prefix_length_descriptor_effective_resolvers`.
- Migrated all call sites in [prefix.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/element/checks/prefix.rs) and [prefix.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/framing/prefix.rs).

### Wave 3 — Eliminate Dual-Path Facade Bypasses
- Migrated `dfdl_core::error::`, `dfdl_core::limits::`, `dfdl_core::types::<types-owned>`, and `dfdl_core::infoset::<infoset-owned>` imports directly to `dfdl_types::` and `dfdl_infoset::` across 44 files in `dfdl-sir`, `dfdl-kernel`, `dfdl-expression`, and `dfdl-hir`.
- Split the 3 mixed brace imports in [path_match.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/path_match.rs), [value_length.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-expression/src/value_length.rs), and [lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-expression/src/lib.rs), and moved path-AST imports (`InfosetPath`, `PathAxis`, `PathStep`, `StepTarget`) to `dfdl_core::expr::path::` across 21 files.
- Kept core-owned `InfosetBuilder`, `InfosetDocumentQueryExt`, and `tree::query::*` on `dfdl_core::infoset`.

### Wave 4 — Close `SemanticSchema`'s 25 `#[doc(hidden)] pub` Field Backdoors
- Added documented `pub struct SemanticSchemaParts` and `SemanticSchema::from_parts(parts)` in [mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/lowering/mod.rs); `from_parts` computes `direct_arena_parse` and `direct_arena_unparse` capability bits by construction.
- Converted all 25 `#[doc(hidden)] pub` fields on `SemanticSchema` to `pub(crate)` (removing `#[doc(hidden)]`) and re-exported `SemanticSchemaParts` in [mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/mod.rs).
- Added `#[doc(hidden)] pub fn push_warning` and `#[doc(hidden)] pub fn into_warnings` in [queries.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/lowering/queries.rs) (reusing existing `expr_inventory(&self)` and `warnings(&self)`), plus unit test `semantic_schema_parts_tests::test_semantic_schema_from_parts_and_accessors`.
- Updated external call sites in [mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/lowering/mod.rs) (removed redundant `arena_eligibility` import and post-hoc mutation), [invariants.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/lowering/invariants.rs), and [mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/ir/path_validation/mod.rs).

### Wave 5 — Encapsulate `ParserEngine` and `UnparserEngine` Mutable State
- In [lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/lib.rs), introduced `ParseDiagnostics`, `DelimiterScope`, and `PouTracker` (gating test-only `as_slice()` with `#[cfg(test)]`), replacing 9 flat fields on `ParserEngine` across 25 files. Preserved `ParseCheckpoint` / `PouToken` / `RollbackMode` semantics verbatim. Added `state_substruct_tests::test_parser_state_substructs`.
- In [lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/lib.rs), introduced `UnparseDiagnostics` and `FusedExecTelemetry`, replacing 6 flat fields on `UnparserEngine` across 10 files (leaving `DirectArenaUnparser`'s own `fused_sequence_hits` / `force_general_exec` fields untouched in [arena.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/arena.rs)). Added `state_substruct_tests::test_unparser_state_substructs`.

### Wave 6 — Break Real Intra-Crate Module SCCs
- `dfdl-regex`: Moved `DEFAULT_MAX_BACKTRACK_FRAMES` and `DEFAULT_MAX_UNDO_ENTRIES` into [compiler.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/compiler.rs) and re-exported them from [vm.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/vm.rs), breaking `compiler ↔ vm` while preserving `vm::DEFAULT_*` paths.
- `dfdl-infoset`: Extracted `DfdlSimpleType` and its pure `const fn` methods (`xsd_name`, `display_name`, `is_numeric`) into [simple_type.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-infoset/src/simple_type.rs), declared `pub mod simple_type;` in [lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-infoset/src/lib.rs), re-exported `DfdlSimpleType` in [value.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-infoset/src/value.rs), and switched [iso_calendar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-infoset/src/iso_calendar.rs) to `crate::simple_type::DfdlSimpleType`, breaking `calendar ↔ iso_calendar ↔ value`. Added `simple_type::tests::test_simple_type_metadata`.

---

## 4. Architectural Decision Note — `ExprContext`

`ExprContext` in `dfdl-expression` (`crates/dfdl-expression/src/context/mod.rs`) was intentionally left unchanged because `dfdl-expression` already sits directly on the Main Sequence (`D=0.05`, `A=0.40`, `I=0.55`) with **0 intra-crate module SCCs** and clean dependency boundaries. Splitting it further would add churn without improving stability or eliminating coupling defects.

---

## 5. Verification Evidence

| Gate | Command | Result |
|---|---|---|
| `no_std` (12 crates) | `cargo check -p dfdl-xml -p dfdl-encodings -p dfdl-regex -p dfdl-types -p dfdl-infoset -p dfdl-io -p dfdl-core -p dfdl-sir -p dfdl-kernel -p dfdl-expression -p dfdl-parser -p dfdl-unparser --no-default-features` | **PASS** (`exit 0`, 0 warnings) |
| Workspace Clippy | `cargo clippy --workspace --all-targets -- -D warnings` | **PASS** (`exit 0`, 0 warnings) |
| Workspace Tests (excl. `dfdl-tests`, `dfdl-fallback-conformance`) | `cargo test --workspace --exclude dfdl-tests --exclude dfdl-fallback-conformance` | **PASS** (`1,012 passed, 0 failed, 7 ignored`) |
| Apache Daffodil Official TDML Suite | `cargo test -p dfdl-tests test_apache_daffodil_official_tdml_suite -- --nocapture` | **PASS** (`190` files, `188` suites executed, `2` malformed skipped; **`4,608 passed (98.3%) / 79 XFailed (1.7%) / 0 failed (0.0%)`**) |
| Repo Context Graph | `graft build` | **PASS** (`8,114 nodes, 14,834 edges, 510 cards`) |

---

## 6. Multi-Domain Review Remarks

### Rust Architecture & Encapsulation
- **Strength**: `SemanticSchema`'s invariants (direct-arena capability bits) are now enforced at construction time via `SemanticSchema::from_parts`, preventing external callers from constructing inconsistent schemas or mutating pools post-lowering.
- **Strength**: `dfdl-sir`, `dfdl-kernel`, `dfdl-expression`, and `dfdl-hir` no longer bypass direct crate boundaries through `dfdl_core::{error,types,limits}`; `dfdl-sir` and `dfdl-kernel` have zero `dfdl_core::infoset` references.
- **Remark (Low)**: `dfdl-hir` still reports a 3-module cycle `['builder', 'ir', 'properties']` (pre-existing). Scheduling a small follow-up extraction would make all major crates acyclic at top-level module granularity.
- **Remark (Low)**: `2` `EncodingKind::Utf16Be | Utf16Le` match arms remain outside `dfdl-encodings` (e.g., where specialized control-flow matching is used); acceptable and minimal.

### DFDL 1.0 Conformance & Backtracking Safety
- **Strength**: `ParseCheckpoint` / `PouToken` / `RollbackMode` watermarks and `UnparseCheckpoint` rollback paths map 1-to-1 onto `diagnostics`, `delim_scope`, and `pou` sub-structs with no behavioral drift (confirmed by all 4,687 TDML cases with 0 failures and all parser/unparser checkpoint unit tests).
- **Strength**: Sub-engine isolation (`ParserEngine` layer execution and `UnparserEngine` prefix scratch passes) explicitly clones/resets each cohesive sub-struct, making state leakage harder during future edits.

### `#![no_std]` / Panic-Free / Lint Compliance
- **Strength**: All new modules (`simple_type.rs`) and helpers use `core::`/`alloc::` exclusively, carry complete rustdoc comments (`#![warn(missing_docs)]`), and pass strict workspace Clippy denies (`unwrap_used`, `expect_used`, `panic`, `indexing_slicing`, `arithmetic_side_effects`).
- **Strength**: Used `match` instead of `Option::unwrap_or` inside `const fn fill_unit_bytes` to preserve stable Rust `const fn` compatibility.
- **Note**: TDML summary reflects `4,608 passed / 79 XFailed / 0 failed` (total `4,687`) on this 23-crate workspace split; all 0 failures verified.
