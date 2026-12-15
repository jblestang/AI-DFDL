# Consolidation Pass Review — Architecture, Safety, DFDL Semantics, and CI (`2026-12-15 22:41:46`)

**Base Commit:** `2ee2123` (`chore/remove-unused-crates`)  
**Diff Scope:** `14 files changed, 1057 insertions(+), 233 deletions(-)` (`git diff --stat 2ee2123`)

---

## 1. Domain Findings & Verification

### A. CI & Workspace Lint Hygiene (P0)
- **`.github/workflows/ci.yml`**: Split the monolithic `tdml` CI job into separate `ogf` (`cargo test -p dfdl-tests ogf_dfdl10_conformance -- --nocapture`) and `tdml` (`cargo test --release -p dfdl-tests ...`) jobs so OGF DFDL 1.0 conformance runs cleanly without duplicating or blocking TDML verification.
- **`crates/dfdl-core/src/kernel/parser/element/mod.rs`**: Fixed `clippy::needless_bool` flagged in Linux CI by collapsing the branch into `Ok(!((...) || (...)))`.
- **Verification**: `cargo clippy --workspace --all-targets -- -D warnings` passed across all workspace crates with **0 errors and 0 warnings**.

### B. DFDL Expression Plan & Ancestor Context Soundness (P1)
- **`crates/dfdl-core/src/schema/semantic/expr_plan.rs`**: Added `propagate_context_overflow(terms, &mut info)` invoked right before returning `Ok(info)` in `build_static_dfs_info`, ensuring any ancestor context overflow (`> MAX_COMPILE_NODE_CONTEXTS`) propagates downward across all reachable descendants (including `Element` complex types, `Sequence` members, `Choice` branches, and `GroupRef` targets) instead of silently trusting truncated context tracking on deep nodes.
- **`crates/dfdl-core/src/schema/semantic/tests.rs`**: Added `test_gate5b_ancestor_context_overflow_propagates_to_descendants` exceeding `MAX_COMPILE_NODE_CONTEXTS`. Passed (`1 passed; 0 failed` when targeted earlier in the session, and included in `524 passed` in the full `--lib` run).

### C. Rust / `no_std + alloc` Semantic State & Shared Choice Dispatch (P1)
- **`crates/dfdl-core/src/kernel/state.rs` & `crates/dfdl-core/src/kernel/mod.rs`**:
  - Removed unused `OccurrenceId` and tightened exported types (`SlotError`, `SlotValue`, `SemanticCheckpoint`, `SlotBinding`, `read_dispatch_int_key`).
  - Added checked `SemanticCheckpoint` tracking `(undo_watermark, transaction_depth, occurs_index, bit_pos)` with bounded `undo_log` (`max_undo_entries`), returning typed `SlotError` variants on overflow, commit/rollback mismatch, or out-of-bounds slots rather than silently ignoring failures.
  - Implemented tree-backed `InfosetBuilderView::read_slot` using `builder.find_element_with_policy_checked(...)`.
  - Restricted `read_dispatch_int_key` to signed/unsigned integer slots (`CompactScalar::Unsigned | CompactScalar::Signed`) so booleans (`"true"` / `"false"`) and strings preserve canonical XPath formatting via `eval_expr`.
- **`crates/dfdl-core/src/kernel/validator/engine.rs`, `crates/dfdl-core/src/kernel/parser/groups/choice.rs`, `crates/dfdl-core/src/kernel/validator/tests.rs`**:
  - Migrated `PortableValidator` onto `SemanticCheckpoint`, checked `commit`/`rollback`, `write_retained_slot`, and `read_dispatch_int_key`.
  - Added `extract_simple_scalar_dispatch_path` in `ParserEngine::parse_choice_term` so predicate-free `{ path }` / `{ xs:string(path) }` `choiceDispatchKey` paths share the `InfosetBuilderView` + `read_dispatch_int_key` fast path and cleanly fall back to `eval_expr` for non-integer values, missing nodes, or errors.
  - Added `test_parser_engine_and_portable_validator_shared_choice_dispatch_parity` verifying parity between `ParserEngine` and `PortableValidator`.

### D. Capability Single Source of Truth & JIT Layout Deduplication (P2)
- **`crates/dfdl-core/src/schema/semantic/capability.rs`, `mod.rs`, `crates/dfdl-core/src/schema/ir/schema.rs`**:
  - Added `CapabilityGuard::PartialChoiceBranchFiltering { choice_term_id, skipped_branches }` and `guards: Vec<CapabilityGuard>` on `CapabilityReport`, surfacing partial JIT choice fallback explicitly rather than hiding skipped branches.
  - Fixed `FullInterpreter` subtree term counting via `count_reachable_terms(schema, root_id)` instead of over-counting detached terms across `schema.terms()`.
  - Added `analyze_choice_branch_capability` and `CompiledSchema::check_choice_branch_capability` and unit test `test_capability_full_interpreter_subtree_count_and_choice_guards`.
- **`crates/dfdl-core/src/kernel/validator/plan.rs`**: Updated the two `CapabilityReport { ... }` construction sites with `guards: alloc::vec::Vec::new()`.
- **`crates/dfdl-jit/src/layout.rs`**: Deleted the duplicated `JitRecordLayout::check_common_unsupported_props` helper, its 5 call sites (`from_subtree`, `Sequence`, `Element`, `Choice`, `GroupRef`), and unused `ParseUnparsePolicy`, `ResolvedProperties`, and `TermAnalysis` imports (`+14/-110 lines` in `layout.rs`), and wired `schema.check_choice_branch_capability(..., BackendProfile::NativeJitDecoder)` into the `TermKind::Choice` branch loop so unsupported branches return clear reasons and increment `discriminant_counter` without duplicating property checks.

---

## 2. Final Verification Results

All checks below ran after the final edit:

| Check | Command | Observed Result |
| --- | --- | --- |
| **Workspace Clippy** | `cargo clippy --workspace --all-targets -- -D warnings` | Passed (0 errors, 0 warnings) |
| **`no_std` Host** | `cargo check --no-default-features -p dfdl-core -p dfdl-schema -p dfdl-xml -p dfdl-regex -p dfdl-layers` | Passed |
| **`no_std` Embedded ARM** | `cargo check --target thumbv7m-none-eabi --no-default-features -p dfdl-core -p dfdl-schema -p dfdl-xml -p dfdl-regex -p dfdl-layers` | Passed |
| **`dfdl-core` Unit Tests** | `cargo test -p dfdl-core --lib` | `524 passed; 0 failed; 0 ignored` |
| **`dfdl-core` Integration Tests** | `cargo test -p dfdl-core --tests` | All 10 integration suites (`9+5+6+3+5+2+4+7+7+9 = 57` tests) + `524` lib unit tests passed (`0 failed`) |
| **`dfdl-jit` Tests** | `cargo test -p dfdl-jit` | `23 passed; 0 failed; 4 ignored` unit + `1` `test_dump_assembly` + `2` (`1 ignored`) `test_faketdl_comparison` (`0 failed`) |
| **`dfdl-benchmark` Tests** | `cargo test -p dfdl-benchmark` | `17 passed; 0 failed` |
| **OGF DFDL 1.0 Conformance** | `cargo test -p dfdl-tests ogf_dfdl10_conformance -- --nocapture` | `9 passed; 0 failed` (`187 filtered out`) |
| **Apache Daffodil TDML Suite** | `cargo test --release -p dfdl-tests tests::tdml_core::test_apache_daffodil_official_tdml_suite -- --exact --nocapture` | `4619 passed (98.5%)`, `68 xfailed (1.5%)`, `0 failed (0.0%)` across 188 executed suites (2 known malformed skipped) |
| **Graft Knowledge Graph** | `graft build` | Exited 0 (re-indexed 398 files) |

---

## 3. Verdict & Residual Notes
- **Approved / Consolidation Complete:** All P0, P1, and P2 consolidation targets are verified with zero warnings, zero regressions on `no_std` (`thumbv7m-none-eabi`), `dfdl-jit`, OGF DFDL 1.0, and the Apache Daffodil TDML suite.
- **Residual Notes:** Pre-existing untracked directory `crates/dfdl-regex/graft/` and the newly generated review file remain outside commit `2ee2123`.
