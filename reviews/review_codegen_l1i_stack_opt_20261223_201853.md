# Review: AArch64 Codegen, L1I Footprint & Stack-Frame Optimization (Phase 4)

- **Timestamp:** `2026-12-23T20:18:53+01:00`
- **Branch:** `feature/Linear_Bytecode_IR` (base commit `9f26f66`, uncommitted working tree)
- **Hardware:** Apple M2 (4 P-cores @ ~3.39–3.40 GHz, 8-wide decode/retire, 16 GB RAM; `L1I = 192 KB`, `L1D = 128 KB`, `L2 = 16 MB`, no L3, cache line = `128 B`)
- **Scope:** Phase 4 codegen / L1I / stack-frame optimizations across `dfdl-parser`, `dfdl-unparser`, and `dfdl-infoset` (on top of Phase 3's `AlignedFixedOp` / `BcdTimeHms` / VM fast-path split).

## 1. Summary of Changes

1. **VM fast/PoU split & cold error outlining** (Phase 4 Attempt 1 — kept):
   - `crates/dfdl-parser/src/bytecode_vm.rs`: `run_parse_bytecode` (`#[inline]`), `run_parse_bytecode_fast` (`#[inline(never)]`), `run_parse_bytecode_pou` (`#[cold] #[inline(never)]`), outlined `err_complex_insufficient_bits`.
   - `crates/dfdl-unparser/src/bytecode_vm.rs`: outlined 7 `#[cold] #[inline(never)]` `format!` error helpers (`err_missing_elem`, `err_unexpected_elem`, `err_trailing_children`, `err_complex_overflow`, `err_choice_no_match`, `err_loop_missing_required`, `err_loop_too_few`).
   - `crates/dfdl-unparser/src/arena.rs`: extracted `#[inline(never)] arena_unparse_fixed_binary_seq_general`, removed unused `bytes_slab` in thin wrapper, marked `arena_unparse_aligned_ops` `#[inline(never)]`, replaced `take_node`/`encode_err` closures with `take_aligned_node` + 4 cold error helpers, marked `encode_single_aligned_op` `#[inline(always)]`, outlined `encode_single_aligned_op_cold`.
2. **Parser aligned array outlining** (fixed Attempt 1's `16,216 B` bloat down to `7,712 B`):
   - `crates/dfdl-parser/src/arena.rs`: extracted the `if rep > 1` homogeneous array loop (18 `extend_fixed_scalars` monomorphizations) into `#[inline(never)] arena_parse_aligned_array_step` (hot for W2b, out of line for W1/W2a).
   - Added `#[cold] #[inline(never)] decode_single_aligned_op_outlined` so `#[inline(always)] decode_single_aligned_op` is inlined **strictly once** inside `arena_parse_aligned_ops`.
3. **Jump-threading clone & inline error/alloc bloat elimination** (fixed `7,712 B` down to **`2,872 B`**):
   - `crates/dfdl-infoset/src/arena.rs`: split `InfosetArena::push_bytes` into a compact capacity-checked fast path (`cur_len.checked_add(add_len)` + `<= u32::MAX` + `<= capacity`) and a `#[cold] #[inline(never)] push_bytes_slow` path (`u32::try_from` errors + `try_extend_from_slice`), removing 4 inlined copies of `RawVecInner::try_reserve` + `__rust_alloc` + `SpecExtend` from `arena_parse_aligned_ops`.
   - `crates/dfdl-infoset/src/arena.rs`: outlined `#[cold] #[inline(never)] err_batch_capacity_exceeded` used by `push_simple_id`, `push_simple_id_loc`, and `extend_fixed_scalars`, and added `test_push_bytes_cold_grow_and_warm_fast_path`.
   - `crates/dfdl-parser/src/arena.rs`: replaced `reference_year: Option<i32>` with branchless `ref_year: (bool, i32)` across `decode_single_aligned_op`, `decode_single_aligned_op_outlined`, and `decode_single_aligned_op_cold` (converting back to `Option<i32>` only inside `decode_single_aligned_op_cold`), eliminating LLVM's dual jump-table clone.
   - `crates/dfdl-parser/src/arena.rs`: outlined `#[cold] #[inline(never)]` error constructors `err_aligned_slice_oob`, `err_aligned_width_mismatch`, and `err_aligned_bool_mismatch` alongside `err_invalid_bcd_calendar`.

## 2. Latency Progression (Release)

### Default FakeTDL Benchmark (`1,000` warmup, `10,000` iters)

| Benchmark / Op | Phase 0 | Phase 1 | Phase 2 | Phase 3 | Phase 4 (Att. 1) | Phase 4 (Att. 2) | **Phase 4 (Final)** | vs Raw |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `InfosetArena parse (64B Track)` | 255 ns | 247 ns | 279 ns | 217 ns | 259 ns | 264 ns | **212 ns** | **5.4×** |
| `InfosetArena unparse (64B Track)` | 259 ns | 260 ns | 229 ns | 196 ns | 181 ns | 184 ns | **179 ns** | **3.0×** |
| `InfosetArena roundtrip (64B Track)` | 485 ns | 487 ns | 480 ns | 411 ns | 419 ns | 416 ns | **360 ns** | **4.1×** |
| `InfosetArena File parse (192B Multi)` | 737 ns | 662 ns | 720 ns | 666 ns | 715 ns | 685 ns | **594 ns** | **6.8×** |
| `InfosetArena File unparse (192B Multi)` | 669 ns | 662 ns | 625 ns | 531 ns | 505 ns | 503 ns | **507 ns** | **5.1×** |
| `InfosetArena File roundtrip (192B Multi)` | 1.40 µs | 1.33 µs | 1.35 µs | 1.20 µs | 1.23 µs | 1.20 µs | **1.10 µs** | **6.2×** |

### Qualify Gate Q (`--qualify`, `500` warmup, `5,000` iters)

| Workload / Op (`ArenaMean`) | Phase 2 | Phase 3 | Phase 4 (Att. 1) | Phase 4 (Att. 2) | **Phase 4 (Final)** | Speedup vs Fused | Allocs |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `W1 Parse (64B Track)` | 270 ns | 236 ns | 257 ns | 248 ns | **199 ns** | **4.22×** | `0/0` |
| `W1 Unparse (64B Track)` | 232 ns | 202 ns | 182 ns | 178 ns | **184 ns** | **2.18×** | `0/0` |
| `W2a Parse (192B Multi)` | 773 ns | 666 ns | 722 ns | 686 ns | **595 ns** | **6.83×** | `0/0` |
| `W2a Unparse (192B Multi)` | 625 ns | 526 ns | 511 ns | 512 ns | **506 ns** | **5.10×** | `0/0` |
| `W2b Parse (256B u32×64)` | 528 ns | 145 ns | 143 ns | 144 ns | **144 ns** | **7.17×** | `0/0` |
| `W2b Unparse (256B u32×64)` | 471 ns | 212 ns | 120 ns | 155 ns | **108 ns** | **5.27×** | `0/0` |
| `W3 Parse (85B CSV)` | 625 ns | 610 ns | 619 ns | 634 ns | **641 ns** | **12.31×** | `0/0` |
| `W3 Unparse (85B CSV)` | 379 ns | 390 ns | 395 ns | 372 ns | **386 ns** | **17.62×** | `0/0` |
| `W4 Parse (34B DynExpr)` | 1.28 µs | 1.35 µs | 1.31 µs | 1.27 µs | **1.27 µs** | **4.43×** | `0/0` |
| `W4 Unparse (34B DynExpr)` | 1.31 µs | 1.33 µs | 1.32 µs | 1.32 µs | **1.31 µs** | **8.58×** | `0/0` |
| `W5 Parse (16B Choice)` | 776 ns | 802 ns | 762 ns | 761 ns | **757 ns** | **7.50×** | `0/0` |
| `W5 Unparse (16B Choice)` | 236 ns | 181 ns | 190 ns | 186 ns | **182 ns** | **5.36×** | `0/0` |
| `W6 Parse (45B OVC)` | 1.40 µs | 1.41 µs | 1.43 µs | 1.36 µs | **1.41 µs** | `0.81×` | `15 / 1981 B` |
| `W6 Unparse (45B OVC)` | 2.98 µs | 3.07 µs | 3.00 µs | 2.93 µs | **3.01 µs** | `0.79×` | `56 / 4501 B` |

*(Reference baselines from Final run: Raw DFDL 64B parse `1.15 µs`, unparse `534 ns`, roundtrip `1.47 µs`; Portable Validator `98 ns`; Native Rust 64B decode `21 ns`, encode `18 ns`, roundtrip `33 ns`; NativeFile 192B decode `46 ns`, encode `37 ns`, roundtrip `99 ns`.)*

## 3. AArch64 L1I Code Size, Stack Frames & Jump Tables (`nm` + `otool -tV`)

Binary: `target/release/dfdl-benchmark` (`SliceByteSource` / `&mut VecByteSink` monomorphizations).

| Function | Before Phase 4 | Phase 4 (Att. 1) | Phase 4 (Att. 2) | **Phase 4 (Final)** | Stack | JT | Calls |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `arena_parse_aligned_ops` | 3,712 B | 16,216 B | 7,712 B | **2,872 B** (`-82.3%` vs Att. 1, `-22.6%` vs P3) | 544 B | **1** | **16** (`0` alloc) |
| `arena_parse_aligned_array_step` | *(inlined)* | *(inlined)* | 3,036 B | **3,912 B** | 480 B | 1 | 41 |
| `arena_parse_fixed_binary_seq` | 7,204 B | 1,532 B | 1,532 B | **1,532 B** (`-78.7%`) | 448 B | 0 | 15 |
| `arena_parse_fixed_binary_seq_general` | *(merged)* | — | — | **7,300 B** | 1,344 B | 2 | 45 (`alloc=1`) |
| `arena_unparse_aligned_ops` | 3,416 B (+916 B closure) | 4,528 B | 4,528 B | **4,528 B** | 432 B | 1 | 27 |
| `arena_unparse_fixed_binary_seq` | 5,048 B | 888 B | 888 B | **888 B** (`-82.4%`) | 512 B | 0 | 5 |
| `arena_unparse_fixed_binary_seq_general` | *(merged)* | — | — | **4,504 B** | 672 B | 0 | 38 (`alloc=2`) |
| `decode_single_aligned_op_cold` | — | 2,072 B | 2,072 B | **1,916 B** | 272 B | 0 | 15 |
| `decode_single_aligned_op_outlined` | — | — | 1,768 B | **1,868 B** | 160 B | 1 | 8 |
| `encode_single_aligned_op_cold` | — | 776 B | 776 B | **776 B** | 128 B | 0 | 6 |
| `push_bytes_slow` | *(inlined 4×)* | *(inlined)* | *(inlined 4×)* | **492 B** | 96 B | 0 | 5 (`alloc=1`) |
| `run_parse_bytecode_fast` | 15,944 B | 5,504 B | 5,504 B | **5,504 B** (`-65.5%`) | 864 B | 1 | 38 |
| `run_parse_bytecode_pou` | *(merged)* | 10,588 B | 10,588 B | **10,588 B** (`#[cold]`) | 1,600 B | 1 | 61 (`alloc=1`) |
| `run_unparse_bytecode` | 8,636 B | 7,896 B | 7,896 B | **7,896 B** | 784 B | 1 | 43 |
| `parse_into_arena_with_reference_year` | 3,364 B | 3,428 B | 3,428 B | **3,428 B** | 848 B | 0 | 50 (`alloc=2`) |
| `unparse_arena` | 1,556 B | 1,556 B | 1,556 B | **1,556 B** | 768 B | 0 | 19 |

Key structural confirmation in `arena_parse_aligned_ops`:
- Strictly **1 jump table** (down from 2).
- Strictly **0** `try_reserve` / `__rust_alloc` / `SpecExtend` calls (all routed through `push_bytes_slow`).
- Only 1 hot call (`arena_parse_aligned_array_step`, only taken when `rep > 1`); all remaining calls are `#[cold]` error/fallback paths or `RawVec::grow_one` / `do_reserve_and_handle` (capacity guard cold paths).

## 4. Hardware IPC (`proc_pid_rusage(RUSAGE_INFO_V4)`)

Measured via differential `BENCH_ITERS` runs (`ri_instructions`, `ri_cycles`, `ri_user_time` in Mach ticks of `125/3 ns`, full 36-`u64` struct after `ri_uuid[16]`).

| Suite | Delta | `d_inst` | `d_cyc` | **IPC** | Eff. Freq | Wall `dt` |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| FakeTDL default | `10k → 60k` (`50k` iters) | `17.89 B` | `3.66 B` | **4.89** | `3.40 GHz` | `1.077 s` |
| Qualify W1–W6 | `5k → 25k` (`20k` iters) | `72.22 B` | `13.44 B` | **5.37** | `3.39 GHz` | `3.960 s` |

*(For reference, Phase 3 / before Phase 4 ran `IPC = 5.10` on FakeTDL default and `IPC = 5.39` on Qualify W1–W6. The slight IPC dip on FakeTDL default accompanies substantially fewer retired instructions per iteration on the shorter hot path — `17.89 B` per `50k` delta vs `~18.23 B` normalized from `36.46 B` per `100k` — because cold-branch elimination and smaller L1I footprint reduce speculative wrong-path instructions while hitting the same `3.40 GHz` clock.)*

*Tooling note:* `xcrun xctrace record --template 'CPU Counters'` aborts (`SIGABRT`, exit `134`) on this host due to a missing weak symbol in Xcode 16's `Devices.xrplugin`, so hardware counters are collected via `proc_pid_rusage(RUSAGE_INFO_V4)`.

## 5. Multi-Domain Code Review

### AArch64 / Systems Performance
- **Pass:** `arena_parse_aligned_ops` fits comfortably in a single L1I region (`2,872 B` = ~22.4 M2 cache lines of `128 B`), down from `16,216 B` (~126.7 lines). W1 parse broke the **200 ns** barrier (`199 ns` in `--qualify`), and W2a parse dropped by **72 ns** (`666 → 595 ns`).
- **Observation (non-blocking):** `arena_parse_aligned_ops` still has 2 calls to `RawVec::do_reserve_and_handle` (from `self.bytes.extend_from_slice(data)` inside `push_bytes` fast path, even though `new_len <= self.bytes.capacity()` is already checked above it) and `RawVec<ArenaNode>::grow_one` (from `self.arena.nodes.push`). These are cold branches placed past the main loop and do not affect W1 (`199 ns`).
- **Observation (non-blocking):** `arena_parse_aligned_array_step` has 18 tiny `SpecExtend` tail clones (~204–208 B each), which are cold/out-of-line from `arena_parse_aligned_ops` and keep W2b at `144 ns` parse / `108 ns` unparse.

### Rust Safety, `#![no_std]`, and Panic-Safety
- **Pass:** Zero `unsafe` code introduced (`#![forbid(unsafe_code)]` preserved).
- **Pass:** Zero `unwrap()` / `expect()` / `panic!` / unchecked indexing or wrapping arithmetic in production code. `cur_len.checked_add(add_len)` guards `push_bytes` against overflow; `as u32` casts are strictly guarded by `new_len <= (u32::MAX as usize)`.
- **Pass:** All 11 `#![no_std]` crates check cleanly with `--no-default-features`.
- **Pass:** `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings` pass with zero warnings.

### DFDL 1.0 Conformance & Parity
- **Pass:** No semantic behavior changed. `ref_year: (bool, i32)` is strictly isomorphic to `Option<i32>` and reconstructs `ref_year.0.then_some(ref_year.1)` inside `decode_single_aligned_op_cold` before invoking `decode_bcd_layout_arena_strict_with_reference_year`.
- **Pass:** `push_bytes` fast path preserves exact `ArenaBytesSpan { offset, len }` and `u32::MAX` overflow `ImplementationLimit` checks via `push_bytes_slow`.
- **Pass:** Official Apache Daffodil TDML suite (release): **4,606 passed / 81 XFailed / 0 failed** (188/190 suites executed, 2 known malformed skipped).
- **Pass:** `differential_backend_parity` (`2/2`) and `fast_path_differential_parity` (`22/22`) pass.

### Testing & Verification Summary
| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --workspace --all-targets -- -D warnings` | Pass (0 warnings) |
| 11-crate `#![no_std]` check (`--no-default-features`) | Pass |
| `cargo test -p dfdl-infoset --quiet` | `25 passed; 0 failed` (incl. new `test_push_bytes_cold_grow_and_warm_fast_path`) |
| `cargo test -p dfdl-parser --quiet` | `137 passed; 0 failed` |
| `differential_backend_parity` | `2 passed; 0 failed` |
| `fast_path_differential_parity` | `22 passed; 0 failed` |
| Official Daffodil TDML (release) | `4,606 passed; 81 XFailed; 0 failed` |

## 6. Follow-up Opportunities (Deferred)
- Keep `arena_unparse_aligned_ops` as-is (`4,528 B`, `179–184 ns` W1, `506–507 ns` W2a, `108 ns` W2b).
- Optional future experiment: `push_bytes` fast path could avoid emitting `do_reserve_and_handle` by inspecting whether `copy_nonoverlapping` is unavailable under `#![forbid(unsafe_code)]` (it is — so `extend_from_slice` is the clean safe idiom, and LLVM already places `do_reserve_and_handle` cold).
