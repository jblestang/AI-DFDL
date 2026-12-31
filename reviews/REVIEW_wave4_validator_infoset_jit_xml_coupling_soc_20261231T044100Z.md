# Multi-Domain Review — Wave 4 (`dfdl-validator`, `dfdl-infoset`, `dfdl-jit`, `dfdl-xml`, `dfdl-payload-generator`)

- **Date (UTC):** 2026-12-31T04:41:00Z
- **Scope:** `crates/dfdl-validator`, `crates/dfdl-infoset`, `crates/dfdl-jit`, `crates/dfdl-xml`, `crates/dfdl-payload-generator` (confirmed already clean)
- **Constraints checked:** `#![no_std]` + `alloc` (core crates), `#![forbid(unsafe_code)]` (all except `dfdl-jit`), `#![warn(missing_docs)]` / `#![deny(missing_docs)]` (`dfdl-jit`), zero new `#[allow(...)]` in prod, 100% public API preserved, root `Cargo.toml` untouched.

## Changes Executed

### `dfdl-validator`
- **Feature-gated `inspector` behind default-enabled `inspector = ["dep:dfdl-parser"]`** in `Cargo.toml` and `src/lib.rs`:
  - `default = ["inspector"]` keeps 100% backwards compatibility for all downstream callers (`dfdl-schema`, `dfdl-benchmark`, `dfdl-tests`).
  - `--no-default-features` now compiles and tests `dfdl-validator` cleanly **without** pulling in `dfdl-parser` as a runtime dependency (`dfdl-parser` added under `[dev-dependencies]` for parity unit tests; `inspector_v2` gated via `required-features = ["inspector"]`).
- Split `src/engine.rs` (1,511 code LOC) → `src/engine/{mod,fixed,cursor,scalar}.rs`:
  - `exec_ops`: `7p → 4p` via `FixedExecCtx`.
  - `exec_scalar`: `6p → 3p` via `ScalarExecCtx`.
- Split `src/plan.rs` (1,383 code LOC) → `src/plan/{mod,lower,scalar}.rs`.
- Bundled `src/inspector_plan.rs::lower_inspector_simple` (`6p → 2p` via `SimpleLowerSpec`).
- Boosted documentation ratio from **`0.286` → `0.342`** (now above the 1/3 threshold, so **23/23 original workspace crates** meet the ≥ 0.333 bar!).

### `dfdl-infoset`
- Split `src/arena.rs` (1,842 code LOC, 3,488 total) → `src/arena/{mod,ops,codec,tests}.rs`.
  - Preserved all compile-time layout assertions (`size_of::<ArenaNode>() == 64`, `!needs_drop::<ArenaNode>()`), `ARENA_NONE`, and `pub use codec::InfosetArenaSource;`.
  - Preserved the pre-existing `#[allow(clippy::unwrap_used)]` on `#[cfg(test)] mod tests;` only (zero new `#[allow(...)]` in prod).

### `dfdl-jit`
- Split `src/layout.rs` (1,363 code LOC, `flatten_term` 889 lines) → `src/layout/{mod,validate,flatten}.rs`.
  - Decomposed `flatten_term` into cohesive private helpers: `flatten_sequence`, `flatten_element`, and `flatten_choice`.
  - Zero `unsafe` blocks modified. Added missing doc comment on `MAX_JIT_RECORD_BYTES` (`#![deny(missing_docs)]`).

### `dfdl-xml`
- Split `src/reader.rs` (1,245 code LOC, `next_event` 548 lines) → `src/reader/{mod,entities,events}.rs`.
  - Preserved existing `src/reader_tests.rs` untouched via `#[path = "../reader_tests.rs"] mod tests;`.
  - Decomposed `next_event` into `handle_declaration_token`, `handle_attribute_token`, `handle_element_end_token`, and `handle_pi_token`.
  - Fixed 5 `clippy::needless_return` warnings produced by extracting arms into tail-expression methods.

### `dfdl-payload-generator`
- Confirmed `crates/dfdl-payload-generator/Cargo.toml` already keeps `dfdl-hir` strictly under `[dev-dependencies]` (zero prod coupling to `dfdl-hir`).

## Multi-Domain Review Findings

| Domain | Assessment | Remarks |
|---|---|---|
| Architecture & Coupling | Strong | `dfdl-validator` can now drop the `dfdl-parser` dependency under `--no-default-features` while preserving default behavior. All 23 original crates have **0 files > 1,300 prod code LOC**. |
| Rust / `#![no_std]` | Strong | Zero `std` leakage; `#![no_std]` verified on `dfdl-validator`, `dfdl-infoset`, and `dfdl-xml` via `--no-default-features`. |
| Safety & Memory Layout | Strong | `ArenaNode` 64-byte compile-time assert preserved; `dfdl-jit` `unsafe` untouched; anti-XXE / anti-DoS checks untouched in `dfdl-xml` and `dfdl-validator`. |
| Documentation | Strong | `dfdl-validator` doc ratio lifted `0.286 → 0.342`; 23/23 workspace crates ≥ 0.333. |

## Verification Results
- Verified via chained suite (clippy `--all-targets`, `--no-default-features`, `--all-features`, `cargo test`, `cargo check --workspace --all-targets`, and `git status --short -- Cargo.toml` empty). See final turn summary for exact pass counts from `task-5340`.
