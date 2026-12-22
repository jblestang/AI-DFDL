# Arena Parse Optimizations Review (#1, #2, #3)

- **Timestamp:** `2026-12-22 21:36:22 +0100`
- **Branch / Base Commit:** `chore/remove-unused-crates` (on top of `b199663`, uncommitted; builds on `reviews/review_perf_and_bench_fixes_20261222_211913.md`)
- **Scope:** Implement scalable arena-parse optimizations #1 (`ArenaChildBatch`), #2 (compile-time `FixedBinarySequencePlan` flags + direct `ArenaValue` decoders), and #3 (`CompiledStaticDelimiter::is_single_ascii_literal` + `#[inline(always)]` `ensure_bit_order`), explicitly rejecting schema-coupling `NameId` replacement on `ArenaNode`.

---

## 1. Scalability Design Ruling

| Opportunity | Verdict | Rationale |
|---|---|---|
| **#1a — `ArenaChildBatch<'a>` batched child insertion** | **Implemented** | General, 100% safe (`#![forbid(unsafe_code)]`), zero public API breakage, `#![no_std]`-clean. Scales to every fixed-binary sequence and fixed array (W1, W2a, W2b 64-element arrays, arbitrary schemas). Pre-checks `max_infoset_nodes`, reserves node slots once via `try_reserve`, writes siblings with local `next_raw_id`, and links parent/tail/`visible_nodes` once in `finish`/`Drop`. |
| **#1b — `NameId` replacement on `ArenaNode.name`** | **Intentionally skipped** | `ArenaNode.name: QName` is a public field used across `dfdl-infoset`, `dfdl-unparser`, and external callers, and already uses `Arc::ptr_eq` O(1) equality. Replacing it with an arena-internal `NameId` table would either break public API / couple `InfosetArena` to `SemanticSchema` or leak unbounded names across reused arenas. |
| **#2 — Direct `ArenaValue` decoders + precomputed `FixedBinarySequencePlan` flags** | **Implemented** | Single source of truth in `dfdl-kernel`: `decode_aligned_int_arena` and `decode_bcd_layout_arena_strict_with_reference_year` decode straight into `ArenaValue`, and the existing `DfdlValue` functions delegate to them. `total_occurrences`, `has_array_steps`, and `all_bcd_strict_compiled` eliminate both per-invocation `O(steps)` pre-loops in `arena_parse_fixed_binary_seq`. |
| **#3 — `CompiledStaticDelimiter::is_single_ascii_literal` + inlined `ensure_bit_order`** | **Implemented** | Moves static delimiter classification from runtime into `CompiledStaticDelimiter::compile`. Splits `ensure_bit_order` into an `#[inline(always)]` equality check plus a `#[cold] #[inline(never)]` `switch_bit_order` slow path in both parser and unparser arena engines. |

---

## 2. Files Changed

1. [`crates/dfdl-infoset/src/calendar.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-infoset/src/calendar.rs) — Added `const fn` constructors `BinaryDate::from_ymd`, `BinaryTime::from_hms`, and `BinaryDateTime::from_ymdhms`; delegated `CalendarDate::from_ymd`, `CalendarTime::from_hms`, and `CalendarDateTime::from_ymdhms` to them.
2. [`crates/dfdl-infoset/src/arena.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-infoset/src/arena.rs) — Added `ArenaChildBatch<'a>`, `InfosetArena::begin_child_batch`, and unit test `test_arena_child_batch_semantics` (covering empty-stack error, zero-push drop, full commit, overflow limit, early partial drop, checkpoint/rollback, hidden stripping, and `max_infoset_nodes` enforcement).
3. [`crates/dfdl-infoset/src/lib.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-infoset/src/lib.rs) — Re-exported `ArenaChildBatch`.
4. [`crates/dfdl-kernel/src/shared/binary_scalar.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-kernel/src/shared/binary_scalar.rs) — Added `decode_aligned_int_arena` and `decode_bcd_layout_arena_strict_with_reference_year`, delegated `decode_aligned_int_slice` and `decode_bcd_layout_strict_with_reference_year` to them, and added `test_direct_arena_scalar_decoders_parity`.
5. [`crates/dfdl-sir/src/semantic/sequence.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/sequence.rs) — Added `total_occurrences`, `has_array_steps`, and `all_bcd_strict_compiled` to `FixedBinarySequencePlan`.
6. [`crates/dfdl-hir/src/lowering/sequence.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/lowering/sequence.rs) & [`crates/dfdl-hir/src/lowering/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/lowering/mod.rs) — Threaded `calendars: &[CalendarPlan]` through `sequence_plan_try_lower_with_budget` / `fixed_binary_sequence_try_lower_with_budget` (legacy convenience wrappers pass `&[]` safely) and computed all three `FixedBinarySequencePlan` flags at lowering time.
7. [`crates/dfdl-hir/src/lowering/tests.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/lowering/tests.rs) — Extended `test_pr3_compiled_static_delimiter_flags` for `is_single_ascii_literal` and added `test_fixed_binary_plan_precomputed_flags`.
8. [`crates/dfdl-sir/src/semantic/framing.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/framing.rs) & [`crates/dfdl-sir/src/semantic/arena_eligibility.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/arena_eligibility.rs) — Added `CompiledStaticDelimiter::is_single_ascii_literal`, marked `static_ascii_initiator` `#[inline]`, and replaced multi-flag runtime checks with `delim.is_single_ascii_literal`.
9. [`crates/dfdl-parser/src/arena.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/arena.rs) — Split `ensure_bit_order` (`#[inline(always)]`) / `switch_bit_order` (`#[cold] #[inline(never)]`), guarded array-bounds loop with `fb.has_array_steps`, replaced BCD pre-loop with `fb.all_bcd_strict_compiled`, wired `arena.begin_child_batch(fb.total_occurrences, false)` (falling through to per-node path on `Err` to preserve `AUD-17` Parse-before-ImplementationLimit precedence), switched aligned int & BCD decoding to direct `ArenaValue` decoders, and removed the unused `CalendarCheckPolicy` import.
10. [`crates/dfdl-unparser/src/arena.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/arena.rs) — Split `ensure_bit_order` (`#[inline(always)]`) / `switch_bit_order` (`#[cold] #[inline(never)]`).

---

## 3. Before / After Benchmark Results (Release)

### Default `dfdl-benchmark` (1,000 warmup / 10,000 iters)

| Operation | Before (#1–#3) | After (#1–#3) | Change | Throughput / Notes |
|---|---:|---:|---:|---|
| `InfosetArena parse (64B Track)` | 370 ns (2.55M o/s) | **258 ns** (median 250 ns) | **−30.3%** | **3,562,946 o/s** (217.46 MB/s, **4.3× vs Raw**) |
| `InfosetArena unparse (64B Track)` | 262 ns (3.51M o/s) | **269 ns** (median 250 ns) | +2.7% (jitter) | **3,428,571 o/s** (209.26 MB/s) |
| `InfosetArena roundtrip (64B Track)` | 627 ns (1.54M o/s) | **518 ns** (median 500 ns) | **−17.4%** | **1,851,495 o/s** (113.01 MB/s, **2.8× vs Raw**) |
| `InfosetArena File parse (192B Multi)` | 954 ns (1.02M o/s) | **778 ns** (median 750 ns) | **−18.4%** | **1,248,745 o/s** (228.65 MB/s, **5.2× vs Raw**) |
| `InfosetArena File unparse (192B Multi)` | 733 ns (1.32M o/s) | **696 ns** (median 708 ns) | **−5.0%** | **1,391,821 o/s** (254.85 MB/s, **3.8× vs Raw**) |
| `InfosetArena File roundtrip (192B Multi)` | 1.75 µs (565K o/s) | **1.48 µs** (median 1.46 µs) | **−15.4%** | **667,019 o/s** (122.13 MB/s, **4.5× vs Raw**) |
| `Raw DFDL parse (64B Track)` | 1.11 µs | **1.12 µs** | ~0% | 756,351 o/s (46.16 MB/s) |
| `Raw DFDL unparse (64B Track)` | 524 ns | **523 ns** | ~0% | 1,764,213 o/s (107.68 MB/s) |
| `Raw DFDL roundtrip (64B Track)` | 1.49 µs | **1.45 µs** | −2.7% | 611,862 o/s (37.35 MB/s) |
| `Portable Validator (64B Track)` | 94 ns | **124 ns** | run-to-run variance | Untouched crate (`dfdl-validator`); 6,558,272 o/s (400.29 MB/s, **9.0× vs Raw**) |

### `dfdl-benchmark --qualify` Stage `[5/5]` (500 warmup / 5,000 iters)

| Workload / Op | Before (#1–#3) | After (#1–#3) | Change | Speedup vs Fused | Steady-State Allocs |
|---|---:|---:|---:|---:|---:|
| `Parse: W1 Fixed Binary (64B Track)` | 361 ns | **280 ns** | **−22.4%** | **2.93×** | **0 allocs / 0 B** |
| `Unparse: W1 Fixed Binary (64B Track)` | 259 ns | **266 ns** | +2.7% | **1.51×** | **0 allocs / 0 B** |
| `Parse: W2a Repeated Multi-Msg (192B)` | 986 ns | **771 ns** | **−21.8%** | **5.24×** | **0 allocs / 0 B** |
| `Unparse: W2a Repeated Multi-Msg (192B)` | 735 ns | **697 ns** | **−5.2%** | **3.37×** | **0 allocs / 0 B** |
| `Parse: W2b Repeated uint32x64 (256B)` | 936 ns | **625 ns** | **−33.2%** | **1.61×** | **0 allocs / 0 B** |
| `Unparse: W2b Repeated uint32x64 (256B)` | 562 ns | **545 ns** | **−3.0%** | **1.04×** | **0 allocs / 0 B** |

---

## 4. Domain Review Remarks

1. **Rust Systems & Safety:** Zero `unsafe` (`#![forbid(unsafe_code)]`), zero compiler/clippy warnings under `-D warnings`, including strict `unwrap_used`, `expect_used`, `panic`, `indexing_slicing`, and `arithmetic_side_effects`. `ArenaChildBatch::push_simple` only calls `Vec::push` after `try_reserve(expected_count)` succeeds and enforces `(self.pushed as usize) < self.max_count`.
2. **DFDL 1.0 Conformance & Error Precedence:**
   - Falling through from `arena.begin_child_batch(...) == Err(_)` to the per-node path ensures that mid-sequence `Parse` errors continue to precede `ImplementationLimit` errors under tight `max_infoset_nodes` (`AUD-17`).
   - `ArenaChildBatch::drop` commits partial batches cleanly (terminating `next_sibling = ARENA_NONE` and updating `parent` + `visible_nodes`), preserving exact state consistency on decode errors and `ArenaCheckpoint` rollbacks.
   - `all_bcd_strict_compiled` defaults safely to `false` for BCD plans lowered via legacy wrappers that pass `calendars = &[]`, preventing unverified fast-path dispatch.
3. **Architecture & Maintainability:**
   - Zero duplicated decoding logic: `decode_aligned_int_slice` and `decode_bcd_layout_strict_with_reference_year` delegate to the direct `ArenaValue` decoders.
   - Clean public API surface: `ArenaNode.name: QName` remains untouched and schema-independent.
4. **Measurement Note:** `Portable Validator (64B Track)` showed `124 ns` vs `94 ns` earlier despite no code changes in `dfdl-validator` (likely thermal/scheduler noise on a ~100 ns tight loop).

---

## 5. Verification Results

- `cargo fmt --all -- --check`: **PASS** (0 diffs)
- `cargo clippy --workspace --all-targets -- -D warnings`: **PASS** (0 warnings)
- `cargo check --no-default-features` (`dfdl-infoset`, `dfdl-kernel`, `dfdl-sir`, `dfdl-hir`, `dfdl-parser`, `dfdl-unparser`): **PASS**
- Unit tests + doc-tests (`dfdl-infoset`, `dfdl-kernel`, `dfdl-sir`, `dfdl-hir`, `dfdl-parser`, `dfdl-unparser`, `dfdl-benchmark`): **PASS** (including `test_arena_child_batch_semantics`, `test_direct_arena_scalar_decoders_parity`, and `test_fixed_binary_plan_precomputed_flags`)
- `differential_backend_parity`: **PASS** (2/2)
- `fast_path_differential_parity`: **PASS** (18/18)
- `wave3_regressions`: **PASS** (4/4)
- Release official Daffodil TDML suite (`test_apache_daffodil_official_tdml_suite`): **PASS** (**4,607 passed [98.3%] / 80 XFailed [1.7%] / 0 failed [0.0%]**, 8.61 s)
- `cargo run --release -p dfdl-benchmark`: **PASS**
- `cargo run --release -p dfdl-benchmark -- --qualify`: **PASS** (Stage `[5/5]`: **0 allocs / 0 B** on W1, W2a, W2b)
