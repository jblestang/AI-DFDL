# Hardening, Occurrence Scoping, Differential Equivalence & XFAIL Audit Review (`2026-12-15 23:14:53`)

**Base Commit:** `565b489` (`chore/remove-unused-crates`)  
**Diff Scope:** `9 files changed, 1238 insertions(+), 190 deletions(-)` (`git diff --stat 565b489`)

---

## 1. Domain Review Across Review Action Items

### A. Rust / `no_std + alloc` / Embedded ARM Safety (`SemanticCheckpoint` & `ScopeId`)
- **[`crates/dfdl-core/src/kernel/state.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/state.rs), [`crates/dfdl-core/src/kernel/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/mod.rs), [`crates/dfdl-core/src/kernel/validator/engine.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/validator/engine.rs):**
  - Made `SemanticCheckpoint` move-only (no `Copy`, no `Clone`) carrying `(store_id, tx_id, undo_watermark, scope_depth, scope_saved_watermark, occurs_index, bit_pos)`.
  - Replaced `AtomicU64` temptation with **`AtomicU32`** store IDs (`NEXT_STORE_ID`, skipping `0`) paired with per-store monotonic `u64` transaction IDs so `thumbv7m-none-eabi` (Cortex-M3) compiles without 64-bit atomics.
  - Added manual `Clone` allocating a fresh `store_id` and clean transaction state (`active_tx_ids`, `undo_log`) so cloned-store tokens fail with `SlotError::InvalidCheckpoint`, alongside post-`reset()` and out-of-order tokens.
  - Combined slot storage into a single `Vec<(CompactScalar, ScopeId)>` accessed strictly via `.get()` / `.get_mut()` (zero panicking slice indexing under `-D clippy::indexing_slicing`).
  - Added `ScopeId`, `push_scope` / `pop_scope` LIFO guards, `read_slot_in_current_scope`, atomic `JournalExhausted` checks before mutation, `scope_saved_watermark` truncation on `rollback`, and `read_non_negative_usize`.

### B. DFDL Path / Function Semantics & Second Consumer Migration (`choiceDispatchKey` + `occursCount`)
- **[`crates/dfdl-core/src/expr/eval/navigation.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs):** Extracted `normalize_axis_step`, `axis_step_ns_mismatch_with_ns`, `normalize_plain_infoset_path`, and `paths_refer_to_same_node_with_ns` so `InfosetBuilderView::read_slot` validates `self::` / `parent::` axis names/namespaces, past-root navigation (`PastRootNavigation`), and self-reference detection identically to `resolve_path`, while preserving errors via `Err(SlotError::LookupError)` rather than flattening into `SlotValue::Unavailable`.
- **[`crates/dfdl-core/src/kernel/parser/groups/choice.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/groups/choice.rs):** Updated `extract_simple_scalar_dispatch_path` to resolve the function QName via `resolve_fn_target` + `get_global_function_registry`, rejecting rebound `xs:` prefixes and UDF overrides while accepting genuine `xs:string`, `xsd:string`, and `fn:string`.
- **[`crates/dfdl-core/src/kernel/parser/element/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs) & [`crates/dfdl-core/src/kernel/parser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs):** Migrated predicate-free `ExprAst::Path` `dfdl:occursCount` expressions through `InfosetBuilderView` + `read_non_negative_usize` (falling back to `eval_expr` on negative/non-integer/error cases to preserve exact diagnostics and coercion), guarded by `#[cfg(test)] force_general_expr_eval`.

### C. Graph Complexity (`count_reachable_terms`) & Differential Testing
- **[`crates/dfdl-core/src/schema/semantic/capability.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/capability.rs):** Replaced `Vec::contains` in `count_reachable_terms` with a dense `alloc::vec![false; schema.terms().len()]` bitmap accessed via `.get()` / `.get_mut()` ($O(V + E)$), verified by `test_count_reachable_terms_shared_dag_and_detached`.
- **[`crates/dfdl-core/src/kernel/parser/tests/basics_and_choices.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/tests/basics_and_choices.rs):** Added `test_differential_fast_path_vs_general_eval_choice_dispatch_and_occurs_count` verifying exact infoset and error `(kind, code)` parity across `force_general_expr_eval = false` vs `true` for repeated `occursCount`, negative count errors, `parent::root` / `parent::wrongRoot`, `../../tag` past-root navigation, `self::pkt` / `self::wrong`, missing element `../noSuchTag`, `Boolean` vs integer lexical formatting, strict coercion, `xsd:` vs rebound `xs:` prefixes, and Clark `{urn:test}tag` paths.

### D. Independent Audit of the 68 TDML XFAIL Entries
- Recorded in [`reviews/audit_tdml_xfails_20261215_231207.md`](file:///Users/jean-baptiste/AI-DFDL/reviews/audit_tdml_xfails_20261215_231207.md): all **68** unique entries in `UPSTREAM_TDML_DEFECTS` map cleanly (`29` upstream fixture/JVM SPI/typo issues, `37` stricter DFDL 1.0/XPath 2.0/canonical unparse divergences, and `2` implementation/policy caveats flagged for follow-up: `xsDateTime_constructor_03` sub-ms precision and `InputValueCalc_global_elem`).

---

## 2. Verification Summary (All Run After Final Edits)

| Check | Command | Observed Result |
| --- | --- | --- |
| **Workspace Clippy** | `cargo clippy --workspace --all-targets -- -D warnings` | Passed (0 errors, 0 warnings) |
| **`no_std` Host** | `cargo check --no-default-features -p dfdl-core -p dfdl-schema -p dfdl-xml -p dfdl-regex -p dfdl-layers` | Passed |
| **`no_std` Embedded ARM** | `cargo check --target thumbv7m-none-eabi --no-default-features -p dfdl-core -p dfdl-schema -p dfdl-xml -p dfdl-regex -p dfdl-layers` | Passed |
| **`dfdl-core` Unit Tests** | `cargo test -p dfdl-core --lib` | `527 passed; 0 failed; 0 ignored` |
| **`dfdl-core` Integration Tests** | `cargo test -p dfdl-core --tests` | All `10` integration suites (`9+5+6+3+5+2+4+7+7+9 = 57` tests) + `527` unit tests passed (`0 failed`) |
| **`dfdl-jit` Tests** | `cargo test -p dfdl-jit` | `23 passed; 0 failed; 4 ignored` unit + `1` `test_dump_assembly` + `2` (`1 ignored`) `test_faketdl_comparison` (`0 failed`) |
| **`dfdl-benchmark` Tests** | `cargo test -p dfdl-benchmark` | `17 passed; 0 failed` |
| **OGF DFDL 1.0 Conformance** | `cargo test -p dfdl-tests ogf_dfdl10_conformance -- --nocapture` | `9 passed; 0 failed` (`187 filtered out`) |
| **Apache Daffodil TDML Suite** | `cargo test --release -p dfdl-tests tests::tdml_core::test_apache_daffodil_official_tdml_suite -- --exact --nocapture` | `4619 passed (98.5%)`, `68 xfailed (1.5%)`, `0 failed (0.0%)` across `188` executed suites (`2` known malformed skipped) |
| **Graft Knowledge Graph** | `graft build` | Exited 0 (`6580` nodes, `12997` edges, `398` cards) |
