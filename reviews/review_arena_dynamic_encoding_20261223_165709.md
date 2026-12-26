# Multi-Domain Code Review: Direct-Arena Dynamic Framing Hardening

- **Date:** 2026-12-23 (`20261223_165709`)
- **Branch:** `chore/remove-unused-crates` (uncommitted workspace containing concurrent bytecode VM work)
- **Domains:** Rust & Type Safety, Compiler/IR Design, DFDL 1.0 Semantics, Safety

## 1. Summary of Changes

1. **`crates/dfdl-sir/src/semantic/arena_eligibility.rs`:**
   - `static_ascii_initiator`: Inside `DelimiterKind::Static(id)`, now rejects `term.framing.has_dynamic_encoding` alongside `term.framing.ignore_case` before consulting `schema.encoding(term.framing.encoding_id)`, preventing a placeholder `encoding_id` from being misread as a static single-byte encoding.
   - `framing_and_exprs_ok`: Added `|| f.has_dynamic_encoding || f.has_dynamic_byte_order || f.has_dynamic_length` to the `FramingPlan` rejection guard, mirroring `check_common_term` in `crates/dfdl-sir/src/semantic/capability.rs:840-865` even when no `TermExprPlan` entry is attached.
   - `has_dot_pattern_discriminator_only`: When `require_single_byte_encoding` is `true`, now also requires `!term.framing.has_dynamic_encoding` before matching `schema.encoding(term.framing.encoding_id)`.

2. **`crates/dfdl-sir/src/semantic/lowering/verify.rs`:**
   - Added unit test `test_direct_arena_rejects_dynamic_framing_flags` covering:
     - Baseline binary `UnsignedByte` element with `expr_plan_id: None` remaining eligible for both `compute_direct_arena_parse` and `compute_direct_arena_unparse`.
     - `has_dynamic_encoding = true` disqualifying both directions and failing `verify_self_invariants()` if either `DIRECT_ARENA_PARSE` or `DIRECT_ARENA_UNPARSE` is forced.
     - `static_ascii_initiator` returning `Some(b"A")` with static encoding and `None` when `has_dynamic_encoding = true`.
     - `has_dynamic_byte_order = true` and `has_dynamic_length = true` disqualifying both directions.
   - Replaced initial `let Some(...) else { panic!(...) }` test assertions with `.and_then(...)` to satisfy workspace `-D clippy::panic`.

## 2. Verification Results

All commands ran with `CARGO_INCREMENTAL=0`:

| Check | Result |
| --- | --- |
| `cargo clippy -p dfdl-sir --all-targets -- -D warnings` | Pass (0 warnings) |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p dfdl-sir --no-deps` | Pass (0 warnings) |
| `cargo check --no-default-features -p dfdl-sir` | Pass |
| `cargo check --no-default-features -p dfdl-hir` | Pass |
| `cargo test -p dfdl-sir` | Pass (`20 passed; 0 failed`) |
| `graft build` | Pass (`8406` nodes, `15398` edges) |
| `cargo fmt --all -- --check` | Failed on pre-existing/concurrent formatting diffs outside our edits (including `arena_eligibility.rs:1129` `subtree_supports_direct_arena_parse` and multiple files across `dfdl-expression`, `dfdl-hir`, `dfdl-unparser`, `verify.rs:1305`) |
| `cargo clippy --workspace --all-targets -- -D warnings` | Blocked by compile errors in concurrent untracked `crates/dfdl-parser/src/bytecode_vm.rs` (13 errors) and `crates/dfdl-unparser/src/bytecode_vm.rs` (11 errors); `dfdl-sir` passed cleanly |
| `cargo doc --workspace --no-deps` | Not reached (blocked by the same `bytecode_vm.rs` compile errors) |
| `dfdl-tests` TDML suite | Not reached (blocked by the same `bytecode_vm.rs` compile errors) |

## 3. Notes & Follow-Up

- Re-run workspace `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps`, and `cargo test -p dfdl-tests --release --lib tests::tdml_core::test_apache_daffodil_official_tdml_suite -- --exact` once the concurrent `bytecode_vm.rs` changes compile cleanly.
- No `unsafe` code introduced; `#![no_std]` + `alloc` preserved.
