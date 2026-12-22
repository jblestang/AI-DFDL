# Wave 4 Remediation & Domain Review Report (`AUD-21`)

- **Timestamp:** `2026-12-22 20:45:41 +0100`
- **Repository:** `/Users/jean-baptiste/AI-DFDL` (working tree on `chore/remove-unused-crates`, HEAD `af7a5dba7db54a1b9298641b097802d50af34972`, uncommitted)
- **Scope:** Wave 4 (`AUD-21` — single-source-of-truth SIR property introspection, illegal-state elimination for `RuntimeValue::Dynamic`, and typed single-pass `LoweredVarStmt` lowering)
- **Explicit User Constraints Honored:**
  1. **`pest` retained untouched** — Wave 2 already mitigated the process-global `AtomicUsize` race via `init_pest_call_limit()` (`DEFAULT_PEST_CALL_LIMIT = 100_000`).
  2. **Inline `<xs:complexType>` annotations retained as warning** — required by two Daffodil compatibility tests in `crates/dfdl-tests/tests/daffodil/section07/annotations/annotations.tdml:154-186` (named `<xs:complexType>` annotations raise SDE per Wave 2 `AUD-08`).
  3. No `git add` / `git commit` run; `GFD.240.pdf`, `*.pcap`, and `scratch/` untouched.

---

## 1. Changes Implemented

### Phase 4A — Single Source of Truth for `dfdl:property()` Introspection
- Deleted the ~555-line HIR mirror (`lookup_dfdl_property` and `lookup_dfdl_property_ast`) and unused `DFDLErrorKind`/`DFDLResult` imports from `crates/dfdl-hir/src/ir/properties.rs` (`-561` lines net).
- Updated doc comments in `crates/dfdl-sir/src/semantic/property_lookup.rs` to declare `SemanticSchema::lookup_dfdl_property` and `lookup_dfdl_property_ast` the single authoritative implementation (removing stale HIR-parity claims).
- Migrated all test callers in `crates/dfdl-hir/src/ir/tests.rs`, `crates/dfdl-hir/src/properties/tests.rs`, and `crates/dfdl-parser/src/numbers/tests/wave_text_numbers.rs` to lower `ResolvedProperties` into a 1-term `SemanticSchema` and query SIR directly.
- Converted `test_sir_lookup_dfdl_property_parity_with_hir` and `test_sir_lookup_dfdl_property_inherited_and_static_parity` in `crates/dfdl-hir/src/lowering/tests.rs` from HIR-vs-SIR differential loops into direct golden assertions covering defaults, dynamic expressions + AST presence, constant overrides (`%HT;`, `{{lit`, `""` TZ), inherited sequence/choice properties, empty `""` vs absent delimiters, and negative `"unknownProperty"` / `"dfdl:encoding"` SDE probes.

### Phase 4B — Tighten `RuntimeValue<T>::Dynamic(Option<ExprId>)` → `Dynamic(ExprId)`
- Tightened `RuntimeValue<T>::Dynamic(ExprId)` in `crates/dfdl-sir/src/semantic/expr_plan.rs`, eliminating the unrepresentable unbound `Dynamic(None)` state by construction and removing `bind_expr_id`.
- Deleted `PhysicalCodecPlan::bind_expr_ids` and its unused `TermExprPlan` import in `crates/dfdl-sir/src/semantic/codec.rs` (`-62` lines net).
- Reordered `expr_plan::lower_expr_and_suspension_plans(...)` ahead of Phase 2 in `crates/dfdl-hir/src/lowering/mod.rs` (Phase 1B) so every codec and statement receives concrete `ExprId`/`VarSlot` handles on initial construction.
- Updated `codec_from_simple_type`, `codec_from_wire_simple_type`, `codec_from_binary_simple_type`, `codec_from_text_simple_type`, and `resolve_{byte_order,encoding,float_rep}_prop` in `crates/dfdl-hir/src/lowering/codec.rs` to take `expr_plan: &TermExprPlan` and return `DFDLResult<...>`, failing cleanly with `DFDLErrorKind::InternalInvariant` if a dynamic property expression lacks a compiled `ExprId`.
- Simplified `SemanticSchema::verify_codec_runtime_values` in `crates/dfdl-sir/src/semantic/lowering/verify.rs` to validate `eid: ExprId` directly without a `Dynamic(None)` branch.
- Updated `crates/dfdl-hir/src/lowering/tests.rs` (`test_pr4_runtime_value_and_statement_flags`, 11 direct `codec_from_simple_type` calls, and `test_aud_17_02_runtime_value_dynamic_none_rejected` verifying both missing-`ExprId` lowering error and out-of-bounds `RuntimeValue::Dynamic(ExprId(9999))`).

### Phase 4C — Typed Single-Pass `LoweredVarStmt`
- Introduced `VarBindingTarget` (`Slot(VarSlot) | DynamicByName`) and `VarInitValue` (`None | Literal(String) | Expr(ExprId)`) in `crates/dfdl-sir/src/semantic/validation.rs` (re-exported from `crates/dfdl-sir/src/semantic/mod.rs`), refactoring `LoweredVarStmt` to `{ var_name, target, init, source_line }` with convenience accessors `slot()`, `expr_id()`, and `literal_value()`.
- Fixed orphaned doc comments above `VarBindingTarget` and placed DFDL 1.0 §7.7.2 / §7.7.3 references directly on `LoweredVarStmt`.
- Updated `statement_plan_from_term(term: &CompiledTerm, expr_plan: &TermExprPlan)` in `crates/dfdl-hir/src/lowering/validation.rs` to construct finalized `LoweredVarStmt` values directly in one pass.
- Deleted the ~65-line duplicate `set_vars`/`nvi_vars` backpatching block and unused `LoweredVarStmt` import from `crates/dfdl-hir/src/lowering/mod.rs`.
- Updated `crates/dfdl-hir/src/lowering/invariants.rs` to pass `schema.expr_plan(sem_term.id)` into `statement_plan_from_term`.
- Updated all runtime statement consumers in `crates/dfdl-parser/src/lib.rs` and `crates/dfdl-unparser/src/suspensions.rs` to use `.slot()`, `.expr_id()`, and `.literal_value()`.
- Added `mutate_statement_plan_for_test` in `crates/dfdl-sir/src/semantic/lowering/pools.rs` (`#[cfg(any(test, feature = "test-helpers"))]`) and added `test_aud_21_lowered_var_stmt_invariants` verifying accessors, single-pass lowering, and `verify_self_invariants()` rejection of out-of-bounds `VarInitValue::Expr(ExprId(9999))`.

### Incident Caught & Resolved During Verification
- During the initial workspace test run, `dfdl-hir` doctests caught a half-merged edit inside `crates/dfdl-hir/src/lowering/codec.rs` (timestamped `20:41`, leaving duplicated signatures/return lines). All 10 hunks were repaired cleanly and the entire 9-point verification suite was re-run from scratch against the final tree, passing 9/9.

---

## 2. Diff Summary (Wave 4 — 18 Files)

`1,031 insertions(+), 1,128 deletions(-)` (net **−97 LOC** overall even after adding golden SIR property assertions and `AUD-21` invariant tests; ~700+ lines of duplicate/backpatching production code eliminated).

| File | Diff |
|---|---|
| `crates/dfdl-hir/src/ir/properties.rs` | −561 lines (mirror removed) |
| `crates/dfdl-hir/src/lowering/mod.rs` | −201 lines net (Phase 1B reorder + backpatch block removed) |
| `crates/dfdl-sir/src/semantic/codec.rs` | −62 lines net (`bind_expr_ids` removed) |
| `crates/dfdl-hir/src/lowering/codec.rs` | +185/− (fallible single-pass `expr_plan` threading) |
| `crates/dfdl-hir/src/lowering/validation.rs` | single-pass typed `LoweredVarStmt` construction |
| `crates/dfdl-hir/src/lowering/invariants.rs` | `expr_plan` passed into `statement_plan_from_term` |
| `crates/dfdl-sir/src/semantic/expr_plan.rs` | `RuntimeValue::Dynamic(ExprId)` |
| `crates/dfdl-sir/src/semantic/validation.rs` | `VarBindingTarget`, `VarInitValue`, `LoweredVarStmt` |
| `crates/dfdl-sir/src/semantic/mod.rs` | re-exports |
| `crates/dfdl-sir/src/semantic/property_lookup.rs` | single-source-of-truth doc updates |
| `crates/dfdl-sir/src/semantic/lowering/verify.rs` | direct `ExprId` validation + `VarInitValue::Expr` check |
| `crates/dfdl-sir/src/semantic/lowering/pools.rs` | `mutate_statement_plan_for_test` |
| `crates/dfdl-parser/src/lib.rs` | accessor migration |
| `crates/dfdl-unparser/src/suspensions.rs` | accessor migration |
| `crates/dfdl-hir/src/ir/tests.rs` | SIR lookup helper migration |
| `crates/dfdl-hir/src/properties/tests.rs` | SIR lookup helper migration |
| `crates/dfdl-parser/src/numbers/tests/wave_text_numbers.rs` | SIR lookup helper migration |
| `crates/dfdl-hir/src/lowering/tests.rs` | codec/stmt/golden/negative invariant tests |

---

## 3. Domain Review Remarks

1. **Rust Type Safety & Idiomaticity:** Strong improvement. Both `RuntimeValue::Dynamic(Option<ExprId>)` and the `(slot: Option<VarSlot>, expr_id: Option<ExprId>, literal_value: Option<String>)` product type previously permitted illegal runtime states (`Dynamic(None)`, simultaneous `expr_id` + `literal_value`). Replacing them with `Dynamic(ExprId)`, `VarBindingTarget`, and `VarInitValue` enforces validity at compile time with zero runtime overhead.
2. **Compiler Architecture & Maintainability:** Eliminating the dual HIR/SIR `lookup_dfdl_property` mirror removes a chronic drift hazard (~555 LOC). Moving `lower_expr_and_suspension_plans` to Phase 1B eliminates an entire two-phase placeholder/backpatch dance in `lowering/mod.rs`. Future property additions now require editing only `dfdl-sir::SemanticSchema::lookup_dfdl_property`.
3. **DFDL 1.0 Conformance & Error Semantics:** All 4,607 passing TDML tests and all 156 fallback-conformance tests remain intact with 0 regressions; `resolve_{byte_order,encoding,float_rep}_prop` now surfaces missing dynamic `ExprId`s strictly as `DFDLErrorKind::InternalInvariant` instead of silently leaving `None` placeholders. Note that no valid TDML or real-world JPEG schema triggered `InternalInvariant`.
4. **Safety & `no_std` Compliance:** Zero warnings under `cargo clippy --workspace --all-targets -- -D warnings`, zero `fmt` diffs, and all 16 core `#![no_std]` crates compile cleanly with `--no-default-features`.
5. **Minor Follow-up (non-blocking, post-audit):** Consider renaming `test_sir_lookup_dfdl_property_parity_with_hir` and `test_sir_lookup_dfdl_property_inherited_and_static_parity` in a cosmetic cleanup pass so their identifiers also reflect golden SIR introspection rather than legacy HIR parity. Also note that `pest` remains pinned with Wave 2's global `init_pest_call_limit()` mitigation per user direction; a future swap to a bounded/re-entrant regex parser can be revisited if per-schema custom call limits are ever required.

---

## 4. Measured 9-Point Wave 4 Verification Results

| # | Check | Result |
|---|---|---|
| 1 | `cargo fmt --all && cargo fmt --all -- --check` | **PASS** (0 diffs) |
| 2 | `cargo clippy --workspace --all-targets -- -D warnings` | **PASS** (0 warnings) |
| 3 | 16 core `#![no_std]` crates (`--no-default-features`) | **PASS** (16/16) |
| 4 | `dfdl-tests --test differential_backend_parity` | **PASS** (2/2; `schemas=27, validator_eligible=12, jit_eligible=8, total_vectors=950`, 0.19s) |
| 5 | `dfdl-fallback-conformance` | **PASS** (6/6 test fns; **156/156** cases: 3+8+13+8+20+104, 0 xfailed, 0 failed, 0.20s) |
| 6 | `dfdl-tests --lib test_apache_daffodil_official_tdml_suite_` | **PASS** (2/2, 0.08s) |
| 7 | `cargo test --workspace` (excl. full TDML & JPEG) | **PASS** (**1,404 passed / 0 failed / 9 ignored**) |
| 8 | `cargo test --release` official Daffodil TDML suite | **PASS** (**4,607 passed [98.3%] / 80 XFailed [1.7%] / 0 failed [0.0%]**, 8.99s) |
| 9 | `cargo test --release` DFDLSchemas JPEG suite | **PASS** (**8/8**: JPEG 6/6, JPEG-main 2/2, 45.53s) |

*(Note: workspace test count increased from 1,403 in Wave 3 to **1,404** in Wave 4 with the addition of `test_aud_21_lowered_var_stmt_invariants`.)*

---

## 5. Full Audit Closure Summary (`AUD-01`–`AUD-21`)

| Wave | Findings | Review Report | Status |
|---|---|---|---|
| Wave 1 | `AUD-01`–`AUD-03` | `reviews/review_wave1_remediation_20261222_193518.md` | Resolved & Verified |
| Wave 2 | `AUD-04`–`AUD-12` | `reviews/review_wave2_remediation_20261222_195931.md` | Resolved & Verified *(incl. `pest` `init_pest_call_limit()` mitigation; inline `<xs:complexType>` retained as warning for TDML)* |
| Wave 3 | `AUD-13`–`AUD-20` | `reviews/review_wave3_remediation_20261222_202238.md` | Resolved & Verified |
| Wave 4 | `AUD-21` | `reviews/review_wave4_remediation_20261222_204541.md` | Resolved & Verified *(`pest` retained untouched per user direction)* |

All 21 findings from `reviews/independent_technical_audit_20261222_182000.md` are now **closed and verified**.
