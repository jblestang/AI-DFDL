# Multi-Domain Review — `dfdl-parser`, `dfdl-unparser`, and `dfdl-validator` Extraction

- **Timestamp:** `2026-12-21 23:16:07`
- **Branch:** `chore/remove-unused-crates` (base `HEAD`: `7c27d18`)
- **Scope:** Split `dfdl-core` along decoupling candidates **#1** (`dfdl-parser`, `dfdl-unparser`) and **#5** (`dfdl-validator`) into standalone `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]` workspace crates, severing all upward `dfdl-core -> kernel::unparser` production back-edges and removing all upward dev-dependencies from `dfdl-core`.

---

## 1. Architecture & Coupling Quality Review

### 1.1 Severed Back-Edges & Dependency Inversion
Prior to the split, `dfdl-core` contained internal production back-edges from `schema`/`expr` into `kernel::unparser` and mixed parser, unparser, validator, schema IR, infoset, I/O, and expression evaluation in a single monolithic crate. All back-edges were severed before moving crates:

| Previous Back-Edge | Resolution |
| --- | --- |
| `UnparseDelimPiece`, `decode_unparse_delimiter_pieces` in `unparser/framing.rs` | Moved to `dfdl-core/src/kernel/shared/delimiters.rs` (`pub`). |
| `collect_enclosing_group_chain` in `unparser/measure.rs` | Moved to `dfdl-core/src/schema/semantic/framing.rs` (re-exported via `schema::semantic`). |
| `convert_big_dec_to_radix`, `decimal_digits_to_twos_complement_bytes` in `unparser/element/` | Moved to `dfdl-core/src/codec/decimal.rs` (`pub`). |
| Dynamic `dfdl:contentLength` / `dfdl:valueLength` measurement from `expr/eval/value_length.rs` | Dependency inversion via `MeasurementRequest<'a>` and `pub trait ContentLengthMeasurer` on `ExprContext<'a>` (`with_content_length_measurer`). Implemented by `dfdl-unparser::UNPARSER_CONTENT_MEASURER` (`UnparserContentMeasurer`). |
| `ValidationMode` living in `dfdl-parser` | Moved to `dfdl-core::kernel::ValidationMode` (re-exported by `dfdl-parser`). |
| Duplicate `arena_value_to_usize` & `extract_bool_reps` | Centralized in `dfdl-core::kernel::shared::binary_scalar`; deduplicated from `dfdl-parser/src/arena.rs` and `dfdl-unparser/src/arena.rs`. |

### 1.2 Acyclic Crate DAG & Coupling Metrics (Verified via `cargo metadata --no-deps`)
DFS verification confirmed **zero cycles** on normal dependencies and enforced all architectural invariants:
- `dfdl-core`: **0 normal** and **0 dev** dependencies on `dfdl-parser`, `dfdl-unparser`, or `dfdl-validator`.
- `dfdl-parser`, `dfdl-unparser`, and `dfdl-validator`: **0 normal** dependencies on one another.
- `dfdl-schema`: **0 normal** dependencies on `dfdl-parser`, `dfdl-unparser`, or `dfdl-validator` (dev-dependencies only).
- `dfdl-layers`: unchanged (0 code references to moved engine crates).

| Crate | LOC (src) | LOC (all `.rs`) | Ca | Ce | Instability `I` | Normal Workspace Dependencies |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| `dfdl-benchmark` | 4,976 | 4,976 | 0 | 6 | 1.00 | `dfdl-core`, `dfdl-parser`, `dfdl-schema`, `dfdl-unparser`, `dfdl-validator`, `dfdl-xml` |
| `dfdl-core` | 138,358 | 138,358 | 11 | 3 | 0.21 | `dfdl-encodings`, `dfdl-regex`, `dfdl-xml` |
| `dfdl-dump` | 2,695 | 2,695 | 0 | 4 | 1.00 | `dfdl-core`, `dfdl-layers`, `dfdl-parser`, `dfdl-schema` (`dev`: `dfdl-unparser`) |
| `dfdl-encodings` | 8,795 | 8,795 | 3 | 0 | 0.00 | `[]` |
| `dfdl-example` | 2,711 | 5,043 | 1 | 3 | 0.75 | `dfdl-core`, `dfdl-parser`, `dfdl-schema` |
| `dfdl-fallback-conformance` | 1 | 48 | 0 | 0 | 0.00 | `[]` |
| `dfdl-jit` | 10,210 | 10,648 | 0 | 3 | 1.00 | `dfdl-core`, `dfdl-parser`, `dfdl-unparser` |
| `dfdl-layers` | 4,599 | 4,599 | 2 | 1 | 0.33 | `dfdl-core` |
| `dfdl-parser` | 75,957 | 83,655 | 5 | 2 | 0.29 | `dfdl-core`, `dfdl-encodings` |
| `dfdl-payload-generator` | 5,566 | 6,983 | 0 | 4 | 1.00 | `dfdl-core`, `dfdl-example`, `dfdl-schema`, `dfdl-unparser` (`dev`: `dfdl-parser`) |
| `dfdl-regex` | 7,742 | 7,742 | 1 | 0 | 0.00 | `[]` |
| `dfdl-schema` | 42,799 | 43,621 | 5 | 2 | 0.29 | `dfdl-core`, `dfdl-xml` (`dev`: `dfdl-layers`, `dfdl-parser`, `dfdl-unparser`, `dfdl-validator`) |
| `dfdl-tests` | 25,394 | 29,433 | 0 | 6 | 1.00 | `dfdl-core`, `dfdl-layers`, `dfdl-parser`, `dfdl-schema`, `dfdl-unparser`, `dfdl-xml` |
| `dfdl-unparser` | 49,690 | 58,873 | 4 | 2 | 0.33 | `dfdl-core`, `dfdl-encodings` |
| `dfdl-validator` | 3,778 | 3,778 | 1 | 1 | 0.50 | `dfdl-core` |
| `dfdl-xml` | 3,088 | 3,088 | 4 | 0 | 0.00 | `[]` |

**Impact Highlights:**
- `dfdl-core` shrunk by ~129k+ src LOC (to `138,358` src LOC) while dropping from a monolithic runtime+vocabulary crate to a stable shared foundation (`Ca = 11`, `Ce = 3`, `I = 0.21`).
- `dfdl-validator` has a minimal 3,778 LOC footprint depending solely on `dfdl-core`, isolating zero-allocation fixed-binary streaming validation from parser/unparser codegen and `xmlparser`.
- `xmlparser` was removed from `dfdl-core/Cargo.toml` and moved strictly to `dfdl-parser/Cargo.toml` (only used by XML validation in `dfdl-parser`).

### 1.3 Clean Test-Boundary Relocation
Removing `dfdl-parser` and `dfdl-unparser` from `dfdl-core`'s `[dev-dependencies]` eliminated the Rust duplicate-crate type identity mismatch (`crate::BitWriter` vs `dfdl_core::BitWriter`) inside `dfdl-core` unit tests. Cross-engine tests were relocated to proper integration boundaries:
1. `dfdl-core/src/io/bitstream.rs` (`write_bit_chunk` stitch block) → `dfdl-unparser/src/tests/internal_suspensions_and_choices.rs`
2. `dfdl-core/src/expr/eval/tests/casts_and_edges.rs` (`test_wave_pu23a_domain6_expr_and_queries`, `test_wave_pu47_xpath_and_calendar_edges`) → `dfdl-unparser/tests/expr_value_length_integration.rs` (white-box `xpath_*_f64`, `resolve_step_ns`, and `has_variable_or_property_ref` assertions + a `StubMeasurer` dispatch unit test remain in `casts_and_edges.rs`)
3. `dfdl-core/src/kernel/mod.rs` (`mod tests`) → missing-SIR `require_*_plan` assertions split into `dfdl-parser/src/tests/engine.rs` and `dfdl-unparser/src/tests/internal_suspensions_and_choices.rs`; remaining roundtrip tests moved to `dfdl-tests/tests/kernel_roundtrip.rs`
4. `dfdl-core/src/kernel/layer.rs` (`XorInvertLayer` engine test) → `dfdl-tests/tests/kernel_roundtrip.rs`
5. `dfdl-core/src/expr/eval/tests/functions.rs` (UDF registry engine test) → `dfdl-tests/tests/kernel_roundtrip.rs`
6. `dfdl-core/src/schema/semantic/tests.rs` (5 engine-executing tests) → `dfdl-tests/tests/semantic_engine_integration.rs`

---

## 2. Rust, Safety, & Embedded (`no_std`) Review

- **Memory safety & lints:** `dfdl-core`, `dfdl-parser`, `dfdl-unparser`, and `dfdl-validator` all enforce `#![cfg_attr(not(any(feature = "std", test)), no_std)]`, `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`, and `[lints] workspace = true`.
- **Clippy (`-D warnings`):**
  - `cargo clippy --workspace --all-targets -- -D warnings` → **0 errors, 0 warnings** (verified across all workspace crates; stale doc comment on `collect_enclosing_group_chain` in `crates/dfdl-unparser/src/measure.rs` was removed, and unused `simple_elem_term` / imports in `crates/dfdl-tests/tests/semantic_engine_integration.rs` were removed).
  - `cargo clippy -p dfdl-unparser --all-targets -- -D warnings` → **0 errors, 0 warnings** (re-verified after adding `.with_content_length_measurer(&crate::UNPARSER_CONTENT_MEASURER)` in `test_wave_pu47_domain6_unparser`).
- **Host & bare-metal `no_std`:**
  - `cargo check --no-default-features -p dfdl-encodings -p dfdl-core -p dfdl-parser -p dfdl-unparser -p dfdl-validator -p dfdl-schema -p dfdl-xml -p dfdl-regex -p dfdl-layers` → **PASSED**
  - `cargo check --target thumbv7m-none-eabi --no-default-features -p dfdl-encodings -p dfdl-core -p dfdl-parser -p dfdl-unparser -p dfdl-validator -p dfdl-schema -p dfdl-xml -p dfdl-regex -p dfdl-layers` → **PASSED**
  - `.github/workflows/ci.yml` updated to enforce both host and `thumbv7m-none-eabi` checks for `dfdl-parser`, `dfdl-unparser`, and `dfdl-validator`.
- **Feature-gated test plumbing:**
  - `dfdl-core`: opt-in `test-helpers = ["std"]` gates all cross-crate test helpers (`#[doc(hidden)] pub`) so default and `no_std` builds never expose them.
  - `dfdl-unparser`: opt-in `test-helpers = ["dfdl-core/test-helpers", "dfdl-core/frontend-hir"]` gates `validate_text_number_rounding`, `validate_unparse_value`, `has_active_variable_map`, `build_test_term_schema`, `unparse_binary_value_with_plan_for_test`, and `unparse_text_value_for_type_with_trunc_for_test`.
  - `dfdl-validator`: uses the existing `pub const fn ParserEngine::validation_errors_dropped(&self)` accessor rather than widening the private field.
  - Minor `#[doc(hidden)] pub` plumbing remains in `dfdl-core` (`util.rs` decimal/binary helpers, `codec`, `kernel::shared`, `infoset::tree::query`, `expr::properties::entity_parser`, `schema::semantic::arena_eligibility`, `apply_escape_scheme_for_elem`, `validate_dfdl_property_entities`) to share internal helpers with the extracted engine crates without duplicating logic.

---

## 3. DFDL Domain & Conformance Verification

- **Workspace tests** (`cargo test --workspace -- --skip test_apache_daffodil_official_tdml_suite --skip test_dfdlschema_jpeg`):
  - **1,241 passed; 0 failed; 9 ignored** across all crates, unit tests, integration tests, and doc-tests.
  - Notable single failure caught and fixed during execution: `dfdl-unparser::tests::internal_scalars_and_validation::test_wave_pu47_domain6_unparser` line 1515 returned `Long(0)` instead of `Long(5)` because `vl_ctx` was missing `.with_content_length_measurer(&crate::UNPARSER_CONTENT_MEASURER)`. Fixed and re-verified green.
- **OGF DFDL 1.0 conformance** (`cargo test -p dfdl-tests ogf_dfdl10_conformance -- --nocapture`):
  - **9 / 9 passed; 0 failed** (`ogf_s5_s13`, `ogf_s7`, `ogf_s9`, `ogf_s12`, `ogf_s14`, `ogf_s15`, `ogf_s16`, `ogf_s17_s18_6`, `ogf_s18`).
- **Apache Daffodil official TDML suite (`--release`)** (`cargo test --release -p dfdl-tests tests::tdml_core::test_apache_daffodil_official_tdml_suite -- --exact --nocapture`):
  - Discovered TDML files: **190** (188 executed, 2 known malformed skipped)
  - Total test cases: **4,687**
  - **Passed: 4,619 (98.5%)**
  - **XFailed (upstream): 68 (1.5%)**
  - **Failed: 0 (0.0%)**
  - Runtime: **8.15s**
  - Note: Zero parse tests required the optional `ParserEngine::with_content_length_measurer` hook; it was intentionally not added (YAGNI / simplicity first).
- **Repo context graph (`graft build`):**
  - **7,433 nodes**, **14,719 edges**, **421 cards** rebuilt cleanly.

---

## 4. Residual Observations & Follow-Up Candidates

1. **Mutual `[dev-dependencies]` between `dfdl-parser` and `dfdl-unparser`:** Cargo allows them and `cargo metadata`/tests pass with zero runtime issues, though relocating the remaining cross-engine unit tests (`binary_comprehensive.rs`, `internal_engine_and_pous.rs`, `numbers/tests/{core,wave_text_numbers}.rs`, `calendar/tests.rs`) to `dfdl-tests` would let `dfdl-unparser/Cargo.toml` drop its `test-helpers` feature completely.
2. **Future `dfdl-core` decomposition:** `dfdl-core` is now `138,358` src LOC and holds `error`/`types`/`util`/`io`/`codec`/`infoset`/`expr`/`schema`/`kernel::shared`. The next cleanest boundary (if ever pursued) would be separating `expr` or `schema` IR/lowering while keeping `kernel::shared` strictly below the engine crates.
3. **Working-tree hygiene:** Pre-existing unrelated uncommitted files (e.g., `crates/dfdl-fallback-conformance/`, `crates/dfdl-schema/src/compiler/lower/element/validation/required_props.rs`, `GFD.240.pdf`) were left untouched; no commit or push was performed.
4. **Docs hygiene:** `ARCHITECTURE.md` was updated to reflect the new crate inventory, Mermaid diagram, `ContentLengthMeasurer` inversion, and `no_std` targets.
