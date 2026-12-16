# Multi-Domain Architecture & Verification Review: Gates Q → A → B → C → D → E

- **Date:** `2026-12-16`
- **Branch:** `chore/remove-unused-crates` (baseline `63bd8dc0fc714a6c639157d0d2cc676389f2874e`)
- **Scope:** Sequential execution of Gates **Q, A, B, C, D, E** from `AI-DFDL_63bd8dc_Outstanding_Architecture_Remarks.md` (excluding JIT-specific architecture and specialized validator design).

---

## 1. Gate Completion Matrix

| Gate | Objectives | Key Deliverables & Files | Status |
| :--- | :--- | :--- | :--- |
| **Q** | `SIR-07`, Phase A Multi-Workload Baseline | `crates/dfdl-benchmark/src/{workloads.rs, lib.rs, main.rs}`, `reviews/baseline_gate_q_20261216_002000.md` | **DONE** |
| **A** | `HIR-04` (bounded atomic merges), `HIR-02` (`PropertyMergePolicy`), `HIR-03` (per-binding provenance) | `crates/dfdl-core/src/limits.rs`, `expr/properties/{keys.rs, meta.rs, scope.rs, store.rs, mod.rs, resolution/{mod.rs, calc.rs}, tests.rs}`, `schema/ir/properties.rs`, `crates/dfdl-schema/src/compiler/{annotations/mod.rs, annotations/escape_scheme.rs, annotations/format.rs, schema_doc/types.rs, lower/groups.rs, lower/element/type_resolution.rs}` | **DONE** |
| **B** | `SIR-04` (multi-context shared path validation), `SIR-03` (per-origin namespace & line fidelity, O(1) handles) | `crates/dfdl-core/src/schema/semantic/{expr_plan.rs, lowering.rs}`, `schema/ir/{schema.rs, path_validation.rs}`, `expr/eval/mod.rs`, parser & unparser expression call sites, `dfdl-schema` multi-context & prefix collision tests | **DONE** |
| **C** | `SIR-06` (`verify_invariants`), `SIR-01`, `SIR-02`, `SIR-05` (authoritative SIR migration & pass order) | `crates/dfdl-core/src/schema/{semantic/{mod.rs, lowering.rs, tests.rs}, builder.rs}`, `kernel/parser/groups/sequence.rs`, `kernel/unparser/groups/ordered.rs` | **DONE** |
| **D** | `RT-01`..`RT-06` (generation tokens, `StoreLimits`, `occursIndex` provenance, `usize::try_from`, non-destructive `commit`/`rollback`) | `crates/dfdl-core/src/kernel/{state.rs, mod.rs, validator/engine.rs, shared/coercion.rs, parser/element/mod.rs, parser/element/checks/prefix.rs}`, `expr/eval/navigation.rs` | **DONE** |
| **E** | Phase B Fused Fixed-Binary Sequence Path + Differential Verification | `crates/dfdl-core/src/schema/semantic/{sequence.rs, lowering.rs, mod.rs, tests.rs}`, `kernel/parser/{mod.rs, binary.rs, groups/sequence.rs}`, `kernel/unparser/{mod.rs, prefix.rs, element/binary.rs, groups/ordered.rs}`, `crates/dfdl-benchmark/src/lib.rs` | **DONE** |

---

## 2. Multi-Domain Code Review

### Domain A — DFDL 1.0 Specification & Compiler (`dfdl-core::expr::properties`, `dfdl-core::schema`, `dfdl-schema`)
- **Transactional Property Merging & Precedence (`HIR-04`, `HIR-02`):** `PropertyStore::try_apply_layer` enforces `MAX_COMPILE_PROPERTY_BINDINGS` (16,384) and pre-reserves destination capacity (`try_reserve`) before mutating `self`, preventing partial-state leakage on resource limits. The distinct `PropertyStore::try_extend_bindings_excluding` path used by `simpleType` restriction chains preserves DFDL §5.1 precedence while avoiding duplicate statement/discriminator inheritance (`discrimOnSimpleType` verified).
- **Per-Binding Lexical Namespace & Line Provenance (`HIR-03`, `SIR-03`):** Each `PropertyBinding` tracks `NsEnvId` and `Option<u32>` 1-based XML source line inside `PropertyMeta::ns_envs` and cold `ColdExtProperties` (adding 0 bytes to `ResolvedProperties`, holding at `1,008` B). Foreign default `xmlns` declarations (`""`) from included/imported property formats (e.g. `DefaultProperties.dfdl.xsd`) are never injected into an existing schema's default namespace scope, and `resolve_var_qname_in_scope` excludes `http://www.w3.org/2001/XMLSchema` from default variable resolution (`MultipartBody` / `test_dfdl_2262` verified).
- **Multi-Context Path Validation & Verified SIR (`SIR-04`, `SIR-06`, `SIR-01`, `SIR-02`, `SIR-05`):** Shared groups lowered once retain up to all calling parent element contexts (`TermExprPlan::elem_contexts`, setting `context_overflow` with a deterministic diagnostic warning if capped) so `path_validation.rs` validates shared expressions across every caller regardless of schema traversal order. `SemanticSchema::verify_invariants` exhaustively validates group member/branch/target integrity, cycle guards, O(1) `ExprId` direct handles, `PhysicalCodecPlan` vs `DfdlSimpleType` alignment, `bit_length`, `constant_content_and_value_bits`, and `FixedBinarySequencePlan` sums before execution.

### Domain B — Runtime Safety, Memory Bounds & `#![no_std]` / 32-bit ARM (`dfdl-core::kernel`)
- **Generation-Stamped Move-Only Tokens (`RT-01`, `RT-05`):** Both `SemanticCheckpoint` and the new `ScopeToken` are non-`Copy`, non-`Clone`, stamped with `(store_id, generation)`, and invalidated across `reset()` and `clone()`. Out-of-order or invalid `commit`/`rollback` (`Result<(), (SlotError, SemanticCheckpoint)>`) and `pop_scope` (`Result<(), (SlotError, ScopeToken)>`) return the unused token cleanly with zero state mutation, and `commit` rejects unclosed inner scopes (`SlotError::InvalidScope`).
- **Preallocated Zero-Reallocation Slot Store (`RT-02`, `RT-03`, `RT-06`):** `StoreLimits` + `IndexedValueStore::with_limits` preallocate `slots`, `scope_stack`, `scope_saved`, `undo_log`, and `active_tx_ids` up front, checking `ScopeDepthExhausted`, `ScopeSavedExhausted`, `JournalExhausted`, and `TxDepthExhausted` atomically before writes or scope pushes. Every slot records its active `(CompactScalar, ScopeId, occurs_index)` provenance, restored across nested `pop_scope` and `rollback` and queryable via `SemanticValueView::{read_slot_scoped, read_slot_with_provenance}`.
- **32-bit Pointer Width Portability & `no_std` (`RT-04`):** Checked `usize::try_from` conversions guard runtime integer-to-`usize` paths in `occursCount`, `dfdl:length`, packed/IBM4690/text prefix lengths, and XPath index predicates. Host `--no-default-features` and `thumbv7m-none-eabi` checks compile cleanly with `#![forbid(unsafe_code)]`.

### Domain C — Performance Engineering (Gate Q Baseline vs Gate E Results)

Measured in `--release` on macOS with identical workloads (`500` warmup / `5,000` iters for `--qualify`; `1,000` warmup / `10,000` iters for `BENCH_ITERS=10000`).

#### Type Sizes (`core::mem::size_of`)

| Type | Gate Q (bytes) | Gate E (bytes) | Delta | Notes |
| :--- | ---: | ---: | ---: | :--- |
| `CompiledSchema` | 264 | 264 | 0 | Unchanged |
| `CompiledTerm` | 104 | 104 | 0 | Within `<= 160` budget |
| `ResolvedProperties` | 1008 | 1008 | 0 | Cold provenance kept in `ColdExtProperties` |
| `SemanticSchema` | 56 | 56 | 0 | Unchanged |
| `SemanticTerm` | 656 | 832 | +176 | Inline `TermExprPlan` + `SequencePlan::fixed_binary` |
| `TermExprPlan` | 224 | 400 | +176 | O(1) direct `Option<ExprId>` handles + multi-context `elem_contexts` |
| `CompiledExprEntry` | 144 | 176 | +32 | Per-expression `ns_env` + `source_line` provenance |
| `PropertyStore` | 208 | 208 | 0 | `NsEnvId`/`source_line` inline in `PropertyBinding` + cold `meta` |
| `PropertyBinding` | 48 | 64 | +16 | `NsEnvId(u32)` + `Option<u32>` line |
| `IndexedValueStore` | 160 | 200 | +40 | `generation: u64` + `StoreLimits` + `occurs_index` provenance |

#### `--qualify` Multi-Workload Comparison (500 warmup, 5,000 iters)

| Workload / Op | Gate Q Mean | Gate E Mean | Gate Q Throughput | Gate E Throughput | Change |
| :--- | ---: | ---: | ---: | ---: | :--- |
| Parse: `W1 Fixed Binary (64B Track)` | 5.29 µs | **3.57 µs** | 184,144 o/s (11.24 MB/s) | **269,129 o/s (16.43 MB/s)** | **+46.2%** (1.48× faster mean) |
| Unparse: `W1 Fixed Binary (64B Track)` | 3.94 µs | **2.05 µs** | 251,429 o/s (15.35 MB/s) | **478,217 o/s (29.19 MB/s)** | **+90.2%** (1.92× faster mean) |
| Parse: `W2a Repeated Multi-Msg (192B)` | 15.21 µs | **12.02 µs** | 64,019 o/s (11.72 MB/s) | **81,127 o/s (14.85 MB/s)** | **+26.7%** (1.27× faster mean) |
| Unparse: `W2a Repeated Multi-Msg (192B)` | 11.29 µs | **7.32 µs** | 88,296 o/s (16.17 MB/s) | **135,919 o/s (24.89 MB/s)** | **+53.9%** (1.54× faster mean) |
| Parse: `W2b Repeated uint32x64 (256B)` | 8.93 µs | **2.03 µs** | 109,691 o/s (26.78 MB/s) | **454,200 o/s (110.89 MB/s)** | **+314.1%** (4.40× faster mean) |
| Unparse: `W2b Repeated uint32x64 (256B)` | 5.88 µs | **1.73 µs** | 169,094 o/s (41.28 MB/s) | **569,198 o/s (138.96 MB/s)** | **+236.7%** (3.40× faster mean) |
| Parse: `W3 Delimited Text CSV (85B)` | 25.65 µs | 24.71 µs | 38,762 o/s (3.11 MB/s) | 40,237 o/s (3.22 MB/s) | +3.8% (noise / unchanged) |
| Unparse: `W3 Delimited Text CSV (85B)` | 6.96 µs | 6.58 µs | 143,080 o/s (11.46 MB/s) | 151,360 o/s (12.13 MB/s) | +5.8% |
| Parse: `W4 Dynamic Expr Msg (34B)` | 10.82 µs | 10.29 µs | 91,474 o/s (2.97 MB/s) | 96,222 o/s (3.12 MB/s) | +5.2% |
| Unparse: `W4 Dynamic Expr Msg (34B)` | 8.86 µs | 8.38 µs | 112,573 o/s (3.65 MB/s) | 119,010 o/s (3.86 MB/s) | +5.7% |
| Parse: `W5 Speculative Choice (16B)` | 15.13 µs | 14.62 µs | 65,696 o/s (1.00 MB/s) | 68,053 o/s (1.04 MB/s) | +3.6% |
| Unparse: `W5 Speculative Choice (16B)` | 1.47 µs | 1.42 µs | 668,055 o/s (10.19 MB/s) | 689,596 o/s (10.52 MB/s) | +3.2% |
| Parse: `W6 Forward OVC Unparse (45B)` | 1.87 µs | 1.79 µs | 517,643 o/s (22.21 MB/s) | 541,021 o/s (23.22 MB/s) | +4.5% |
| Unparse: `W6 Forward OVC Unparse (45B)` | 4.99 µs | 4.96 µs | 199,384 o/s (8.56 MB/s) | 200,459 o/s (8.60 MB/s) | +0.5% |

#### Standard FakeTDL Suite (`BENCH_ITERS=10000`)

| Operation | Gate Q Mean | Gate E Mean | Gate Q Throughput | Gate E Throughput | Change |
| :--- | ---: | ---: | ---: | ---: | :--- |
| Raw DFDL parse (64B Track) | 5.15 µs | **3.51 µs** | 188,999 o/s | **272,855 o/s** | **+44.4%** |
| Raw DFDL unparse (64B Track) | 3.69 µs | **1.78 µs** | 269,038 o/s | **551,410 o/s** | **+105.0%** |
| Raw DFDL roundtrip (64B Track) | 8.69 µs | **4.60 µs** | 113,234 o/s | **210,403 o/s** | **+85.8%** |
| Raw DFDLFile parse (192B Multi) | 12.84 µs | **11.86 µs** | 75,987 o/s | **82,002 o/s** | **+7.9%** |
| Raw DFDLFile unparse (192B Multi) | 10.64 µs | **7.46 µs** | 93,662 o/s | **133,460 o/s** | **+42.5%** |
| Raw DFDLFile roundtrip (192B Multi) | 24.36 µs | **20.39 µs** | 40,444 o/s | **48,157 o/s** | **+19.1%** |
| Portable Validator (64B Track) | 100 ns | 88 ns | 7,949,126 o/s | 8,862,954 o/s | Unchanged role |

---

## 3. Final Verification Evidence

All commands below passed after the final edit (`2026-12-16`):

1. **Workspace Clippy (`-D warnings` + workspace `deny` lints):**
   `cargo clippy --workspace --all-targets -- -D warnings` → **0 warnings / 0 errors**.
2. **`#![no_std]` Host & ARM Cortex-M3 Checks:**
   - `cargo check -p dfdl-core -p dfdl-schema -p dfdl-xml -p dfdl-regex -p dfdl-layers --no-default-features` → **PASS**.
   - `cargo check -p dfdl-core -p dfdl-schema -p dfdl-xml -p dfdl-regex -p dfdl-layers --no-default-features --target thumbv7m-none-eabi` → **PASS**.
3. **Core & Crate Test Suites:**
   `cargo test -p dfdl-core -p dfdl-schema -p dfdl-jit -p dfdl-payload-generator -p dfdl-benchmark` →
   - `dfdl-core`: **537 unit tests + all 11 integration test binaries + 4 doctests passed, 0 failed**.
   - `dfdl-schema`: **193 passed, 0 failed**.
   - `dfdl-jit`: **test_dump_assembly (1 passed), test_faketdl_comparison (2 passed, 1 ignored microbenchmark), plus unit tests passed, 0 failed**.
   - `dfdl-payload-generator`: **4 unit + 21 integration tests passed, 0 failed**.
   - `dfdl-benchmark`: **19 passed, 0 failed**.
4. **Release Conformance & Official Apache Daffodil TDML Suite:**
   `cargo test --release -p dfdl-tests --tests && cargo test --release -p dfdl-tests --lib -- --nocapture` →
   - `dfdl-tests --lib`: **194 passed, 0 failed, 2 ignored** (92.10s).
   - Apache Daffodil TDML Suite: **188 suites executed (2 known malformed skipped), 4,687 test cases: 4,619 passed (98.5%), 68 xfailed (1.5%), 0 failed (0.0%)**.
5. **Repo Context Graph Refresh:**
   `graft build` → **6,690 nodes, 13,191 edges, 399 cards** indexed cleanly.

---

## 4. Residual Risks & Out-of-Scope Items

- **Out of Scope (per request):** JIT-specific codegen (`dfdl-jit` native ISA/JIT architecture) and specialized validator architecture (`PortableValidator`) were left structurally untouched beyond adapting `validator/engine.rs` to `RT-01`/`RT-02`/`RT-05`.
- **`SemanticTerm` Inline Growth (+176 B):** `TermExprPlan` grew from 224 B to 400 B (and `SemanticTerm` from 656 B to 832 B) to hold O(1) direct `ExprId` handles and multi-context provenance inline; if schema counts grow very large (thousands of terms), boxing `Box<TermExprPlan>` is a low-risk future memory optimization.
- **DFDL-22 (`FixedBinarySequencePlan` with runtime facets):** Currently `try_parse_fixed_binary_sequence` / `try_unparse_fixed_binary_sequence` defer cleanly (`Ok(false)`) whenever `validation_mode != Off && fb.any_step_has_facets`, preserving full facet error reporting at zero risk; inlining lightweight range/length checks for `Limited` validation could extend Gate E acceleration to validated FakeTDL streams later.
