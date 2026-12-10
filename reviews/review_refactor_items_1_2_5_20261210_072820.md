# Post-Refactor Architecture & Conformance Review (Items 1, 2, and 5)

**Timestamp:** `2026-12-10 07:28:20 +0100`
**Scope:** Items **2**, **1**, and **5** from [review_codebase_architecture_maintainability_20261209_213454.md](file:///Users/jean-baptiste/AI-DFDL/reviews/review_codebase_architecture_maintainability_20261209_213454.md).

---

## 1. Summary of Implemented Changes

### Item 2 — Copy-Paste Drift Elimination
- **2a (Unparser Prefix-Length Convergence):** Added `fork_scratch` and `unparse_with_prefix_length` in [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs) and delegated simple ([unparser/element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/mod.rs)), nil, and complex prefix-length convergence loops (`MAX_PASSES = 4`) through the single shared implementation, ensuring uniform `est_init_bo` convergence and validation/warning rollback on scratch replays.
- **2b (Sequence Separator Matching):** Added `SeparatorMatchSpec` and `match_sequence_separator` in [parser/element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs) and unified all ordered and unordered ([unordered.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/unordered.rs)) prefix/infix/postfix separator match sites. Added unit coverage `test_unordered_separator_longer_enclosing_terminator_reports_enclosing_delim` in [parser/tests/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/tests/mod.rs).
- **2c (Single Source of Truth for DFDL Properties):** Introduced `PropertyNamespace` and `define_dfdl_properties!` in [keys.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/keys.rs), consolidating 136 DFDL/extension/internal keys and the 20 normative expression-capable keys. Integrated into [annotation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/annotation.rs) (preserving the 3-key `"ref" | "separatorPolicy" | "textNumberBase"` fallback without adding `textNumberBase` to `PropertyKey`), [entities.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/entities.rs), and [calc.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/calc.rs), while preserving the 3-key match invariant in `eval_dfdl_property`.

### Item 1 — Monolith Decomposition
- **1a (`eval/functions`):** Split `functions.rs` into 7 focused modules (`2,887` LOC total): [mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions/mod.rs) (`248`), [string.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions/string.rs) (`243`), [numeric.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions/numeric.rs) (`534`), [calendar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions/calendar.rs) (`381`), [casts.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions/casts.rs) (`659`), [dfdl.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions/dfdl.rs) (`538`), and [bitwise.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions/bitwise.rs) (`284`), sharing dispatch metadata via `FnCallCtx`.
- **1b (`parser/element/occurrence`):** Split `occurrence.rs` into 6 modules (`3,227` LOC total): [mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence/mod.rs) (`646`), [ivc.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence/ivc.rs) (`189`), [nil.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence/nil.rs) (`1,413`), [simple.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence/simple.rs) (`382`), [complex.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence/complex.rs) (`432`), and [statements.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence/statements.rs) (`165`).
- **1c (`parser/groups`):** Extracted sequence, choice, and group reference parsing from [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs) (`1,217` LOC) into [groups/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/groups/mod.rs) (`5`), [sequence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/groups/sequence.rs) (`987`), [choice.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/groups/choice.rs) (`573`), and [group_ref.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/groups/group_ref.rs) (`159`).
- **1d (`compiler/schema_doc`):** Split `schema_doc.rs` into [schema_doc/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc/mod.rs) (`605`), [types.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc/types.rs) (`575`), and [imports.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc/imports.rs) (`529`).
- **1e (`tdml/runner`):** Replaced the positional tuple `SchemaCacheKey` with a named struct in [tdml/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/mod.rs) (`278`), and decomposed `runner.rs` (`3,093` LOC before) into [upstream_defects.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/upstream_defects.rs) (`675`), [schema_resolver.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/schema_resolver.rs) (`686`), [roundtrip.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/roundtrip.rs) (`738`), and [runner.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs) (`1,021`). Eliminated duplicate `find_named_file_recursive_res`, unified diagnostic/warning finalization in `finalize_diagnostic_outcome`, and corrected the debug cluster filter in `print_tdml_debug_summary` to match `"unparse output bitstream mismatch"`.

### Item 5 — Test Suite Restructuring & Benchmark Extraction
- **Shared Test DSL:** Created [common/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/tests/common/mod.rs) (`190` LOC) and [test_dsl_smoke.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/tests/test_dsl_smoke.rs) (`60` LOC, 2 tests).
- **Mega-Test Decomposition:** Replaced `delimiters_and_edges.rs` (`16,053` LOC, 48 tests) and `suspensions_and_edge_cases.rs` (`12,865` LOC, 41 tests) without widening any `pub` visibility:
  - 9 public integration test suites (`55` tests total) in [crates/dfdl-core/tests/](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/tests):
    - [parser_delimiters_and_escapes.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/tests/parser_delimiters_and_escapes.rs) (`1,798` LOC, 9 tests)
    - [parser_occurs_and_groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/tests/parser_occurs_and_groups.rs) (`1,356` LOC, 6 tests)
    - [parser_pous_and_control_flow.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/tests/parser_pous_and_control_flow.rs) (`2,229` LOC, 3 tests)
    - [parser_framing_and_prefixes.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/tests/parser_framing_and_prefixes.rs) (`1,419` LOC, 5 tests)
    - [parser_vars_asserts_and_edges.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/tests/parser_vars_asserts_and_edges.rs) (`711` LOC, 5 tests)
    - [unparser_ovc_suspensions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/tests/unparser_ovc_suspensions.rs) (`1,801` LOC, 9 tests)
    - [unparser_dynamic_suspensions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/tests/unparser_dynamic_suspensions.rs) (`2,714` LOC, 4 tests)
    - [unparser_groups_occurs_and_framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/tests/unparser_groups_occurs_and_framing.rs) (`1,512` LOC, 7 tests)
    - [unparser_escapes_nils_and_scalars.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/tests/unparser_escapes_nils_and_scalars.rs) (`1,869` LOC, 7 tests)
  - 6 internal unit submodules (`34` tests total, including the 6 mock-layer tests requiring `#[cfg(test)] init_test_layers()` / `twoByteSwap`):
    - [internal_delimiters.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/tests/internal_delimiters.rs) (`2,972` LOC)
    - [internal_scalars_and_framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/tests/internal_scalars_and_framing.rs) (`3,602` LOC)
    - [internal_engine_and_pous.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/tests/internal_engine_and_pous.rs) (`2,199` LOC)
    - [internal_suspensions_and_choices.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/tests/internal_suspensions_and_choices.rs) (`2,146` LOC)
    - [internal_framing_and_escapes.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/tests/internal_framing_and_escapes.rs) (`1,404` LOC)
    - [internal_scalars_and_validation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/tests/internal_scalars_and_validation.rs) (`1,607` LOC)
- **JIT Benchmark Extraction:** Kept all correctness assertions active in [dfdl-jit/src/lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/lib.rs) (`1,219` LOC) and [test_faketdl_comparison.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/tests/test_faketdl_comparison.rs) (`313` LOC), and extracted the 5 heavy timing loops into `#[ignore = "microbenchmark; run with --ignored --release"]` tests (`bench_telemetry_256bit_jit_decode`, `bench_sub_byte_bitfields_jit_decode`, `bench_telemetry_256bit_jit_encode`, `bench_sub_byte_bitfields_jit_encode`, `bench_faketdl_three_way_comparison`).

---

## 2. Domain, Architecture & Safety Review Remarks

1. **DFDL 1.0 & TDML Semantics (`RoundTripMode` Default):** Caught and fixed a subtle semantic regression during Milestone 2 verification: TDML `roundTrip` / `defaultRoundTrip` attributes default to `RoundTripMode::None` when omitted (`OnePass` only applies when explicitly `"true"` or `"onePass"`). Full Apache Daffodil TDML suite verification (`185 passed; 0 failed`) confirmed zero behavioral regressions.
2. **Encapsulation & `#[no_std]` Integrity:** No `pub` surface was widened for the test split; mock-layer unit tests stay inside `internal_*` modules gated by `#[cfg(test)]`. Both `dfdl-core` (default `no_std + alloc` and `--features std`) and `dfdl-schema` (`--no-default-features`) compile cleanly under workspace `-D warnings` Clippy lints (`unwrap_used`, `expect_used`, `panic`, `indexing_slicing`, `arithmetic_side_effects`).
3. **Remaining Refactor Opportunities (Non-Blocking):**
   - [occurrence/nil.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence/nil.rs) (`1,413` LOC), [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs) (`1,217` LOC), and [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs) (`3,383` LOC) remain comparatively large and can be decomposed further in future targeted passes.
   - Five monolithic `internal_*` unit test functions (`internal_delimiters`, `internal_scalars_and_framing`, `internal_suspensions_and_choices`, etc.) still group multiple sub-scenarios inside single `#[test]` bodies; newly authored tests should prefer the concise [common/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/tests/common/mod.rs) DSL helpers.

---

## 3. Verification Results

| Check | Outcome |
|---|---|
| `cargo clippy --workspace --all-targets -- -D warnings` | Passed (0 errors, 0 warnings) |
| `cargo test -p dfdl-schema` | Passed (`189` unit tests; `0` failed) |
| `cargo check -p dfdl-schema --no-default-features` | Passed (0 errors, 0 warnings) |
| `cargo test -p dfdl-jit` | Passed (`15` unit + `3` integration; `5` `bench_*` ignored; `0` failed) |
| `cargo test -p dfdl-tests` (incl. `test_apache_daffodil_official_tdml_suite`) | Passed (`185` passed; `0` failed; `2` ignored) |
| `graft build` | Passed (`5330` nodes, `10357` edges, `308` cards) |
