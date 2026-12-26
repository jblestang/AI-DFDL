# Multi-Domain Review: Cranelift `JitLinearCodec` & `dfdl-validator` Bytecode VM (Option A)

**Timestamp:** `2026-12-24 09:07:20 +0100`
**Branch:** `feature/Linear_Bytecode_IR` (base HEAD `9f26f66`, uncommitted working tree)
**Host Hardware:** Apple M2 (`Mac14,2`, 4 P-cores, 8-wide decode/retire, `L1I=192 KB`, `L1D=128 KB`, `L2=16 MB`, `L3=None`, `128 B` cache line)
**Domains Reviewed:** Rust & ABI Safety · Cranelift Codegen · DFDL 1.0 Conformance · `#![no_std]` & Bounds Safety · Performance / Microarchitecture

---

## 1. Executive Summary

Option A compiled `LinearBytecodePlan` + `FusedAlignedOp` directly to native machine code via Cranelift (`JitLinearCodec`), locked a `#[repr(C)]` `56 B` `ArenaNode` ABI in `dfdl-infoset`, eliminated redundant warm-path `memset` zeroing across both parse (`prepare_jit_write_for_qnames`) and unparse (`out.reserve` + `out.set_len`), optimized fixed-array JIT loops (64-bit packed leaf headers, running pointers, hoisted constants, single-branch folded unparse guards), and polished the compact `16 B` `dfdl-validator` bytecode VM (`const OP_*` patterns + halt inside `match`).

All verification gates passed cleanly:

- `cargo fmt --all -- --check` — **PASS**
- `cargo clippy --workspace --all-targets -- -D warnings` — **PASS (0 warnings)**
- `#![no_std]` checks (`--no-default-features`) — **12/12 PASS**
- Targeted unit & parity tests: `dfdl-infoset` (27/27), `dfdl-validator` (8/8), `dfdl-jit` (27/27 unit + 1/1 dump + 2/2 faketdl + 5/5 `test_linear_bytecode_jit`), `dfdl-parser` (137/137), `dfdl-sir` (20/20), `dfdl-unparser` (64/64 + 2/2), `differential_backend_parity` (2/2), `fast_path_differential_parity` (22/22) — **ALL PASS**
- Official Apache Daffodil TDML Suite (release) — **4,606 passed (98.3%) / 81 XFailed (1.7%) / 0 failed (0.0%)** (`188` suites, `2` known malformed skipped, `8.69 s`)

---

## 2. Benchmark Results (Before vs. After Option A)

### 2.1 `JitLinearCodec` vs. Tier 1 `InfosetArena` & Raw DFDL

| Workload / Op | Pre-Option A (Initial JIT) | Post-Option A (Per-op Mean) | Post-Option A (Batched) | Tier 1 `InfosetArena` | Speedup vs. Arena | Speedup vs. Raw DFDL | Emitted Code (P / U) |
|---|---:|---:|---:|---:|---:|---:|---:|
| **W1 Fixed Binary (64B Track) parse** | 86 ns (78.0 ns batch) | **55 ns** (med 42, p99 84) | **41.5 ns** (`24.1M o/s`, `1.47 GB/s`) | 189 ns (190.4 ns batch) | **4.59×** (batch) / **4.01×** (`--qualify`) | **15.2×** / **20.2×** | `6,344 B` / `7,440 B` |
| **W1 Fixed Binary (64B Track) unparse** | 52 ns (49.5 ns batch) | **46 ns** (med 42, p99 84) | **46.3 ns** (`21.6M o/s`, `1.32 GB/s`) | 178 ns (159.6 ns `--qualify`) | **3.63×** (`--qualify`) | **9.2×** | `6,344 B` / `7,440 B` |
| **W1 Fixed Binary (64B Track) roundtrip** | 130 ns (118.9 ns batch) | **96 ns** (med 84, p99 125) | **87.1 ns** (`11.5M o/s`, `701 MB/s`) | 358 ns | **3.73×** / **4.11×** (batch) | **13.5×** / **14.9×** | — |
| **W2a Multi-Msg (192B) parse** | 227 ns (216.8 ns batch) | **169 ns** (med 167, p99 209) | **162.0 ns** (`6.17M o/s`, `1.13 GB/s`) | 613 ns (585.6 ns `--qualify`) | **3.62×** / **3.72×** (`--qualify`) | **23.6×** / **24.6×** | `9,024 B` / `8,580 B` |
| **W2a Multi-Msg (192B) unparse** | 172 ns (183.4 ns batch) | **161 ns** (med 167, p99 209) | **161.4 ns** (`6.20M o/s`, `1.13 GB/s`) | 500 ns (482.9 ns `--qualify`) | **3.02×** (`--qualify`) | **15.8×** | `9,024 B` / `8,580 B` |
| **W2a Multi-Msg (192B) roundtrip** | — | **336 ns** (med 333, p99 375) | — | 1.12 µs | **3.33×** | **20.8×** | — |
| **W2b Repeated `u32×64` (256B) parse** | 179.1 ns (`0.85×`) | — | **76.1 ns** (`--qualify` 5k) | 148.2 ns (`--qualify` 5k) | **1.95×** | **13.7×** (vs. `1.04 µs` fused) | `624 B` / `416 B` |
| **W2b Repeated `u32×64` (256B) unparse** | 125.1 ns (`0.61×`) | — | **69.0 ns** (`--qualify` 5k) | 74.8 ns (`--qualify` 5k) | **1.09×** | **8.6×** (vs. `593 ns` fused) | `624 B` / `416 B` |

> Note: Apple M2 `Instant::now()` has a `41.67 ns` Mach tick floor (`125/3 ns`); batched timings amortize that floor across `5,000`–`10,000` calls. A transient OS jitter spike occurred during the first default benchmark run (`JitLinear File unparse` `559 ns` per-op); the uncontended re-run immediately stabilized to `169 ns` / `161 ns` / `336 ns` (and `41.5 ns` / `46.3 ns` / `87.1 ns` batched for W1).

### 2.2 Portable Validator & Native Rust Reference

| Engine / Op | Mean (per-op) | Batched (10k ops) | Throughput (batched) | Bandwidth (batched) | Speedup vs. Raw DFDL |
|---|---:|---:|---:|---:|---:|
| **Portable Validator (64B Track)** | **27 ns** | **28.2 ns** | `35.50M o/s` | `2,166.93 MB/s` | **31.0×** (per-op) / **29.7×** (batch) |
| Native Rust decode (64B Track) | 22 ns | 7.9 ns | `126.52M o/s` | `7,721.86 MB/s` | 38.0× (per-op) |
| Native Rust encode (64B Track) | 19 ns | 6.3 ns | `157.58M o/s` | `9,618.20 MB/s` | 22.2× (per-op) |

> *Observation:* Portable Validator landed at `27 ns` per-op / `28.2 ns` batched (vs. the aspirational `< 25 ns` batched target; `~4×` faster than the pre-VM `98–124 ns` baseline).

### 2.3 Hardware Microarchitecture & Symbol Sizes (`proc_pid_rusage(RUSAGE_INFO_V4)`)

| Workload (`target/release/dfdl-benchmark`) | Delta Wall (`N=50k − N=1k`) | Delta Instructions | Delta Cycles | **IPC** | Est. Clock | Peak Footprint |
|---|---:|---:|---:|---:|---:|---:|
| Default (FakeTDL + JitLinear + Validator) | `1.146 s` | `18,910,225,211` | `3,705,954,057` | **5.103** | `3.23 GHz` | `8.80 MiB` |
| `--qualify` (W1–W6 + W2b) | `9.824 s` | `179,126,742,535` | `33,124,803,586` | **5.408** | `3.37 GHz` | `8.16 MiB` |

`nm -n -C target/release/dfdl-benchmark` symbol sizes:

- `dfdl_validator::bytecode_vm::exec_single_bc_op`: **`3,956 B`** (`0x10001a328`..`0x10001b29c`; `exec_bytecode_exact` inlined into caller)
- `ValidatorBytecode::compile`: **`3,064 B`** (`0x10001cc4c`..`0x10001d844`)
- `JitLinearCodec` machine code: W1 `6,344 B` parse / `7,440 B` unparse; W2a `9,024 B` parse / `8,580 B` unparse; W2b `624 B` parse / `416 B` unparse (all well within M2's `192 KB` L1I cache).

---

## 3. Domain-by-Domain Findings

### 3.1 Rust & ABI Safety (`dfdl-infoset`, `dfdl-jit`)
- **Pass (ABI Lock):** `#[repr(C)]` and `#[repr(C, u8)]` layouts on `ArenaNode` (`56 B`), `ArenaElementState` (`32 B`), `ArenaValue` (`24 B`), `ArenaBytesSpan` (`8 B`), `BinaryTime` (`12 B`), and `JitParseOut` are enforced by compile-time `size_of` / `offset_of!` assertions in both `dfdl-infoset` and `dfdl-jit`.
- **Pass (`prepare_jit_write_for_qnames`):** Only grows the uninitialized delta (`len..max`) when `len < max`; reuses already-initialized `Copy` `ArenaNode`/`u8` storage on warm calls with zero `memset` and zero `Arc` atomic traffic (`Arc::ptr_eq`). Rejects location tracking (`self.locations.is_some()`), node/byte limit overflows, and uses checked `.get_mut(..max)` slicing.
- **Pass (`try_unparse_jit_only` `out.set_len` Soundness):** Verified every `out_pos_var` advance across `emit_encode_aligned_scalar`, `emit_write_literal`, `emit_fill_to`, and alignment fills writes every byte in `0..out_pos_var` before returning `ret >= 0`. On bailout (`ret < 0`) or capacity overflow, `out.clear()` runs without exposing uninitialized memory.
- **Minor Observation:** `unsafe` remains strictly confined to `dfdl-jit`; all 12 core crates remain `#![forbid(unsafe_code)]`.

### 3.2 Cranelift Codegen (`crates/dfdl-jit/src/bytecode.rs`)
- **Pass (Zero Redundant Slack on `DirectFixedRootPlan`):** `estimate_plan_sizes` now emits exact `(base_nodes = 1 + total_occs, base_bytes, base_unparse_wire)` for flat fixed-binary roots, eliminating `+4` node / `+16` byte / `+64` wire padding.
- **Pass (W2b Loop Optimizations):**
  - `emit_store_leaf_header` packs the 6 × 32-bit fields into 3 × 64-bit stores on `#[cfg(target_endian = "little")]` (preserving 32-bit stores on big-endian).
  - `emit_parse_fixed_seq` `repeat_count > 1` loop replaced `imul_imm_s(i, 56)` and `imul_imm_s(i, byte_len)` with running `wptr_var += byte_len`, `nptr_var += 56`, `nsib_var += 1`, `rem_var -= 1`, and hoisted `hoisted_parent_fc`, `hoisted_lc_base`, `hoisted_cc_nf`.
  - `emit_unparse_fixed_seq` folded `name_id`, `state_tag`, and `val_tag` validation into a single `brif` per element via `check_name_id: Option<u32>` and used running pointers + decrementing counter.
- **Future Headroom (Not Needed Now):** W2b unparse (`69.0 ns` vs. `74.8 ns` Arena) is bound by the `64 × 56 B = 3,584 B` strided `ArenaNode` read footprint plus per-element `ldrb/ldrb/ldr` checks; 2–4× unrolling or a future SoA/compact node layout (Option B) could cut W2b unparse below `35 ns` if ever prioritized.

### 3.3 DFDL 1.0 Conformance
- **Pass (Zero Semantic Drift):** `JitLinearCodec` fails closed (`-1` bailout) on non-ASCII bytes, invalid boolean representations, invalid BCD nibbles/ranges, non-contiguous child lists, leftover bytes, location tracking, or unsupported branches, delegating transparently to the canonical `ParserEngine` / `UnparserEngine` for normative `DFDLError` reporting.
- **Pass (TDML):** `4,606 passed / 81 XFailed / 0 failed` confirms zero regressions across all DFDL 1.0 test suites.
- **Pass (`dfdl-validator` Exactness):** `u64 > i64::MAX` constrained integers remain on `exec_ops` `i128` fallback; short inputs fall back coldly so `ProcessingFailure` still reports the exact first truncated field and bit offset.

### 3.4 `#![no_std]` & Bounds Safety (`dfdl-validator`, `dfdl-infoset`)
- **Pass:** All 12 core crates check cleanly with `--no-default-features` (`dfdl-types`, `dfdl-infoset`, `dfdl-io`, `dfdl-encodings`, `dfdl-kernel`, `dfdl-expression`, `dfdl-core`, `dfdl-hir`, `dfdl-sir`, `dfdl-parser`, `dfdl-unparser`, `dfdl-validator`).
- **Pass (`dfdl-validator/src/bytecode_vm.rs`):** `const OP_*` match patterns allow direct literal/jump-table lowering and `OP_HALT => return Ok(false)` removes the duplicate pre-match branch per instruction. All array/slice indexing uses checked `.get(...)` and saturating offset math.
- **Minor Observation:** `exec_single_bc_op` is `3,956 B` (mostly cold `OP_CHECK_FLOAT_RANGE`, `OP_CHECK_INT_REP_VALUES`, `OP_FALLBACK_OP` arms). Extracting cold rare opcodes behind `#[cold] #[inline(never)]` could shave another `2–4 ns` off `Portable Validator` (`28.2 ns` batched → potentially `< 25 ns`).

---

## 4. Remaining Risks / Follow-Up Candidates
1. **W2b Unparse Margin:** Currently `1.09×` Arena (`69.0 ns` vs. `74.8 ns`). Clean win, though less dramatic than W2b parse (`1.95×`) or W1 (`3.63–4.59×`). Option B (compact node layout) or loop unrolling can widen this if desired later.
2. **Portable Validator Cold Arms:** `exec_single_bc_op` (`3,956 B`) could shrink further by outlining cold ops (`OP_CHECK_FLOAT_RANGE`, `OP_FALLBACK_OP`).
3. **Uncommitted Working Tree:** Phase 3, Phase 4, Tier 1, and current JIT/Validator VM work remain uncommitted on `feature/Linear_Bytecode_IR` as instructed.
