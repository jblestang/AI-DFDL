# Review & Detailed Benchmark Report: Precomputing `direct_arena_parse` & `direct_arena_unparse` on `SemanticSchema`

**Date:** 2026-12-18 08:30:21 CET
**Branch:** `chore/remove-unused-crates`
**Scope:** Eliminating per-call static arena eligibility traversals across 64B and 192B payloads by precomputing parse/unparse eligibility once during SIR lowering (`SchemaCapabilities` bits 3 and 4), plus full benchmark report across all qualification gates and standalone FakeTDL tiers.

---

## 1. Architecture & Layering Review

1. **Strict DAG preserved (`kernel -> schema::semantic`, zero upward edges):**
   - Static eligibility analysis (`compute_direct_arena_parse`, `compute_direct_arena_unparse`) and pure-SIR framing/path/pad helpers (`static_ascii_initiator`, `decode_single_ascii_pad_byte`, `extended_framing_ok`, `extract_parent_sibling_local`, `extract_ovc_count_sibling_local`, `simple_codec_supported`, `has_dot_pattern_discriminator_only`) live in [`arena_eligibility.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/arena_eligibility.rs).
   - Zero `crate::kernel::*` imports exist inside `arena_eligibility.rs`.
   - Duplicated `StackVisited`, `term_framing_ok`/`unparse_framing_ok`, and `occurrence_ok_for_parse`/`unparse_occurrence_ok` code paths were unified cleanly into shared parameterized helpers (`framing_and_exprs_ok`, `occurrence_ok`, `check_term_direct_arena`).

2. **Zero memory footprint growth on `SemanticSchema`:**
   - [`lowering.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/lowering.rs#L171-L265) adds `DIRECT_ARENA_PARSE = 1 << 3` and `DIRECT_ARENA_UNPARSE = 1 << 4` into existing unused bits of `SchemaCapabilities(u16)`.
   - `size_of::<SchemaCapabilities>() == 2` and `size_of::<SemanticSchema>() == 600` remain unchanged (`[1/5]` telemetry confirmed `SemanticSchema = 600 B`, `SemanticTerm = 400 B`).

3. **Runtime O(1) dispatch:**
   - Both [`parser/arena.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/arena.rs#L52-L58) (`schema_supports_direct_arena`) and [`unparser/arena.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/arena.rs) (`schema_supports_direct_arena_unparse`) are now `#[inline] const fn` bit tests on `schema.capabilities()`.

4. **Structural answer (`SemanticSchema` already *is* the cached tree):**
   - `SemanticSchema` already caches the compiled immutable physical/framing/sequence/choice/expression IR once per schema. Moving `compute_direct_arena_parse` / `compute_direct_arena_unparse` into lowering evaluates the static eligibility predicate once instead of re-walking all 47 terms (including re-decoding `%#r00;` pad entities) on every parse/unparse invocation.

---

## 2. Correctness, `no_std`, and Safety Review

- **Invariants & `RuntimeTunables` independence:** Direct arena eligibility inspects only lowered `SemanticTerm` plans (`PhysicalCodecPlan`, `FramingPlan`, `OccurrencePlan`, `ChoiceParseDispatch`, `TermExprPlan`, `StatementPlan`) and `SchemaCapabilities::has_hidden_groups()`. None of these depend on `RuntimeTunables` attached later in `set_schema_metadata`.
- **Fallback parity:** Direct eligibility verifies all reachable sequence members regardless of `fixed_binary` presence so `force_general_exec` and member-by-member execution agree statically.
- **Verification Gates Passed:**
  - `cargo clippy --workspace --all-targets -- -D warnings`: **0 warnings, 0 errors**.
  - `cargo check -p dfdl-core --no-default-features`: **0 errors**.
  - `cargo check -p dfdl-core --no-default-features --target thumbv7m-none-eabi`: **0 errors**.
  - `cargo test -p dfdl-core --lib -- arena`: **12 passed, 0 failed**.
  - `cargo test --release -p dfdl-core --lib`: **576 passed, 0 failed**.

---

## 3. Detailed Benchmark Report (`--qualify` Gate Q, 500 warmup / 5,000 iters)

### 3.1 `[1/5]` Type Sizes (bytes)

| Type | Bytes |
| :--- | :---: |
| `ResolvedProperties` | 992 |
| `SemanticSchema` | 600 |
| `SemanticTerm` | 400 |
| `TermExprPlan` | 424 |
| `CompiledExprEntry` | 216 |
| `PropertyStore` | 208 |
| `PropertyBinding` | 64 |
| `IndexedValueStore` | 200 |
| `ArenaValue` | 24 |
| `ArenaNode` | 72 |

### 3.2 `[2/5]` Compiled Schema Footprint & Lowering Time

| Workload | Terms | ExprInv | PoolEntries | Compile ms |
| :--- | :---: | :---: | :---: | :---: |
| `W1` Fixed Binary (64B Track) | 47 | 3 | 18 | 17.51 |
| `W2a` Repeated Multi-Msg (192B) | 49 | 3 | 18 | 9.73 |
| `W2b` Repeated `uint32x64` (256B) | 3 | 0 | 4 | 0.12 |
| `W3` Delimited Text CSV (85B) | 22 | 0 | 5 | 0.55 |
| `W4` Dynamic Expr Msg (34B) | 6 | 3 | 6 | 0.38 |
| `W5` Speculative Choice (16B) | 8 | 4 | 4 | 0.30 |
| `W6` Forward OVC Unparse (45B) | 8 | 1 | 5 | 0.25 |

### 3.3 `[3/5]` Multi-Workload Baseline Latency & Throughput

| Workload / Op | Iters | Mean | Median | p95 | Throughput | Bandwidth |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: |
| Parse: `W1` Fixed Binary (64B Track) | 5000 | 1.20 µs | 1.29 µs | 1.46 µs | 715,329 o/s | 43.66 MB/s |
| Unparse: `W1` Fixed Binary (64B Track) | 5000 | 561 ns | 541 ns | 750 ns | 1,643,746 o/s | 100.33 MB/s |
| Parse: `W2a` Repeated Multi-Msg (192B) | 5000 | 4.87 µs | 4.79 µs | 5.42 µs | 190,335 o/s | 34.85 MB/s |
| Unparse: `W2a` Repeated Multi-Msg (192B) | 5000 | 2.72 µs | 2.71 µs | 2.96 µs | 362,232 o/s | 66.33 MB/s |
| Parse: `W2b` Repeated `uint32x64` (256B) | 5000 | 999 ns | 1.00 µs | 1.04 µs | 836,803 o/s | 204.30 MB/s |
| Unparse: `W2b` Repeated `uint32x64` (256B) | 5000 | 658 ns | 667 ns | 708 ns | 1,439,678 o/s | 351.48 MB/s |
| Parse: `W3` Delimited Text CSV (85B) | 5000 | 6.50 µs | 6.38 µs | 7.88 µs | 150,497 o/s | 12.06 MB/s |
| Unparse: `W3` Delimited Text CSV (85B) | 5000 | 3.98 µs | 3.92 µs | 4.17 µs | 249,386 o/s | 19.98 MB/s |
| Parse: `W4` Dynamic Expr Msg (34B) | 5000 | 7.51 µs | 7.46 µs | 7.67 µs | 131,325 o/s | 4.26 MB/s |
| Unparse: `W4` Dynamic Expr Msg (34B) | 5000 | 6.37 µs | 6.33 µs | 6.50 µs | 156,438 o/s | 5.07 MB/s |
| Parse: `W5` Speculative Choice (16B) | 5000 | 5.58 µs | 5.54 µs | 5.71 µs | 176,220 o/s | 2.69 MB/s |
| Unparse: `W5` Speculative Choice (16B) | 5000 | 984 ns | 959 ns | 1.04 µs | 989,772 o/s | 15.10 MB/s |
| Parse: `W6` Forward OVC Unparse (45B) | 5000 | 1.17 µs | 1.17 µs | 1.21 µs | 809,831 o/s | 34.75 MB/s |
| Unparse: `W6` Forward OVC Unparse (45B) | 5000 | 2.36 µs | 2.33 µs | 2.46 µs | 419,293 o/s | 17.99 MB/s |

### 3.4 `[4/5]` Controlled General (`force_general=true`) vs Fused (`force_general=false`) & Allocations

| Workload / Op | Gen Mean | Fused Mean | Speedup | Gen Allocs | Fused Allocs | Fused Bytes | Fused (H/F) |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| Parse: `W1` Fixed Binary (64B Track) | 3.15 µs | 741 ns | 4.25x | 17 | 7 | 2,316 | 1/1 |
| Unparse: `W1` Fixed Binary (64B Track) | 2.68 µs | 438 ns | 6.12x | 14 | 2 | 352 | 1/1 |
| Parse: `W2a` Repeated Multi-Msg (192B) | 8.49 µs | 3.79 µs | 2.24x | 62 | 35 | 6,867 | 3/6 |
| Unparse: `W2a` Repeated Multi-Msg (192B) | 6.77 µs | 2.35 µs | 2.89x | 48 | 16 | 2,731 | 3/6 |
| Parse: `W2b` Repeated `uint32x64` (256B) | 6.85 µs | 995 ns | 6.88x | 6 | 2 | 6,528 | 1/0 |
| Unparse: `W2b` Repeated `uint32x64` (256B) | 5.97 µs | 664 ns | 8.98x | 3 | 3 | 608 | 1/0 |
| Parse: `W3` Delimited Text CSV (85B) | 6.55 µs | 6.36 µs | 1.03x | 35 | 35 | 3,211 | 0/0 |
| Unparse: `W3` Delimited Text CSV (85B) | 4.02 µs | 4.18 µs | 0.96x | 59 | 59 | 729 | 0/0 |
| Parse: `W4` Dynamic Expr Msg (34B) | 16.40 µs | 7.79 µs | 2.10x | 125 | 125 | 10,164 | 0/1 |
| Unparse: `W4` Dynamic Expr Msg (34B) | 6.44 µs | 6.37 µs | 1.01x | 139 | 139 | 4,712 | 0/1 |
| Parse: `W5` Speculative Choice (16B) | 5.89 µs | 5.62 µs | 1.05x | 27 | 27 | 9,228 | 0/1 |
| Unparse: `W5` Speculative Choice (16B) | 993 ns | 1.04 µs | 0.96x | 5 | 5 | 400 | 0/1 |
| Parse: `W6` Forward OVC Unparse (45B) | 1.18 µs | 1.15 µs | 1.03x | 18 | 18 | 1,935 | 0/2 |
| Unparse: `W6` Forward OVC Unparse (45B) | 2.35 µs | 2.39 µs | 0.98x | 48 | 48 | 3,215 | 0/2 |

### 3.5 `[5/5]` Reusable `InfosetArena` Direct Execution & Steady-State Allocation Telemetry

| Workload / Op | Fused Mean | Arena Before (Walk) | Arena After (Precomputed) | Speedup vs Fused | Arena Allocs | Arena Bytes |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: |
| **Parse: `W1` Fixed Binary (64B Track)** | 741 ns | 976 ns (0.81x) | **361 ns** | **2.05x** | **0** | **0** |
| **Unparse: `W1` Fixed Binary (64B Track)** | 438 ns | 996 ns (0.43x) | **288 ns** | **1.52x** | **0** | **0** |
| **Parse: `W2a` Repeated Multi-Msg (192B)** | 3.79 µs | 1.61 µs (2.38x) | **938 ns** | **4.04x** | **0** | **0** |
| **Unparse: `W2a` Repeated Multi-Msg (192B)** | 2.35 µs | 1.60 µs (1.54x) | **739 ns** | **3.17x** | **0** | **0** |
| **Parse: `W2b` Repeated `uint32x64` (256B)** | 995 ns | 936 ns (1.14x) | **841 ns** | **1.18x** | **0** | **0** |
| **Unparse: `W2b` Repeated `uint32x64` (256B)** | 664 ns | 625 ns (1.08x) | **572 ns** | **1.16x** | **0** | **0** |
| Parse: `W3` Delimited Text CSV (85B) | 6.36 µs | 6.99 µs (0.91x) | 6.97 µs | 0.91x | 35 | 3,211 |
| Unparse: `W3` Delimited Text CSV (85B) | 4.18 µs | 4.86 µs (0.86x) | 4.80 µs | 0.87x | 74 | 2,822 |
| Parse: `W4` Dynamic Expr Msg (34B) | 7.79 µs | 8.21 µs (0.95x) | 7.77 µs | 1.00x | 125 | 10,164 |
| Unparse: `W4` Dynamic Expr Msg (34B) | 6.37 µs | 6.98 µs (0.91x) | 6.85 µs | 0.93x | 148 | 5,736 |
| Parse: `W5` Speculative Choice (16B) | 5.62 µs | 5.83 µs (0.96x) | 5.78 µs | 0.97x | 27 | 9,228 |
| Unparse: `W5` Speculative Choice (16B) | 1.04 µs | 1.29 µs (0.80x) | 1.32 µs | 0.78x | 11 | 2,216 |
| Parse: `W6` Forward OVC Unparse (45B) | 1.15 µs | 1.35 µs (0.86x) | 1.29 µs | 0.89x | 18 | 1,935 |
| Unparse: `W6` Forward OVC Unparse (45B) | 2.39 µs | 2.86 µs (0.84x) | 2.72 µs | 0.88x | 54 | 4,045 |

---

## 4. Standalone FakeTDL Benchmark (`dfdl-benchmark`, 1,000 warmup / 10,000 iters)

Schema compilation time: **29.60 ms**. All roundtrips, XML parity, `InfosetArena` parity, Portable Validator checks, and Native Rust Codec checks passed.

### 4.1 Raw DFDL (Interpreted AST Engine)

| Operation | Iters | Mean | Median | Min | p95 | p99 | Throughput | Bandwidth |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| Raw DFDL parse (64B Track) | 10000 | 932 ns | 917 ns | 750 ns | 1.12 µs | 1.29 µs | 920,761 o/s | 56.20 MB/s |
| Raw DFDL unparse (64B Track) | 10000 | 554 ns | 542 ns | 458 ns | 666 ns | 667 ns | 1,690,581 o/s | 103.18 MB/s |
| Raw DFDL roundtrip (64B Track) | 10000 | 1.55 µs | 1.54 µs | 1.38 µs | 1.67 µs | 1.75 µs | 581,309 o/s | 35.48 MB/s |
| Raw DFDLFile parse (192B Multi) | 10000 | 3.88 µs | 3.79 µs | 3.54 µs | 4.25 µs | 4.33 µs | 237,717 o/s | 43.53 MB/s |
| Raw DFDLFile unparse (192B Multi) | 10000 | 2.41 µs | 2.38 µs | 2.25 µs | 2.50 µs | 3.12 µs | 410,395 o/s | 75.15 MB/s |
| Raw DFDLFile roundtrip (192B Multi) | 10000 | 6.42 µs | 6.38 µs | 6.12 µs | 6.58 µs | 8.50 µs | 148,058 o/s | 27.11 MB/s |

### 4.2 Reusable `InfosetArena` Direct Execution

| Operation | Iters | Mean | Median | Min | p95 | p99 | Throughput | Bandwidth |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| `InfosetArena` parse (64B Track) | 10000 | **343 ns** | 333 ns | 250 ns | 375 ns | 458 ns | **2,729,692 o/s** | **166.61 MB/s** |
| `InfosetArena` unparse (64B Track) | 10000 | **276 ns** | 291 ns | 208 ns | 292 ns | 375 ns | **3,350,926 o/s** | **204.52 MB/s** |
| `InfosetArena` roundtrip (64B Track) | 10000 | **627 ns** | 625 ns | 500 ns | 667 ns | 709 ns | **1,539,992 o/s** | **93.99 MB/s** |
| `InfosetArena` File parse (192B Multi) | 10000 | **940 ns** | 917 ns | 833 ns | 1.00 µs | 1.25 µs | **1,038,157 o/s** | **190.09 MB/s** |
| `InfosetArena` File unparse (192B Multi) | 10000 | **749 ns** | 750 ns | 666 ns | 792 ns | 1.00 µs | **1,296,870 o/s** | **237.46 MB/s** |
| `InfosetArena` File roundtrip (192B Multi) | 10000 | **1.69 µs** | 1.67 µs | 1.54 µs | 1.75 µs | 1.83 µs | **582,513 o/s** | **106.66 MB/s** |

### 4.3 Portable Binary Validator & Native Rust Codec Baselines

| Operation | Iters | Mean | Median | Min | p95 | p99 | Throughput | Bandwidth |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| Portable Validator (64B Track) | 10000 | 101 ns | 84 ns | 41 ns | 125 ns | 167 ns | 7,801,073 o/s | 476.14 MB/s |
| Native decode (64B Track) | 10000 | 21 ns | 41 ns | 0 ns | 42 ns | 42 ns | 21,756,867 o/s | 1327.93 MB/s |
| Native encode (64B Track) | 10000 | 35 ns | 42 ns | 0 ns | 42 ns | 83 ns | 17,351,080 o/s | 1059.03 MB/s |
| Native roundtrip (64B Track) | 10000 | 34 ns | 42 ns | 0 ns | 42 ns | 42 ns | 17,168,620 o/s | 1047.89 MB/s |
| NativeFile decode (192B Multi) | 10000 | 46 ns | 42 ns | 0 ns | 83 ns | 84 ns | 12,928,950 o/s | 2367.36 MB/s |
| NativeFile encode (192B Multi) | 10000 | 37 ns | 42 ns | 0 ns | 42 ns | 83 ns | 13,537,918 o/s | 2478.87 MB/s |
| NativeFile roundtrip (192B Multi) | 10000 | 97 ns | 84 ns | 41 ns | 125 ns | 125 ns | 7,854,429 o/s | 1438.19 MB/s |

### 4.4 Performance Gap Comparison (Raw DFDL vs Arena vs Portable Validator vs Native Rust)

| Operation | Interpreted Mean | Comparison Mean | Speedup | Comparison Throughput |
| :--- | :---: | :---: | :---: | :---: |
| Parse -> Portable Validator (64B) | 932 ns | 101 ns | 9.2x | 7,801,073 o/s |
| Parse / Decode (64B Track) | 932 ns | 21 ns | 44.4x | 21,756,867 o/s |
| Unparse / Encode (64B Track) | 554 ns | 35 ns | 15.8x | 17,351,080 o/s |
| Roundtrip (64B Track) | 1.55 µs | 34 ns | 45.6x | 17,168,620 o/s |
| File Parse / Decode (192B) | 3.88 µs | 46 ns | 84.3x | 12,928,950 o/s |
| File Unparse / Encode (192B) | 2.41 µs | 37 ns | 65.0x | 13,537,918 o/s |
| File Roundtrip (192B) | 6.42 µs | 97 ns | 66.1x | 7,854,429 o/s |
| Arena Parse / Raw (64B Track) | 932 ns | **343 ns** | **2.7x** | 2,729,692 o/s |
| Arena Unparse / Raw (64B Track) | 554 ns | **276 ns** | **2.0x** | 3,350,926 o/s |
| Arena Roundtrip / Raw (64B Track) | 1.55 µs | **627 ns** | **2.5x** | 1,539,992 o/s |
| Arena File Parse / Raw (192B) | 3.88 µs | **940 ns** | **4.1x** | 1,038,157 o/s |
| Arena File Unparse / Raw (192B) | 2.41 µs | **749 ns** | **3.2x** | 1,296,870 o/s |
| Arena File Roundtrip / Raw (192B) | 6.42 µs | **1.69 µs** | **3.8x** | 582,513 o/s |

---

## 5. Why the 64B vs 192B Asymmetry Disappeared & Apple M2 PMU Context

- **PMU Diagnosis (`p2_ftdl_*` vs `p1_ftdl_*`, Apple M2):** Moving from `InfosetDocument` + Phase 1 to `InfosetArena` + Phase 2 already improved IPC `4.971 -> 5.122`, Useful cycles `67.82% -> 71.22%`, `l1d_load_miss` MPKI `1.621 -> 0.817` (`-49.6%`), `l1d_store_miss` MPKI `1.673 -> 0.491` (`-70.7%`), and `l1d_tlb_miss` MPKI `0.120 -> 0.032` (`-73.3%`). However, `xctrace` showed the per-call 47-term eligibility walk (`term_framing_ok` 4.0% time / 6.0% L1D misses, `check_term_unparse` 3.7% time / 17.7% discarded branches, `check_term_parse` 2.8% time) dominated single-message 64B latency.
- **Precomputation impact:** Replacing that ~615–860 ns walk with `SchemaCapabilities` O(1) bit checks flipped `W1` 64B Track from a slowdown (`976 ns` parse / `996 ns` unparse) into **`361 ns` (`2.05x` vs Fused) / `288 ns` (`1.52x` vs Fused)** (`343 ns` / `276 ns` standalone), while driving `W2a` 192B down to **`938 ns` (`4.04x`) / `739 ns` (`3.17x`)**.
- **Residual optimization headroom (optional future work):** Bypassing `ParserEngine::new` / `UnparserEngine::new` stack initialization (`UndoMap`, `BTreeMap`, `RegexScratch`, delimiter/PoU `Vec`s) and avoiding per-node `Arc<QNameInner>` refcount bumps on `InfosetArena::reset()` remain available for additional ~100–200 ns single-message gains if ever needed.
