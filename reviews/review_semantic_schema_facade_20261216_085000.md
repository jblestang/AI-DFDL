# Architecture Review — `SemanticSchema` Sole Backend Facade Migration

**Timestamp (UTC):** 2026-12-16 08:50:00Z  
**Branch:** `chore/remove-unused-crates`  
**Scope:** End-to-end Strangler Fig migration making `SemanticSchema` (SIR) the sole schema facade exposed to and consumed by all runtime engines, validators, JIT compilers, payload generators, CLI tools, and conformance runners.

---

## 1. Architecture Boundary Summary

### Enforced Compile-Time Lock
- **`crates/dfdl-core/Cargo.toml`**: Added opt-in `frontend-hir = []` feature (disabled by default, including in `--no-default-features` and `thumbv7m-none-eabi` builds). Enabled strictly in `[dev-dependencies]` for `dfdl-core`'s own integration tests (`dfdl-core/tests/*.rs`) and in `crates/dfdl-schema/Cargo.toml`.
- **`crates/dfdl-core/src/schema/mod.rs`**: `builder` and `ir` modules and `SchemaBuilder` re-export are `#[cfg(feature = "frontend-hir")] #[doc(hidden)] pub` and `pub(crate)` otherwise. The public backend API surface exports `SemanticSchema`, `SemanticTerm`, `SemanticTermKind`, `ResolvedProperties`, `TermAnalysis`, `PhysicalCodecPlan`, `FramingPlan`, `OccurrencePlan`, `SequencePlan`, `ChoicePlan`, `StatementPlan`, `TermExprPlan`, `SuspensionPlan`, `CompiledValidationPlan`, and neutral `schema::types::*` enums/IDs.
- **`crates/dfdl-core/src/schema/ir/schema.rs`**: `impl AsRef<SemanticSchema> for CompiledSchema` is gated by `#[cfg(any(test, feature = "frontend-hir"))]`.
- **`crates/dfdl-jit/Cargo.toml`**: `dfdl-schema` moved from `[dependencies]` to `[dev-dependencies]`, proving at compile time (`cargo clippy -p dfdl-jit --lib -- -D warnings`) that `dfdl-jit` builds without `frontend-hir` or any HIR access.

### Compiler & Downstream Consumers
- **`dfdl-schema`**: All 5 `SchemaCompiler::compile_str*` entrypoints return `SemanticSchema` (with `#[cfg(test)] pub(crate) compile_hir_str*` helpers preserved only for internal frontend property-resolution tests). `CompiledSchema::with_filtered_warnings` now filters both HIR warnings and embedded `SemanticSchema::warnings`.
- **Execution Backends & Tooling**:
  - `ParserEngine::new`, `UnparserEngine::new`, `measure_element_content_bits*`, `PortableValidator` / `ValidatorPlan`, `JitCompiler` / `HybridRuntime`, `PayloadGenerator` / `ValidPayloadBuilder`, `dfdl-dump`, `dfdl-example`, `dfdl-benchmark`, and `dfdl-tests/src/tdml` consume exclusively `&SemanticSchema`.

---

## 2. Residual Niveau 2 Cold-Props Boundary

To keep hot execution structures compact (`SemanticSchema = 264 B`, `SemanticTerm = 872 B`, deduplicated `Arc<ResolvedProperties> = 1008 B`) while preserving incremental drain of rare formatting/diagnostic fields, `SemanticSchema::cold_format_props(NodeId)` and `SemanticSchema::cold_format_props_or_err(NodeId)` remain strictly `pub(crate)` inside `dfdl-core` (`kernel/parser`, `kernel/unparser`, `expr/eval`) and inaccessible outside `dfdl-core`.

- Non-test HIR struct/enum references (`CompiledSchema`, `CompiledTerm`, `TermKind`, `CompiledType`, `CompiledElement`, `CompiledSequence`, `CompiledChoice`) in `crates/dfdl-core/src/expr/eval/` and `crates/dfdl-core/src/kernel/`: **0 non-test matches** (remaining hits are strictly inside inline `#[cfg(test)]` test fixtures).
- Downstream crate non-test/backend directories (`dfdl-jit/src/`, `dfdl-payload-generator/src/`, `dfdl-dump/src/`, `dfdl-example/src/`, `dfdl-benchmark/src/`, `dfdl-layers/src/`, `dfdl-tests/src/tdml/`): **0 matches**.

---

## 3. Verification Matrix

| Check | Outcome | Notes |
| --- | --- | --- |
| `cargo clippy -p dfdl-core --no-default-features -- -D warnings` | Passed (0 warnings) | `frontend-hir` OFF |
| `cargo check -p dfdl-core --no-default-features --target thumbv7m-none-eabi` | Passed | Embedded `no_std` target clean |
| `cargo clippy -p dfdl-jit --lib -- -D warnings` | Passed (0 warnings) | No `dfdl-schema` / `frontend-hir` dep |
| `cargo clippy -p dfdl-layers --lib -- -D warnings` | Passed (0 warnings) | `frontend-hir` OFF |
| `cargo clippy --workspace --all-targets -- -D warnings` | Passed (0 warnings) | All 9 crates clean |
| `cargo test -p dfdl-core` | Passed | Standalone unit + integration tests |
| `cargo test --workspace --exclude dfdl-tests` | Passed | All workspace unit + integration + doc tests |
| `cargo test -p dfdl-tests --lib tdml::tests` | Passed | TDML runner tests clean |
| `cargo test -p dfdl-tests --lib tests::ogf_dfdl10_conformance` | Passed (9/9) | OGF DFDL 1.0 conformance |
| `cargo test -p dfdl-tests --lib tests::sections_a_to_r` | Passed (41/41) | Section A–R tests |
| `cargo build --release -p dfdl-benchmark && ./target/release/dfdl-benchmark --qualify` | Passed | Zero regressions (e.g. W1 Parse `2.94 µs` / Unparse `2.00 µs`; W2b Parse `1.83 µs` / Unparse `1.48 µs`; W3 CSV Parse `7.16 µs` / Unparse `5.22 µs`) |
| `graft build` | Passed | Re-indexed 6,830 nodes / 13,457 edges / 402 cards |

---

## 4. Recommendations / Future Work

- **Incremental Niveau 2 Drain:** Whenever a formatting field read via `cold_format_props` becomes hot or needed by external backends (`dfdl-jit`, `PortableValidator`), promote that specific field/plan into `FramingPlan` / `SemanticTerm` without re-exposing `ResolvedProperties`.
- **Standalone HIR Feature Remark:** Inside `dfdl-core/src/`, internal test fixtures (`SchemaBuilder`) remain guarded cleanly; when built without `frontend-hir`, HIR/lowering modules carry localized `#[cfg_attr(not(feature = "frontend-hir"), allow(dead_code))]` so `no_std` / backend builds stay warning-free.
