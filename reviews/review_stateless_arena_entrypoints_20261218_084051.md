# Review & Detailed Benchmark Report: Stateless / Lightweight Direct Arena Entry Points (`parse_into_arena` & `unparse_arena`)

**Date:** 2026-12-18 08:40:51 CET
**Branch:** `chore/remove-unused-crates`
**Scope:** Replacing per-call `ParserEngine::new` / `UnparserEngine::new` stack initialization and `dyn ByteSource` / `dyn ByteSink` trait-object dispatch on direct-arena workloads with stack-only generic runners (`DirectArenaParser` / `DirectArenaUnparser`, `<= 64 B`) and stateless crate-root entry points (`dfdl_core::parse_into_arena`, `dfdl_core::unparse_arena`), plus fixing 8 pre-existing `schema::ir::` boundary references uncovered in `parser/mod.rs`.

---

## 1. Architecture, Layering & Struct Layout Review

1. **Lightweight stack-only runners with zero logic duplication:**
   - [`parser/arena.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/arena.rs): Introduced `DirectArenaParser<'a, 'v, B: ByteSource + ?Sized>` (`<= 64 B`, verified by unit test; zero `Vec`, `BTreeMap`, `RegexScratch`, delimiter/PoU stacks, or `Drop` glue) and public [`parse_into_arena`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/arena.rs).
   - [`unparser/arena.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/arena.rs): Introduced `DirectArenaUnparser<'a, 'v, BS: ByteSink + ?Sized>` (`<= 64 B`, verified by unit test; zero `UndoMap`, `BTreeMap`, `RefCell`, `Vec`, or `Drop` glue) and public [`unparse_arena`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/arena.rs).
   - Both `ParserEngine::parse_into_arena` (`B = dyn ByteSource + 'a`) and `UnparserEngine::unparse_arena_with_diagnostics` (`BS = dyn ByteSink + 'a`) delegate directly to the same generic runners, preserving validation diagnostics, `force_general_exec`, and `fused_sequence_hits` with zero code duplication.
   - Generalized [`write_fill_padding`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L97-L101) to `<BS: ByteSink + ?Sized>` and extracted shared DFDL §9.1/§9.3 [`check_eof_leftover`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L313-L390) so stateless and engine parses enforce identical leftover-data diagnostics.

2. **Monomorphized static I/O & Crate-Root Surface:**
   - Top-level [`dfdl_core::parse_into_arena`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/lib.rs) and [`dfdl_core::unparse_arena`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/lib.rs) run monomorphized against `BitReader<B>` (`SliceByteSource`) and `BitWriter<BS>` (`VecByteSink` / `FixedSliceByteSink`) without boxing or `dyn ByteSource`/`dyn ByteSink` virtual calls when the schema capability bit is set, delegating cleanly to `ParserEngine` / `UnparserEngine` when ineligible.
   - Wired into [`dfdl-benchmark/src/lib.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-benchmark/src/lib.rs) (`parse_faketdl_arena`, `unparse_faketdl_arena`) and [`dfdl-benchmark/src/workloads.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-benchmark/src/workloads.rs) (`parse_bytes_arena`, `unparse_arena_reused`).

3. **PR-6 Architectural Boundary Fix (`parser/mod.rs`):**
   - Extracting `check_eof_leftover` before `impl<'a> ParserEngine<'a>` revealed 8 pre-existing `crate::schema::ir::` references (`BinaryFloatRep`, `InScopeDelimiter`, `AlignmentKind`) inside [`parser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs) previously masked by `test_pr6_hir_sir_architectural_boundaries`'s `pending_cfg_test` scan when encountering comma-terminated `#[cfg(test)] pub(crate) force_general_expr_eval: bool,`. Replaced all 8 with `crate::schema::types::{BinaryFloatRep, AlignmentKind}` and `crate::schema::semantic::InScopeDelimiter`.

4. **Verification Gates Passed:**
   - `cargo clippy --workspace --all-targets -- -D warnings`: **0 warnings, 0 errors**.
   - `cargo check -p dfdl-core --no-default-features`: **0 errors**.
   - `cargo check -p dfdl-core --no-default-features --target thumbv7m-none-eabi`: **0 errors**.
   - `cargo test --release -p dfdl-core --lib`: **578 passed, 0 failed** (including `test_pr6_hir_sir_architectural_boundaries`, `test_stateless_parse_into_arena_layout_parity_and_leftover`, and `test_stateless_unparse_arena_layout_parity_and_empty_err`).

---

## 2. Detailed Benchmark Report (`dfdl-benchmark --qualify`, 500 warmup / 5,000 iters)

### 2.1 `[1/5]` Type Sizes (bytes)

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
| `DirectArenaParser` / `DirectArenaUnparser` | `<= 64` (verified by unit tests) |

### 2.2 `[2/5]` Compiled Schema Footprint & Lowering Time

| Workload | Terms | ExprInv | PoolEntries | Compile ms |
| :--- | :---: | :---: | :---: | :---: |
| `W1` Fixed Binary (64B Track) | 47 | 3 | 18 | 24.20 |
| `W2a` Repeated Multi-Msg (192B) | 49 | 3 | 18 | 13.48 |
| `W2b` Repeated `uint32x64` (256B) | 3 | 0 | 4 | 0.18 |
| `W3` Delimited Text CSV (85B) | 22 | 0 | 5 | 0.80 |
| `W4` Dynamic Expr Msg (34B) | 6 | 3 | 6 | 0.39 |
| `W5` Speculative Choice (16B) | 8 | 4 | 4 | 0.41 |
| `W6` Forward OVC Unparse (45B) | 8 | 1 | 5 | 0.35 |

### 2.3 `[3/5]` Multi-Workload Baseline Latency & Throughput

| Workload / Op | Iters | Mean | Median | p95 | Throughput | Bandwidth |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: |
| Parse: `W1` Fixed Binary (64B Track) | 5000 | 1.06 µs | 1.04 µs | 1.17 µs | 819,029 o/s | 49.99 MB/s |
| Unparse: `W1` Fixed Binary (64B Track) | 5000 | 600 ns | 584 ns | 667 ns | 1,562,785 o/s | 95.38 MB/s |
| Parse: `W2a` Repeated Multi-Msg (192B) | 5000 | 4.45 µs | 4.42 µs | 4.96 µs | 208,096 o/s | 38.10 MB/s |
| Unparse: `W2a` Repeated Multi-Msg (192B) | 5000 | 2.52 µs | 2.50 µs | 2.67 µs | 391,341 o/s | 71.66 MB/s |
| Parse: `W2b` Repeated `uint32x64` (256B) | 5000 | 954 ns | 958 ns | 1.00 µs | 869,338 o/s | 212.24 MB/s |
| Unparse: `W2b` Repeated `uint32x64` (256B) | 5000 | 638 ns | 625 ns | 667 ns | 1,495,924 o/s | 365.22 MB/s |
| Parse: `W3` Delimited Text CSV (85B) | 5000 | 6.39 µs | 6.38 µs | 6.46 µs | 153,072 o/s | 12.26 MB/s |
| Unparse: `W3` Delimited Text CSV (85B) | 5000 | 3.96 µs | 3.92 µs | 4.17 µs | 250,803 o/s | 20.09 MB/s |
| Parse: `W4` Dynamic Expr Msg (34B) | 5000 | 7.50 µs | 7.46 µs | 7.58 µs | 131,533 o/s | 4.26 MB/s |
| Unparse: `W4` Dynamic Expr Msg (34B) | 5000 | 6.24 µs | 6.21 µs | 6.33 µs | 159,634 o/s | 5.18 MB/s |
| Parse: `W5` Speculative Choice (16B) | 5000 | 5.57 µs | 5.54 µs | 5.71 µs | 176,401 o/s | 2.69 MB/s |
| Unparse: `W5` Speculative Choice (16B) | 5000 | 973 ns | 959 ns | 1.00 µs | 1,000,993 o/s | 15.27 MB/s |
| Parse: `W6` Forward OVC Unparse (45B) | 5000 | 1.18 µs | 1.17 µs | 1.42 µs | 802,343 o/s | 34.43 MB/s |
| Unparse: `W6` Forward OVC Unparse (45B) | 5000 | 2.37 µs | 2.33 µs | 2.42 µs | 417,149 o/s | 17.90 MB/s |

### 2.4 `[4/5]` Controlled General vs Fused & Allocation Telemetry

| Workload / Op | Gen Mean | Fused Mean | Speedup | Gen Allocs | Fused Allocs | Fused Bytes | Fused (H/F) |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| Parse: `W1` Fixed Binary (64B Track) | 3.03 µs | 742 ns | 4.09x | 17 | 7 | 2,316 | 1/1 |
| Unparse: `W1` Fixed Binary (64B Track) | 2.62 µs | 424 ns | 6.19x | 14 | 2 | 352 | 1/1 |
| Parse: `W2a` Repeated Multi-Msg (192B) | 8.30 µs | 3.67 µs | 2.26x | 62 | 35 | 6,867 | 3/6 |
| Unparse: `W2a` Repeated Multi-Msg (192B) | 6.71 µs | 2.33 µs | 2.88x | 48 | 16 | 2,731 | 3/6 |
| Parse: `W2b` Repeated `uint32x64` (256B) | 6.50 µs | 954 ns | 6.81x | 6 | 2 | 6,528 | 1/0 |
| Unparse: `W2b` Repeated `uint32x64` (256B) | 5.59 µs | 633 ns | 8.82x | 3 | 3 | 608 | 1/0 |
| Parse: `W3` Delimited Text CSV (85B) | 6.35 µs | 6.34 µs | 1.00x | 35 | 35 | 3,211 | 0/0 |
| Unparse: `W3` Delimited Text CSV (85B) | 3.91 µs | 3.90 µs | 1.00x | 59 | 59 | 729 | 0/0 |
| Parse: `W4` Dynamic Expr Msg (34B) | 7.49 µs | 7.69 µs | 0.97x | 125 | 125 | 10,164 | 0/1 |
| Unparse: `W4` Dynamic Expr Msg (34B) | 6.24 µs | 6.64 µs | 0.94x | 139 | 139 | 4,712 | 0/1 |
| Parse: `W5` Speculative Choice (16B) | 6.03 µs | 5.60 µs | 1.08x | 27 | 27 | 9,228 | 0/1 |
| Unparse: `W5` Speculative Choice (16B) | 976 ns | 982 ns | 0.99x | 5 | 5 | 400 | 0/1 |
| Parse: `W6` Forward OVC Unparse (45B) | 1.13 µs | 1.13 µs | 1.00x | 18 | 18 | 1,935 | 0/2 |
| Unparse: `W6` Forward OVC Unparse (45B) | 2.34 µs | 2.38 µs | 0.98x | 48 | 48 | 3,215 | 0/2 |

### 2.5 `[5/5]` Reusable `InfosetArena` Progression (Phase 2 Walk -> Precomputed Bits `f2118c1` -> Stateless Devirtualized)

| Workload / Op | Fused | Phase 2 (Walk) | `f2118c1` (Bits) | Stateless + Mono I/O | Speedup vs Fused | Arena Allocs | Arena Bytes |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **Parse: `W1` Fixed Binary (64B Track)** | 742 ns | 976 ns (0.81x) | 361 ns (2.05x) | **338 ns** | **2.20x** | **0** | **0** |
| **Unparse: `W1` Fixed Binary (64B Track)** | 424 ns | 996 ns (0.43x) | 288 ns (1.52x) | **269 ns** | **1.58x** | **0** | **0** |
| **Parse: `W2a` Repeated Multi-Msg (192B)** | 3.67 µs | 1.61 µs (2.38x) | 938 ns (4.04x) | **865 ns** | **4.24x** | **0** | **0** |
| **Unparse: `W2a` Repeated Multi-Msg (192B)** | 2.33 µs | 1.60 µs (1.54x) | 739 ns (3.17x) | **727 ns** | **3.21x** | **0** | **0** |
| **Parse: `W2b` Repeated `uint32x64` (256B)** | 954 ns | 936 ns (1.14x) | 841 ns (1.18x) | **792 ns** | **1.20x** | **0** | **0** |
| **Unparse: `W2b` Repeated `uint32x64` (256B)** | 633 ns | 625 ns (1.08x) | 572 ns (1.16x) | **530 ns** | **1.19x** | **0** | **0** |
| Parse: `W3` Delimited Text CSV (85B) | 6.34 µs | 6.99 µs (0.91x) | 6.97 µs (0.91x) | 6.90 µs | 0.92x | 35 | 3,211 |
| Unparse: `W3` Delimited Text CSV (85B) | 3.90 µs | 4.86 µs (0.86x) | 4.80 µs (0.87x) | 4.73 µs | 0.82x | 74 | 2,822 |
| Parse: `W4` Dynamic Expr Msg (34B) | 7.69 µs | 8.21 µs (0.95x) | 7.77 µs (1.00x) | 7.85 µs | 0.98x | 125 | 10,164 |
| Unparse: `W4` Dynamic Expr Msg (34B) | 6.64 µs | 6.98 µs (0.91x) | 6.85 µs (0.93x) | 6.83 µs | 0.97x | 148 | 5,736 |
| Parse: `W5` Speculative Choice (16B) | 5.60 µs | 5.83 µs (0.96x) | 5.78 µs (0.97x) | 5.90 µs | 0.95x | 27 | 9,228 |
| Unparse: `W5` Speculative Choice (16B) | 982 ns | 1.29 µs (0.80x) | 1.32 µs (0.78x) | 1.32 µs | 0.74x | 11 | 2,216 |
| Parse: `W6` Forward OVC Unparse (45B) | 1.13 µs | 1.35 µs (0.86x) | 1.29 µs (0.89x) | 1.26 µs | 0.90x | 18 | 1,935 |
| Unparse: `W6` Forward OVC Unparse (45B) | 2.38 µs | 2.86 µs (0.84x) | 2.72 µs (0.88x) | 2.69 µs | 0.89x | 54 | 4,045 |

---

## 3. Standalone FakeTDL Benchmark (`dfdl-benchmark`, 1,000 warmup / 10,000 iters)

Schema compilation time: **32.52 ms**. All roundtrips, XML parity, `InfosetArena` parity, Portable Validator checks, and Native Rust Codec checks passed.

### 3.1 Raw DFDL (Interpreted AST Engine)

| Operation | Iters | Mean | Median | Min | p95 | p99 | Throughput | Bandwidth |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| Raw DFDL parse (64B Track) | 10000 | 1.13 µs | 1.12 µs | 958 ns | 1.33 µs | 1.38 µs | 759,071 o/s | 46.33 MB/s |
| Raw DFDL unparse (64B Track) | 10000 | 577 ns | 583 ns | 500 ns | 625 ns | 667 ns | 1,625,334 o/s | 99.20 MB/s |
| Raw DFDL roundtrip (64B Track) | 10000 | 1.46 µs | 1.46 µs | 1.29 µs | 1.54 µs | 1.58 µs | 618,362 o/s | 37.74 MB/s |
| Raw DFDLFile parse (192B Multi) | 10000 | 3.80 µs | 3.75 µs | 3.42 µs | 4.04 µs | 4.17 µs | 242,551 o/s | 44.41 MB/s |
| Raw DFDLFile unparse (192B Multi) | 10000 | 2.50 µs | 2.46 µs | 2.33 µs | 2.67 µs | 2.75 µs | 395,152 o/s | 72.35 MB/s |
| Raw DFDLFile roundtrip (192B Multi) | 10000 | 6.52 µs | 6.42 µs | 6.21 µs | 6.71 µs | 8.83 µs | 145,963 o/s | 26.73 MB/s |

### 3.2 Reusable `InfosetArena` Stateless + Devirtualized Direct Execution

| Operation | Iters | Mean | Median | Min | p95 | p99 | Throughput | Bandwidth |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| `InfosetArena` parse (64B Track) | 10000 | **311 ns** | 292 ns | 208 ns | 334 ns | 334 ns | **2,993,750 o/s** | **182.72 MB/s** |
| `InfosetArena` unparse (64B Track) | 10000 | **257 ns** | 250 ns | 208 ns | 292 ns | 292 ns | **3,573,343 o/s** | **218.10 MB/s** |
| `InfosetArena` roundtrip (64B Track) | 10000 | **576 ns** | 583 ns | 458 ns | 625 ns | 625 ns | **1,670,762 o/s** | **101.98 MB/s** |
| `InfosetArena` File parse (192B Multi) | 10000 | **868 ns** | 875 ns | 750 ns | 917 ns | 958 ns | **1,122,665 o/s** | **205.57 MB/s** |
| `InfosetArena` File unparse (192B Multi) | 10000 | **739 ns** | 750 ns | 666 ns | 750 ns | 875 ns | **1,313,140 o/s** | **240.44 MB/s** |
| `InfosetArena` File roundtrip (192B Multi) | 10000 | **1.62 µs** | 1.62 µs | 1.50 µs | 1.67 µs | 1.92 µs | **608,658 o/s** | **111.45 MB/s** |

### 3.3 Portable Binary Validator & Native Rust Codec Baselines

| Operation | Iters | Mean | Median | Min | p95 | p99 | Throughput | Bandwidth |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| Portable Validator (64B Track) | 10000 | 93 ns | 83 ns | 41 ns | 125 ns | 125 ns | 8,607,082 o/s | 525.33 MB/s |
| Native decode (64B Track) | 10000 | 23 ns | 41 ns | 0 ns | 42 ns | 42 ns | 21,648,911 o/s | 1321.34 MB/s |
| Native encode (64B Track) | 10000 | 35 ns | 42 ns | 0 ns | 42 ns | 42 ns | 17,434,238 o/s | 1064.10 MB/s |
| Native roundtrip (64B Track) | 10000 | 33 ns | 42 ns | 0 ns | 42 ns | 42 ns | 17,513,135 o/s | 1068.92 MB/s |
| NativeFile decode (192B Multi) | 10000 | 47 ns | 42 ns | 0 ns | 83 ns | 84 ns | 12,697,058 o/s | 2324.90 MB/s |
| NativeFile encode (192B Multi) | 10000 | 38 ns | 42 ns | 0 ns | 42 ns | 42 ns | 14,727,541 o/s | 2696.69 MB/s |
| NativeFile roundtrip (192B Multi) | 10000 | 97 ns | 84 ns | 41 ns | 125 ns | 125 ns | 8,081,624 o/s | 1479.79 MB/s |

### 3.4 Performance Gap Comparison Summary

| Operation | Interpreted Mean | Comparison Mean | Speedup | Comparison Throughput |
| :--- | :---: | :---: | :---: | :---: |
| Parse -> Portable Validator (64B) | 1.13 µs | 93 ns | 12.1x | 8,607,082 o/s |
| Parse / Decode (64B Track) | 1.13 µs | 23 ns | 49.0x | 21,648,911 o/s |
| Unparse / Encode (64B Track) | 577 ns | 35 ns | 16.5x | 17,434,238 o/s |
| Roundtrip (64B Track) | 1.46 µs | 33 ns | 44.2x | 17,513,135 o/s |
| File Parse / Decode (192B) | 3.80 µs | 47 ns | 80.8x | 12,697,058 o/s |
| File Unparse / Encode (192B) | 2.50 µs | 38 ns | 65.8x | 14,727,541 o/s |
| File Roundtrip (192B) | 6.52 µs | 97 ns | 67.2x | 8,081,624 o/s |
| Arena Parse / Raw (64B Track) | 1.13 µs | **311 ns** | **3.6x** | 2,993,750 o/s |
| Arena Unparse / Raw (64B Track) | 577 ns | **257 ns** | **2.2x** | 3,573,343 o/s |
| Arena Roundtrip / Raw (64B Track) | 1.46 µs | **576 ns** | **2.5x** | 1,670,762 o/s |
| Arena File Parse / Raw (192B) | 3.80 µs | **868 ns** | **4.4x** | 1,122,665 o/s |
| Arena File Unparse / Raw (192B) | 2.50 µs | **739 ns** | **3.4x** | 1,313,140 o/s |
| Arena File Roundtrip / Raw (192B) | 6.52 µs | **1.62 µs** | **4.0x** | 608,658 o/s |
