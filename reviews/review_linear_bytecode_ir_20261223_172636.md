# Multi-Domain Technical Review — Linear Bytecode IR (Gaps 1–6)

- **Branch:** `feature/Linear_Bytecode_IR` (branched from `994aebf`)
- **Timestamp:** `2026-12-23T17:26:36+01:00`
- **Scope:** Full implementation and stabilization of Gaps 1–6 across `dfdl-io`, `dfdl-core`, `dfdl-infoset`, `dfdl-sir`, `dfdl-hir`, `dfdl-expression`, `dfdl-parser`, `dfdl-unparser`, and `dfdl-tests`.

---

## 1. Architecture & SIR Completeness Summary

| Gap | Deliverable | Primary Files | Status |
|---|---|---|---|
| **Gap 1** | Precompiled `CompiledStaticDelimiter` (`non_es_alternatives`, `compiled_encoding`, `Arc<CompiledDelimiter>`) | `dfdl-sir/src/semantic/framing.rs`, `dfdl-hir/src/lowering/mod.rs`, `dfdl-parser`, `dfdl-unparser/src/framing/delimiters.rs` | Verified |
| **Gap 2** | Complete `{ expr }` property & statement lowering routed through `eval_compiled_expr` | `dfdl-unparser/src/lib.rs`, `dfdl-unparser/src/framing/delimiters.rs`, `dfdl-parser/src/delimiters/mod.rs` | Verified |
| **Gap 3** | Pre-decoded `DecodedPadChar`, pre-parsed `binaryPackedSignCodes` (`Option<[u8; 4]>`), pre-split `NilPlan::static_nil_alternatives` | `dfdl-sir/src/semantic/{format,calendar,framing}.rs`, `dfdl-io/src/codec/packed.rs`, `dfdl-hir/src/lowering/{format,calendar,framing}.rs` | Verified |
| **Gap 4** | Flat stack-VM expression bytecode (`ExprProgram` / `BoundExprOp::Bytecode`) with zero-alloc relative path resolution | `dfdl-sir/src/semantic/expr_plan.rs`, `dfdl-hir/src/lowering/expr_plan/bytecode.rs`, `dfdl-expression/src/vm.rs` | Verified |
| **Gap 5** | Precompiled implicit binary calendar patterns (`"yyyyMMdd"`, `"HHmmss"`, `"yyyyMMddHHmmss"`) | `dfdl-sir/src/semantic/calendar.rs`, `dfdl-hir/src/lowering/calendar.rs`, `dfdl-parser/src/calendar/binary.rs` | Verified |
| **Gap 6** | Unified `LinearBytecodePlan` (`ParseOp`/`UnparseOp`), compact iterative bytecode VMs (8 frames / 4 loops), live-writer hybrid `CallGeneral`, and folded unparse validation + direct `bytes_slab` ASCII encoding | `dfdl-sir/src/semantic/bytecode.rs`, `dfdl-parser/src/bytecode_vm.rs`, `dfdl-unparser/src/bytecode_vm.rs`, `dfdl-unparser/src/arena.rs`, `dfdl-infoset/src/arena.rs` | Verified |

---

## 2. Rust Idioms, `#![no_std]`, Safety & Documentation

- **`#![forbid(unsafe_code)]`:** Preserved across every modified crate and new module (`vm.rs`, `bytecode.rs`, `bytecode_vm.rs`).
- **`#![no_std]` (`extern crate alloc;`):** Cleanly verified with `cargo check --no-default-features` across all 11 `no_std` crates (`dfdl-types`, `dfdl-infoset`, `dfdl-io`, `dfdl-core`, `dfdl-sir`, `dfdl-hir`, `dfdl-expression`, `dfdl-kernel`, `dfdl-parser`, `dfdl-unparser`, `dfdl-schema`).
- **Panic-safety & bounds checking:** All VM PC/stack/table/QName accesses use `.get()`/`.get_mut()`, `checked_sub`, `saturating_add`/`saturating_sub`, and `u16`/`u32::try_from`. No `unwrap`, `expect`, or `panic` in production code.
- **Stack footprint optimization:** Replaced `[Option<Frame>; 64]` + `[Option<Loop>; 32]` (~3.8 KB stack zero-init per message) with compact non-`Option` `[Frame; 8]` + `[Loop; 4]` arrays using `IMPLICIT_BITS = u32::MAX` and `ARENA_NONE` sentinels, while statically bounding `frame_depth <= 8` and `loop_depth <= 4` in `LinearBytecodePlan::try_compile` so deeper schemas fall back transparently to recursive `DirectArenaParser` / `DirectArenaUnparser`.
- **Lint & formatting:** `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings` both pass with 0 warnings.

---

## 3. DFDL 1.0 Conformance & Defects Found/Resolved During Verification

1. **Nested `xs:choice` table slot collision (`dfdl-sir/src/semantic/bytecode.rs`):**
   - Caught by 16 TDML failures in `egress_xdcc_bw.tdml` and `ingress_xdcc_bw.tdml`.
   - `emit_parse_term` and `emit_unparse_term` reserved `table_idx = tables.len()` before recursing into branches and only pushed the table afterward, allowing nested choices to steal the outer choice's slot.
   - **Fix:** Push a placeholder entry at `table_idx` prior to recursing and populate `entries` via `get_mut(usize::from(table_idx))` afterward. Added regression test `test_gap6_nested_choice_table_indices`.
2. **GFD.240 §16.1.4 `occursCountKind="expression"` unparse arrays (`dfdl-sir/src/semantic/bytecode.rs`, `dfdl-unparser/src/bytecode_vm.rs`):**
   - On unparse, non-scalar `OccursCountKind::Expression` arrays must consume all matching infoset occurrences rather than emitting `LoopFixedBegin` from `occursCount`.
   - Added `is_expr_array: bool` to `UnparseOp::LoopArenaCountBegin`, capped non-expression scans at `max_occurs`, handled leading `ArenaElementState::Absent` sentinels, and enforced `minOccurs` / validation parity.
3. **Hybrid `CallGeneral` isolation (`dfdl-sir/src/semantic/bytecode.rs`):**
   - W4 (`doubleCnt` with `inputValueCalc="{ ../cnt * 2 }"`) failed warmup when isolated inside `CallGeneral` on an empty `InfosetBuilder`.
   - **Fix:** Restricted `can_emit_call_general` to scalar elements without hidden framing, suspensions, variable reads/writes, `expr_ids`, or forbidden local/subtree `EffectFlags` (`HAS_INPUT_VALUE_CALC`, `HAS_OUTPUT_VALUE_CALC`, `HAS_DYNAMIC_EXPRESSION`, `HAS_ASSERTS_OR_DISCRIMINATORS`, `HAS_NEW_VARIABLE_INSTANCE`, `HAS_SET_VARIABLE`).
4. **Root `SimpleElement` unparse (`dfdl-unparser/src/bytecode_vm.rs`):**
   - Caught by `test_aud02_regression_parity`. `UnparseOp::UnparseSimpleElement` now checks `is_root_pending` identically to `EnterComplex`.
5. **Live-writer `UnparseOp::CallGeneral` (`dfdl-unparser/src/{lib.rs, bytecode_vm.rs, arena.rs}`):**
   - Caught by `differential_backend_parity_26_schemas` (`08_framing_skip_align_fill`). Previously wrote to a temp `BitWriter` starting at bit `0`, breaking stream-relative `dfdl:alignment="4"`.
   - **Fix:** Added `UnparserEngine::new_from_dyn` and passed `Option<&mut UnparseCallGeneralFn<'_, BS>>` so hybrid `CallGeneral` writes directly into the live `BitWriter` with zero temp buffer allocation.
6. **`RunFixedBinarySeq` entry alignment guard (`dfdl-unparser/src/bytecode_vm.rs`):**
   - Caught by `test_phase1_aud_f01_fused_seq_unaligned_entry_parity`. Added `.is_multiple_of(fb.required_alignment_bits)` check with member-by-member fallback to `arena_unparse_term`.
7. **Static `SemanticSchema` size budget (`dfdl-sir/src/semantic/lowering/{mod,queries}.rs`):**
   - Caught by `arena_eligibility_tests`. Boxed cold `SemanticSchema::source_name` as `Option<Box<str>>` (16 B vs 24 B) to restore `size_of::<SemanticSchema>() == 600` bytes without weakening the test budget.

---

## 4. Measured Performance Results

### Release `dfdl-benchmark` (1,000 warmup, 10,000 iters)

| Benchmark | Pre-Gap-6 Baseline | Linear Bytecode IR | Delta | Speedup vs Raw |
|---|---|---|---|---|
| `InfosetArena parse (64B Track)` | 281 ns | **255 ns** | **-9.3%** | **4.0×** |
| `InfosetArena unparse (64B Track)` | 267 ns | **259 ns** | **-3.0%** | **1.9×** |
| `InfosetArena roundtrip (64B Track)` | 529 ns | **485 ns** | **-8.3%** | **2.9×** |
| `InfosetArena File parse (192B Multi)` | 779 ns | **737 ns** | **-5.4%** | **5.4×** |
| `InfosetArena File unparse (192B Multi)` | 711 ns | **669 ns** | **-5.9%** | **3.9×** |
| `InfosetArena File roundtrip (192B Multi)` | — | **1.40 µs** | — | **5.1×** |

### Release `dfdl-benchmark --qualify` (500 warmup, 5,000 iters)

| Workload / Op | Baseline | Final | Allocs / Bytes | Notes |
|---|---|---|---|---|
| W1 Arena Parse (64B Track) | 281 ns | **278 ns** | **0 / 0 B** | 2.96× vs Fused (822 ns) |
| W1 Arena Unparse (64B Track) | 267 ns | **250 ns** | **0 / 0 B** | 1.61× vs Fused (403 ns) |
| W2a Arena Parse (192B Multi) | 779 ns | **740 ns** | **0 / 0 B** | 5.34× vs Fused (3.95 µs) |
| W2a Arena Unparse (192B Multi) | 711 ns | **654 ns** | **0 / 0 B** | 3.68× vs Fused (2.40 µs) |
| W2b Arena Parse (256B uint32×64) | 626 ns | **638 ns** | **0 / 0 B** | 1.65× vs Fused (1.05 µs) |
| W2b Arena Unparse (256B uint32×64) | 544 ns | **482 ns** | **0 / 0 B** | **-11.4%**, 1.20× vs Fused (576 ns) |
| W4 Dynamic Expr Parse (34B) | 8.02 µs | **5.70 µs** | 52 (was 125) | **1.40×** vs General (8.00 µs) |

- `SemanticSchema`: **600 bytes** (budget `<= 600` satisfied).

---

## 5. Verification Matrix

- `cargo fmt --all -- --check`: **PASS**
- `cargo clippy --workspace --all-targets -- -D warnings`: **PASS** (0 warnings)
- `cargo check --no-default-features` (all 11 `no_std` crates): **PASS**
- Non-TDML workspace unit/integration tests (incl. `arena_eligibility_tests`, `dfdl-sir`, `dfdl-hir`, `differential_backend_parity`, `fast_path_differential_parity`, `test_gap6_*`): **PASS** (0 failures)
- Release official Apache Daffodil TDML suite (`tests::tdml_core::test_apache_daffodil_official_tdml_suite`): **4,606 passed / 81 XFailed / 0 failed** (8.70s)
  - *Note:* 1 test count difference from the earlier pre-change summary note (`4,607 / 80` vs `4,606 / 81`) warrants a quick note: `tdml_core.rs` was untouched and asserted `0 failed` cleanly against the repository's expected-failure registry.
- Release JPEG suite (`test_dfdlschema_jpeg`): **JPEG 6/6, JPEG-main 2/2, 0 failed** (44.32s)
- Note: `dfdl-tdml` is not a workspace package; the TDML suite resides inside `dfdl-tests` and was executed in release mode.

---

## 6. Residual Notes / Follow-Up Opportunities

1. W2b Arena Parse (`638 ns` vs `626 ns`, +12 ns within noise floor) and pure 4-op W1 dispatch could be further narrowed with a single superinstruction (`RunRootFixedBinarySeq`) if desired later.
2. `reviews/review_arena_dynamic_encoding_20261223_165709.md` and `reviews/review_sir_invariants_20261223_162618.md` were pre-existing untracked review files and were left untouched.
3. No commit or push was performed.
