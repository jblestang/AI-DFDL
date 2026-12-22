# Review: Quality Coupling Fixes (21-Crate Workspace)

**Date:** 2026-12-22 07:31:49 CET
**Branch:** `chore/remove-unused-crates`
**Scope:** Eliminating unused production `Cargo.toml` dependencies, removing the inverted `dfdl-payload-generator -> dfdl-example` dependency, hardening the PR-6 HIR/SIR boundary test across all 7 runtime/backend crates, breaking 3 top-level and 4 sub-module intra-`dfdl-core` cycles, and git-ignoring nested `graft/` cache directories without deleting them.

---

## 1. Before vs. After Coupling Metrics

| Metric | Before | After | Delta |
| :--- | :---: | :---: | :--- |
| Production crate cycles (21 crates) | 0 | **0** | Strict DAG maintained |
| Unused declared prod `Cargo.toml` deps | 6 | **0** | Removed `dfdl-xml` (`dfdl-core`), `dfdl-encodings` (`expression`, `hir`, `parser`, `unparser`), `dfdl-regex` (`hir`) |
| Inverted tool -> example prod dep | `dfdl-payload-generator -> dfdl-example` | **Eliminated** | Moved to `[dev-dependencies]`; CLI compiles embedded schemas directly |
| PR-6 HIR/SIR boundary test coverage | 5 crates (`schema::ir::` only) | **7 crates** (`schema::ir::` + `dfdl_hir::`) | Added `dfdl-jit`, `dfdl-payload-generator`, and `test-helpers`/comma-field handling |
| `dfdl-core` top-level 2-cycles | 5 | **2** | Removed `infoset <-> util`, `expr <-> kernel`, `kernel <-> schema` |
| `dfdl-core` sub-module 2-cycles | 5 | **1** | Removed `expr::properties <-> kernel::shared`, `expr::properties <-> schema::semantic`, `kernel::shared <-> schema::common`, `kernel::shared <-> schema::semantic` |
| `dfdl-core::kernel` afferent coupling (`Ca`) | 2 (`schema`, `expr`) | **0** (`I = 1.00`) | Pure top-layer module inside `dfdl-core` |
| `expr <-> schema` cross-refs inside `dfdl-core` | 11 / 32 | **2 / 37** | Eliminated `expr::properties -> schema::semantic` |
| Nested `graft/` directories | 7 on disk (untracked) | **7 preserved & git-ignored** | Changed `/graft/` → `graft/` in `.gitignore` |

---

## 2. Changes Applied

1. **Git ignore (`.gitignore`):** Changed `/graft/` to `graft/` so all 7 nested `graft/` directories stay intact on disk and are ignored by git.
2. **Unused prod dependencies removed:**
   - [dfdl-core/Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/Cargo.toml): dropped `dfdl-xml` / `"dfdl-xml/std"`.
   - [dfdl-expression/Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-expression/Cargo.toml): dropped `dfdl-encodings` / `"dfdl-encodings/std"`.
   - [dfdl-hir/Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/Cargo.toml): dropped `dfdl-encodings`, `dfdl-regex`, and their `std` feature entries.
   - [dfdl-parser/Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/Cargo.toml): dropped `dfdl-encodings` / `"dfdl-encodings/std"`.
   - [dfdl-unparser/Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/Cargo.toml): dropped `dfdl-encodings` / `"dfdl-encodings/std"`.
3. **Decoupled `dfdl-payload-generator` from `dfdl-example`:**
   - Moved `dfdl-example` to `[dev-dependencies]` in [dfdl-payload-generator/Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-payload-generator/Cargo.toml).
   - Added local `compile_simple_schema` helper using `include_str!` and `SchemaCompiler::compile_str_with_resolver_and_root` in [main.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-payload-generator/src/main.rs).
4. **Hardened PR-6 HIR/SIR boundary test:**
   - Updated [`test_pr6_hir_sir_architectural_boundaries`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/lowering/tests.rs#L7815-L7915) to scan all 7 backend/runtime crates (`dfdl-core`, `dfdl-expression`, `dfdl-parser`, `dfdl-unparser`, `dfdl-validator`, `dfdl-jit`, `dfdl-payload-generator`) for both `schema::ir::` and `dfdl_hir::`, while accurately skipping `#[cfg(test)]` comma-terminated fields and `#[cfg(any(test, feature = "test-helpers"))]`.
5. **Intra-`dfdl-core` cycles eliminated:**
   - `infoset <-> util`: switched `infoset/tree/{builder,query}.rs` to `dfdl_types::util::try_push`.
   - `schema <-> kernel`: switched `schema/common/facets.rs` to `dfdl_infoset::iso_calendar::cal_to_utc_ms`; moved `pattern_increment` into `schema/common/number_pattern.rs` (re-exported in `kernel/shared/rounding.rs`); moved pure delimiter matching helpers into [`schema/common/delimiter_match.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/common/delimiter_match.rs) (re-exported in [`kernel/shared/delimiters.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/shared/delimiters.rs)); moved `canonicalize_decimal_str` + `dfdl_values_logically_equal` into `schema/common/facets.rs` (re-exported in `kernel/shared/coercion.rs`).
   - `expr <-> kernel`: added `is_empty_matching_delim_token` in `expr/properties/entity_parser.rs` for `expr/properties/entities.rs:603`.
   - `expr::properties <-> schema::semantic`: moved `text_boolean_requires_equal_length_from_framing` to `schema/semantic/framing.rs` and `validate_runtime_text_standard_distinctness_for_term` to `schema/semantic/validation.rs`, updating callers in `dfdl-parser`, `dfdl-unparser`, and `dfdl-hir`.

---

## 3. Verification Results

- `cargo clippy --workspace --all-targets -- -D warnings`: **0 warnings, 0 errors**.
- `cargo check -p dfdl-core --no-default-features`: **0 errors**.
- `cargo check -p dfdl-core --no-default-features --target thumbv7m-none-eabi`: **0 errors**.
- `cargo test --release -p dfdl-core --lib`: **93 passed, 0 failed**.
- `cargo test --release -p dfdl-hir -- test_pr6_hir_sir_architectural_boundaries`: **1 passed, 0 failed**.
- `cargo test --release -p dfdl-payload-generator`: **21 passed, 0 failed** (integration) / 0 failed (unit).
- `cargo test --release --workspace --lib -- arena`: **13 passed, 0 failed** (`dfdl-infoset`: 3, `dfdl-parser`: 5, `dfdl-unparser`: 4, `dfdl-schema`: 1).
- `find crates -name graft -type d` shows all 7 `graft/` directories intact; `git status --short | grep graft` returns empty.

## 4. Residual Notes (Out of Scope / Pre-Existing)

- Standalone `cargo test -p dfdl-parser --lib` (without `--workspace` feature unification) fails because `crates/dfdl-parser/Cargo.toml`'s `[dev-dependencies]` declares `dfdl-hir` with `features = ["std"]` instead of `["test-helpers"]`. Left untouched because it is pre-existing and unrelated to this cleanup.
- The 2 remaining `dfdl-core` top-level cycles (`expr <-> types` via `PathStep::predicate_ast: ExprAst`, and `expr <-> schema` with `2 / 37` refs via `CompiledCalendarPattern` / `expr::properties::entities`) were preserved intentionally to avoid breaking public API types (`PathStep`, `InfosetPath`).
