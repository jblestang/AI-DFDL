# Multi-Domain Review — Modular Split (`dfdl-types`, `dfdl-io`, `dfdl-infoset`, `dfdl-expression`, `dfdl-hir`)

- **Date / Timestamp:** 2026-12-22 00:04:58 (`20261222_000458`)
- **Branch / Base Commit:** `chore/remove-unused-crates` (base `HEAD`: `7c27d18`)
- **Scope:** Extract `#3 dfdl-io` (with `dfdl-types` foundation), `#4 dfdl-infoset`, `dfdl-expression`, and `#2 dfdl-hir` out of `dfdl-core`, completing the 6-layer acyclic workspace DAG.

---

## 1. Architecture & Decoupling Quality

The former monolithic `dfdl-core` crate (~132,312 LOC across core types, I/O, infoset, expression evaluator, HIR/property resolution, lowering, and SIR) has been cleanly decomposed into **6 focused `#![no_std]` + `alloc` crates** arranged in a strictly acyclic 6-layer DAG:

- **Layer 0 (Leaf crates):** `dfdl-encodings`, `dfdl-xml`, `dfdl-regex`
- **Layer 1 (Foundation):** `dfdl-types` (errors, limits, `QName`, offsets, `UnqualifiedPathStepPolicy`, `BinaryNumberCheckPolicy`, pure numeric helpers)
- **Layer 2 (Data & Wire Primitives):** `dfdl-io` (bitstream & codec), `dfdl-infoset` (pure Infoset model, `iso_calendar`, `is_valid_decimal_lexical`)
- **Layer 3 (Core SIR & Shared Kernel):** `dfdl-core` (pure SIR plans/pools, `path_match`, `capability`, `arena_eligibility`, `kernel::shared`, expression AST/parser/variables/`fn_signatures`, property vocabulary/entities/runtime validators)
- **Layer 4 (Engines, Evaluator & Compile-Time HIR):** `dfdl-expression`, `dfdl-hir`, `dfdl-parser`, `dfdl-unparser`, `dfdl-validator`, `dfdl-layers`
- **Layer 5 (Schema Compiler):** `dfdl-schema`
- **Layer 6 (Host / `std` Tools):** `dfdl-jit`, `dfdl-tests`, `dfdl-dump`, `dfdl-benchmark`, `dfdl-example`, `dfdl-payload-generator`

### Verified Coupling & Boundary Assertions (`cargo metadata --no-deps`)

- **Normal dependency graph:** **ACYCLIC (0 cycles)** across all 21 workspace packages.
- **`dfdl-core`:** **0 normal and 0 dev** dependencies on `dfdl-expression`, `dfdl-hir`, `dfdl-parser`, `dfdl-unparser`, or `dfdl-validator`.
- **`dfdl-expression`:** **0 external crate dependencies** and **0 normal and 0 dev** dependencies on `dfdl-hir`.
- **`dfdl-parser`, `dfdl-unparser`, `dfdl-validator`:** **0 normal** dependencies on `dfdl-hir` (`dfdl-hir` is strictly `[dev-dependencies]` only).
- **`dfdl-hir -> dfdl-expression`:** Direct compile-time edge (Option A — no global hook indirection) for deterministic constant folding in `builder.rs` and UDF namespace resolution in `ir/path_validation.rs`.
- **Internal cycle eliminated:** Moving `iso_calendar.rs` and `is_valid_decimal_lexical` into `dfdl-infoset` broke the former `infoset <-> kernel::shared` mutual dependency inside `dfdl-core`.
- **Automated architectural guard:** `dfdl_hir::lowering::tests::test_pr6_hir_sir_architectural_boundaries` now enforces zero non-test `schema::ir::` imports across **all five** runtime crates (`dfdl-core`, `dfdl-expression`, `dfdl-parser`, `dfdl-unparser`, `dfdl-validator`).

### Crate Inventory & Coupling Metrics (Before vs. After)

`dfdl-core` source shrank from **132,312 LOC** (post-`#1/#5`) to **50,559 LOC** (**−61.8%**), isolating **81,723 LOC** into dedicated single-responsibility crates:

| Crate | LOC (`src/`) | `Ca` | `Ce` | `I = Ce/(Ca+Ce)` | Normal Workspace Dependencies |
| --- | ---: | ---: | ---: | ---: | --- |
| `dfdl-encodings` | 8,795 | 5 | 0 | 0.00 | — |
| `dfdl-xml` | 3,088 | 5 | 0 | 0.00 | — |
| `dfdl-regex` | 7,742 | 2 | 0 | 0.00 | — |
| `dfdl-types` *(new)* | 2,431 | 5 | 1 | 0.17 | `dfdl-xml` |
| `dfdl-io` *(new)* | 5,547 | 3 | 1 | 0.25 | `dfdl-types` |
| `dfdl-infoset` *(new)* | 6,847 | 3 | 1 | 0.25 | `dfdl-types` |
| `dfdl-core` *(was ~132,312)* | 50,559 | 13 | 6 | 0.32 | `dfdl-encodings`, `dfdl-infoset`, `dfdl-io`, `dfdl-regex`, `dfdl-types`, `dfdl-xml` |
| `dfdl-layers` | 4,599 | 2 | 1 | 0.33 | `dfdl-core` |
| `dfdl-parser` | 75,940 | 5 | 3 | 0.38 | `dfdl-core`, `dfdl-encodings`, `dfdl-expression` |
| `dfdl-unparser` | 49,598 | 4 | 3 | 0.43 | `dfdl-core`, `dfdl-encodings`, `dfdl-expression` |
| `dfdl-schema` | 42,802 | 5 | 4 | 0.44 | `dfdl-core`, `dfdl-expression`, `dfdl-hir`, `dfdl-xml` |
| `dfdl-expression` *(new)* | 25,272 | 5 | 5 | 0.50 | `dfdl-core`, `dfdl-encodings`, `dfdl-infoset`, `dfdl-io`, `dfdl-types` |
| `dfdl-validator` | 3,776 | 1 | 1 | 0.50 | `dfdl-core` |
| `dfdl-hir` *(new)* | 41,622 | 2 | 7 | 0.78 | `dfdl-core`, `dfdl-encodings`, `dfdl-expression`, `dfdl-infoset`, `dfdl-io`, `dfdl-regex`, `dfdl-types` |
| `dfdl-example` | 2,711 | 1 | 3 | 0.75 | `dfdl-core`, `dfdl-parser`, `dfdl-schema` |
| `dfdl-benchmark` | 4,977 | 0 | 7 | 1.00 | `dfdl-core`, `dfdl-hir`, `dfdl-parser`, `dfdl-schema`, `dfdl-unparser`, `dfdl-validator`, `dfdl-xml` |
| `dfdl-dump` | 2,695 | 0 | 4 | 1.00 | `dfdl-core`, `dfdl-layers`, `dfdl-parser`, `dfdl-schema` |
| `dfdl-jit` | 10,210 | 0 | 3 | 1.00 | `dfdl-core`, `dfdl-parser`, `dfdl-unparser` |
| `dfdl-payload-generator` | 5,566 | 0 | 4 | 1.00 | `dfdl-core`, `dfdl-example`, `dfdl-schema`, `dfdl-unparser` |
| `dfdl-tests` | 25,395 | 0 | 7 | 1.00 | `dfdl-core`, `dfdl-expression`, `dfdl-layers`, `dfdl-parser`, `dfdl-schema`, `dfdl-unparser`, `dfdl-xml` |
| `dfdl-fallback-conformance` *(untouched)* | 1 | 0 | 0 | 0.00 | — |

---

## 2. Rust Safety, Lints & `no_std` / Embedded Readiness

- All 14 `#![no_std]` core crates enforce:
  - `#![cfg_attr(not(any(feature = "std", test)), no_std)]`
  - `#![forbid(unsafe_code)]`
  - `#![warn(missing_docs)]`
  - `[lints] workspace = true` (denies `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, `unreachable`, `indexing_slicing`, `arithmetic_side_effects`)
- **Orphan-rule resolutions:**
  - `dfdl-core/src/encoding.rs`: replaced orphan `impl From<...>` with `to_encoding_byte_order`, `from_encoding_bit_order`, and `encoding_error_to_dfdl`.
  - `dfdl-core/src/infoset/tree/query.rs`: converted `impl InfosetDocument` into `pub trait InfosetDocumentQueryExt` (re-exported from `dfdl-core::infoset`).
- **Removed dead/duplicated code:**
  - Removed `frontend-hir` feature flag across all workspace `Cargo.toml` manifests.
  - Removed test-only `current_props` / `with_current_props` fallback from `dfdl-expression::ExprContext` and `dfdl:property`.
  - Removed `build_test_term_schema` from `dfdl-unparser` (moved to `dfdl-hir`).
  - Removed 5 dead `pub(super) fn arity` wrappers in `dfdl-expression/src/functions/`, dead `push_warning` / `into_warnings` on `SemanticSchema`, and duplicated nil/distinctness validator bodies in `dfdl-hir/src/properties/resolution/{nil,number_text}.rs` (re-exported from `dfdl-core::expr::properties`).
- **Host & bare-metal verification:**
  - Host `no_std` (`--no-default-features`, 14 crates): **PASS** (5.09s).
  - ARM Cortex-M3 `thumbv7m-none-eabi` `no_std` (`--no-default-features`, 14 crates): **PASS** (8.08s).

---

## 3. DFDL 1.0 Specification & Conformance

- **Pure runtime validators preserved in `dfdl-core`:** `validate_logical_value_nil_value` (§13.15), `validate_literal_character_nil_value` (§13.15), `validate_text_standard_distinctness` (§13.6.2), `validate_runtime_text_standard_distinctness_for_term` (§13.6.2), `parse_byte_order` (§11.1), `parse_binary_float_rep` (§13.8), and `validate_binary_calendar_pattern` (§13.11.1/§13.13) stay accessible to `dfdl-parser` and `dfdl-unparser` with zero HIR dependency.
- **OGF DFDL 1.0 conformance (`dfdl-tests ogf_dfdl10_conformance`):** **9 / 9 passed** (0.02s).
- **Apache Daffodil Official TDML Suite (`--release`):** **4,619 passed (98.5%); 68 xfailed (1.5%); 0 failed (0.0%)** across 188/190 discovered suites (4,687 total test cases; 8.13s). Zero regressions.

---

## 4. Build, CI & Verification Summary

| Gate | Result |
| --- | --- |
| 1. `cargo clippy --workspace --all-targets -- -D warnings` (plus `-p dfdl-hir` re-check after test UDF fix) | **PASS — 0 warnings** |
| 2. Host `no_std` (14 core crates, `--no-default-features`) | **PASS** (5.09s) |
| 3. Bare-metal `thumbv7m-none-eabi` `no_std` (14 core crates, `--no-default-features`) | **PASS** (8.08s) |
| 4. Workspace unit & integration tests (`--skip test_apache_daffodil_official_tdml_suite --skip test_dfdlschema_jpeg`) | **PASS — 1,241 passed; 0 failed; 9 ignored** |
| 5. Independent OGF DFDL 1.0 conformance | **PASS — 9 / 9 passed** (0.02s) |
| 6. Release Apache Daffodil TDML suite | **PASS — 4,619 passed (98.5%); 68 xfailed (1.5%); 0 failed (0.0%)** (8.13s) |
| 7. `cargo metadata --no-deps` DFS DAG & boundary assertions | **PASS — 0 cycles, all boundary assertions green** |
| 8. `graft build` | **PASS — 7,506 nodes, 14,550 edges, 445 cards** |

- **CI updated:** `.github/workflows/ci.yml` now checks all 14 `#![no_std]` crates on both host and `thumbv7m-none-eabi`.
- **Architecture docs updated:** `ARCHITECTURE.md` documents the 6-layer acyclic DAG and updated crate inventory.
- **Disk housekeeping:** Cleared `target/debug` (36 GB of incremental artifacts from split builds) to resolve `ENOSPC` during `dfdl-tests` linking, restoring 36 GB free disk space.

---

## 5. Residual Notes / Non-Blocking Observations

1. **`#[doc(hidden)] pub` SIR construction fields:** `SemanticSchema`, `SchemaCapabilities`, `TermAnalysis::constant_content_and_value_bits`, and `UnparseBranchEntry` expose `#[doc(hidden)] pub` fields so `dfdl-hir::lowering` constructs SIR plans without duplicating large builder structs. A future hardening pass could wrap construction in a single `#[doc(hidden)] pub fn from_parts(...)` constructor if stricter encapsulation is desired.
2. **Untouched pre-existing files:** `crates/dfdl-fallback-conformance/` and `GFD.240.pdf` were left untouched; only the import path line in `crates/dfdl-schema/src/compiler/lower/element/validation/required_props.rs` was updated (`dfdl_core::expr::PropertyStore` → `dfdl_hir::properties::PropertyStore`) to keep the workspace compiling.
3. **No git commit/push performed:** All changes remain uncommitted in the working tree as requested.
