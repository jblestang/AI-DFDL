# Review: Per-Crate READMEs

- **Date:** 2026-12-22 19:41:04
- **Scope:** 22 newly created `crates/*/README.md` files (`crates/dfdl-payload-generator/README.md` already existed and was left untouched).
- **Reviewers (domain perspectives):** Rust / Cargo packaging, DFDL 1.0 specification accuracy, workspace architecture & documentation consistency.

## Findings & Resolution

1. **Visibility accuracy — `crates/dfdl-dump/README.md` (fixed)**
   - `FilesystemResolver` is a private struct in `crates/dfdl-dump/src/lib.rs:382`. Updated the API bullet to describe it as `(backed by internal FilesystemResolver)`.
2. **Defining-crate attribution — `crates/dfdl-validator/README.md` (fixed)**
   - `ValidationIssue` is defined in `dfdl_sir::semantic` and imported by `crates/dfdl-validator/src/engine.rs:74`. Qualified it as `dfdl_sir::semantic::ValidationIssue` in the `engine` bullet.
3. **Architecture & stale-doc hygiene (verified clean)**
   - Avoided copying stale doc-comment paths from `dfdl-parser` (`crates/dfdl-core/src/kernel/parser`) and `dfdl-hir` (`dfdl-core's lowered Semantic IR`); READMEs accurately reference `dfdl-parser` and `dfdl-sir`.
   - All 7 host/`std` crates (`dfdl-jit`, `dfdl-dump`, `dfdl-benchmark`, `dfdl-tests`, `dfdl-fallback-conformance`, `dfdl-example`, `dfdl-payload-generator`) accurately omit `#![no_std]` and `#![forbid(unsafe_code)]` claims.
   - All 16 core crates accurately document `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, and exact `Cargo.toml` feature flags.
   - All 23 crates under `crates/` now have a `README.md` (`0` missing).
4. **Links & Cargo metadata (verified clean)**
   - Automated check verified all relative links (`../../ARCHITECTURE.md`, `../../LICENSE-APACHE`, `../../LICENSE-MIT`, and `UPSTREAM_TDML_DEFECTS.md`) resolve to existing files on disk (`0` broken links).
   - Automated check verified all `[features]` entries in each crate's `Cargo.toml` are reflected in its `README.md`.
5. **Observation (no change made, outside scope)**
   - Existing `crates/dfdl-encodings/src/lib.rs` omits `#![warn(missing_docs)]` (unlike the other core crates), and `crates/dfdl-parser/src/lib.rs` / `crates/dfdl-hir/src/lib.rs` carry minor stale module-doc references noted above. No `.rs` files were modified because the request was strictly to add crate READMEs.
