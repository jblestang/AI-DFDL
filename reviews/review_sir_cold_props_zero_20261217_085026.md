# Multi-Domain Review: HIR/SIR Split to `cold_props = 0`

- **Date**: 2026-12-17T08:50:26+01:00
- **Scope**: Complete migration of parser, unparser, shared coercion/calendar/number helpers, expression evaluator, benchmark telemetry, and differential checks from HIR (`ResolvedProperties` / `cold_props`) to lowered SIR (`SemanticSchema` / `SemanticTerm` / interned format pools), followed by deletion of `SemanticSchema::cold_props` and import decoupling of non-test `kernel/` and `expr/eval/` code from `crate::schema::ir`.

---

## 1. HIR / SIR Architecture & `cold_props = 0` Verification

1. **Cold HIR Removal (`SemanticSchema`)**:
   - Removed `SemanticSchema::cold_props`, `cold_format_props`, `cold_format_props_or_err`, `cold_props_arc`, and `unique_cold_props_arcs` in `crates/dfdl-core/src/schema/semantic/lowering.rs`.
   - Replaced slot-bound fallback checks in `ParserEngine::parse_term_inner_with_parent` (`crates/dfdl-core/src/kernel/parser/mod.rs`) with `SemanticSchema::has_term_slot(&self, id: NodeId) -> bool`.
   - Added `SemanticSchema::unique_format_pool_entries(&self) -> usize` summing deduplicated entries across `encodings`, `escape_schemes`, `nil_plans`, `calendars`, `text_formats`, `binary_formats`, and `framing_extras`.
   - Added unit coverage `sir_unique_format_pool_entries_and_has_term_slot` in `crates/dfdl-core/src/schema/semantic/tests.rs`.
2. **Parser, Coercion, & Delimiter Engine Migration**:
   - Eliminated `ParserEngine::term_props` and all legacy `&ResolvedProperties` accessors (`eff_*`, `evaluate_dynamic_bo_enc`, `can_omit_document_final_terminator`, `evaluate_delimiter_prop*`, `evaluate_prop_at`, `evaluate_prop_cow`).
   - Migrated all parser submodules (`binary.rs`, `calendar/*`, `numbers/mod.rs`, `text/*`, `delimiters/*`, `element/checks/*`, `element/occurrence/*`, `element/mod.rs`, `element/unordered.rs`, and `groups/*`) onto `&SemanticTerm`, `FramingPlan`, `FramingExtrasPlan`, `NilPlan`, `TextFormatPlan`, `BinaryFormatPlan`, `CalendarPlan`, and `StatementPlan`.
   - Removed all 5 legacy `&ResolvedProperties` wrappers (`coerce_and_validate_ivc_value`, `parse_typed_literal_token`, `effective_nil_representation_simple`, `literal_character_repeat_count_simple`, `implicit_binary_nil_bytes_simple`) from `crates/dfdl-core/src/kernel/shared/coercion.rs`, updating `NilPlan::from_term` (`schema/semantic/framing.rs`) and `schema/builder.rs` to call `*_term` / `*_with_positive` / `*_core` helpers directly.
3. **Import Boundary Verification**:
   - Re-exported runtime compiled descriptor, pattern, and delimiter symbols from `crates/dfdl-core/src/schema/semantic/mod.rs` and updated non-test imports across `crates/dfdl-core/src/kernel/` and `crates/dfdl-core/src/expr/eval/` to reference only `crate::schema::types` and `crate::schema::semantic`.
   - Static check results:
     - `rg -n "cold_props|cold_format_props|\.term_props\(|unique_cold_props_arcs" crates/` -> **0 matches**.
     - Brace-aware non-test `schema::ir` scan across `crates/dfdl-core/src/kernel/` and `crates/dfdl-core/src/expr/eval/` -> **`NON_TEST_IR_COUNT = 0`**.

---

## 2. Rust, `no_std` Embedded Safety & Lints

- **`cargo clippy --workspace --all-targets -- -D warnings`**: Passed with **0 warnings / 0 errors** across all 9 workspace crates (`dfdl-core`, `dfdl-schema`, `dfdl-layers`, `dfdl-jit`, `dfdl-example`, `dfdl-benchmark`, `dfdl-dump`, `dfdl-tests`, `dfdl-payload-generator`).
- **`cargo check -p dfdl-core --no-default-features`**: Passed (exit 0).
- **`cargo check -p dfdl-core --no-default-features --target thumbv7m-none-eabi`**: Passed (exit 0).
- No `std` dependencies, panicking indexing, or unchecked arithmetic introduced.
- Test-only helpers (`#[cfg(test)]` inherent parser shims in `crates/dfdl-core/src/kernel/parser/tests/mod.rs`, `set_tunables_for_test` in `lowering.rs`, `coerce_and_validate_ivc_value` wrapper in `element/mod.rs`, and `ExprContext::current_props` in `expr/eval/context.rs`) remain strictly gated behind `#[cfg(test)]` so release / `no_std` builds retain zero `ResolvedProperties` references in runtime modules.

---

## 3. DFDL 1.0 Conformance & Verification Results

All workspace release tests ran after the final code edit and passed with **0 failures**:

| Crate / Target | Result | Notes |
| --- | --- | --- |
| `dfdl-core` (`--lib`) | **568 passed, 0 failed, 0 ignored** | Includes `sir_unique_format_pool_entries_and_has_term_slot` |
| `dfdl-core` integration tests | **5 + 2 + 4 + 7 + 7 + 9 passed, 0 failed** | All 6 integration test binaries (`parser_*`, `test_dsl_smoke`, `unparser_*`) |
| `dfdl-core` doc-tests | **4 passed, 0 failed** | — |
| `dfdl-schema` (`--lib`) | **193 passed, 0 failed, 0 ignored** | — |
| `dfdl-schema` (`w01_w07_differential`) | **8 passed, 0 failed, 0 ignored** | `w07_implicit_alignment_arc_dedup_via_xsd` updated to verify SIR pool handle identity & zero pool growth |
| `dfdl-benchmark` (`--lib`) | **19 passed, 0 failed, 0 ignored** | Updated `SchemaFootprintSummary::sir_pool_entries` telemetry |
| `dfdl-tests` (full suite) | **194 passed, 0 failed, 2 ignored** | Same 2 pre-existing ignored upstream WIP tests (`test_dfdlschema_gps_sps`, `test_dfdlschema_pcap2`) |

### Key Edge-Case Observed During Migration

- Elements built manually in unit tests with `length_prop: Some(DfdlProp::Constant(n))` while leaving `props.length: None` store `Some(n)` inside `FramingExtrasPlan::length_prop_constant` with `FramingPlan::explicit_length == None`. `ParserEngine::evaluate_length_property_for_term_rep` in `crates/dfdl-core/src/kernel/parser/element/checks/length.rs` now falls back to `framing_extras(self.schema).and_then(|fe| fe.length_prop_constant)` when `term.framing.explicit_length` is `None`.

---

## 4. Memory Footprint & Benchmark Qualification (`BENCH_ITERS=1000`)

Executed `BENCH_ITERS=1000 cargo run --release -p dfdl-benchmark -- --qualify` (exit 0):

- **Core type sizes (`dfdl-core`)**:
  - `SemanticSchema`: **456 bytes** (vs `ResolvedProperties`: **1008 bytes**)
  - `SemanticTerm`: **992 bytes**, `TermExprPlan`: **400 bytes**, `CompiledExprEntry`: **216 bytes**
- **Schema footprint (`PoolEntries` deduplication)**:
  - W1 Fixed Binary (47 terms): 15 pool entries
  - W2a Repeated Multi-Msg (49 terms): 15 pool entries
  - W2b Repeated uint32x64 (3 terms): 5 pool entries
  - W3 Delimited Text CSV (22 terms): 4 pool entries
  - W4 Dynamic Expr Msg (6 terms): 6 pool entries
  - W5 Speculative Choice (8 terms): 5 pool entries
  - W6 Forward OVC Unparse (8 terms): 5 pool entries
- **Controlled General vs Fused Speedups (mean, 1000 iters)**:
  - Parse / Unparse W1 Fixed Binary: **1.22 µs** (3.05x) / **681 ns** (4.64x)
  - Parse / Unparse W2a Multi-Msg: **6.76 µs** (1.66x) / **4.67 µs** (1.82x)
  - Parse / Unparse W2b uint32x64: **1.25 µs** (6.11x) / **663 ns** (9.69x)
  - General parity maintained cleanly across W3 CSV (**7.02 µs** / **4.63 µs**), W4 Dynamic Expr (**8.34 µs** / **6.73 µs**), W5 Speculative Choice (**6.43 µs** / **1.12 µs**), and W6 Forward OVC (**1.31 µs** / **2.54 µs**).
- **Repo context index**: `graft build` succeeded cleanly (**6985 nodes, 13750 edges, 405 cards**).

---

## 5. Follow-Up Remarks

1. Several `#[cfg(test)]` unit test suites inside `crates/dfdl-core/src/kernel/` and `crates/dfdl-core/src/expr/eval/` still construct `ResolvedProperties` fixtures directly alongside the `#[cfg(test)]` compatibility shims in `parser/tests/mod.rs` and `element/mod.rs`; non-test runtime code has zero dependency on `ResolvedProperties` or `cold_props`.
2. Further optimization opportunity (out of scope here): `SemanticTerm` itself is 992 bytes; splitting cold `TermAnalysis` / infrequently accessed fields into a separate side-vector or bitpacked flags could reduce `SemanticTerm` stack/cache footprint if needed in future work.
