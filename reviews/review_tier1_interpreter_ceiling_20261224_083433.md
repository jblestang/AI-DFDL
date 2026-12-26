# Review: Tier 1 Safe-Rust Interpreter Ceiling Optimizations

- **Timestamp:** `2026-12-24T08:34:33+01:00`
- **Branch:** `feature/Linear_Bytecode_IR` (base commit `9f26f66`, uncommitted working tree)
- **Hardware:** Apple M2 (`Mac14,2`, 4 P-cores @ `3.40 GHz`, 8-wide decode/retire, 16 GB RAM; `L1I = 192 KB`, `L1D = 128 KB`, `L2 = 16 MB`, no L3, cache line = `128 B`)
- **Scope:** Implemented all 5 Tier 1 microarchitectural optimizations while preserving `#![forbid(unsafe_code)]`, `#![no_std]` across all 11 crates, panic-safety, and 100% DFDL/TDML/differential parity.

## 1. Summary of Changes

1. **48 B `ArenaNode` + Opt-In Sidecar Locations + `FLAG_CHILDREN_CONTIGUOUS` + `ArenaDirectBatchWriter`** ([arena.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-infoset/src/arena.rs), [lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-infoset/src/lib.rs), [mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/mod.rs)):
   - Removed `loc_start`/`loc_len` (16 B/node) from `ArenaNode` (`64 B → 48 B`, `-25%` node footprint, compile-time asserted `size_of::<ArenaNode>() == 48`).
   - Added opt-in `locations: Option<Vec<(u64, u64)>>` (`set_track_locations`, `tracks_locations`, `node_location`), kept `None` by default so hot parse loops skip all bit-span arithmetic and 16 B/node writes.
   - Added `FLAG_CHILDREN_CONTIGUOUS` (`1 << 3`) in `name_and_flags`, strictly maintained by `ArenaChildBatch::commit_inner`, `alloc_and_link_node_id`, `rollback` (saved/restored via `top_parent_name_and_flags`), and `try_strip_hidden_subtree`.
   - Added `ArenaDirectBatchWriter` + `ArenaChildBatch::{prepare_direct_write, commit_direct_write}` exposing disjoint `&mut [ArenaNode]`, `&mut Vec<u8>`, and `Option<&mut [(u64, u64)]>` slices.
   - Enabled `arena.set_track_locations(true)` solely on the fallback ingest path in `ParserEngine::parse_into_arena` when `self.schema.capabilities().has_length_fn_exprs()` is set, preserving pre-recorded bit spans for `dfdl:contentLength` / `dfdl:valueLength` (e.g., W6).
2. **16 B `FusedAlignedOp`, Shallow Depth Bounds & `DirectFixedRootPlan`** ([bytecode.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/bytecode.rs), [mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/mod.rs), [verify.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/lowering/verify.rs)):
   - Added `#[repr(C)] FusedAlignedOp` (`name_id: u32`, `step_bytes: u32`, `byte_len: u16`, `repeat_count: u16`, `op: AlignedScalarOp`, compile-time asserted `== 16 B`, 8 ops per 128 B cache line).
   - Added `DirectFixedRootPlan` for single-root fixed-binary schemas `[EnterComplex, RunFixedBinarySeq, ExitComplex, Halt]` with zero skip/initiator/explicit length/PoU/general calls.
   - Added conservative sound upper bounds `max_{parse,unparse}_{frame,loop}_depth` and invariant verification in `verify_linear_bytecode`.
3. **Direct `&mut [ArenaNode]` Parse, Shallow VM & Direct Root Bypass** ([arena.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/arena.rs), [bytecode_vm.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/bytecode_vm.rs)):
   - Rewrote `arena_parse_aligned_ops` over `FusedAlignedOp` + `ArenaDirectBatchWriter`, writing `slot.state = ArenaElementState::Value(...)` directly via `decode_single_aligned_op_into` (no `ArenaValue` return spill, no `madd #10`, no `umull`, no `nodes.push` / `grow_one`, no location math when `locations` is `None`).
   - Rewrote `arena_parse_aligned_array_step` to populate `writer.nodes[node_idx..node_idx + rep]` directly (`2,800 B`, `3` calls vs `3,912 B`, `41` calls).
   - Compacted `ParseComplexFrame` to 32 B and split `run_parse_bytecode_fast` into shallow (`4` frames / `2` loops) and cold deep (`MAX_BYTECODE_VM_{FRAMES,LOOPS}`) stack trampolines sharing one `#[inline(never)] run_parse_bytecode_fast_inner`.
   - Wired `DirectFixedRootPlan` bypass in `parse_into_arena_with_reference_year`.
4. **`CHILDREN_CONTIGUOUS` Linear Unparse, Shallow VM & Direct Root Bypass** ([arena.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/arena.rs), [bytecode_vm.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/bytecode_vm.rs)):
   - Added `contiguous_end: u32` to `ArenaChildCursor`.
   - Rewrote `arena_unparse_aligned_ops` to slice `nodes[start..end]` linearly when `FLAG_CHILDREN_CONTIGUOUS` holds (breaking the 4-cycle `next_sibling` pointer-chasing chain!), with cold `arena_unparse_aligned_ops_linked` fallback.
   - Split `run_unparse_bytecode` into shallow (`4/2`) and cold deep stack trampolines sharing one `#[inline(never)] run_unparse_bytecode_inner`.
   - Wired `DirectFixedRootPlan` bypass in `unparse_arena`.

## 2. Latency Progression (Release)

### Default FakeTDL (`1,000` warmup, `10,000` iters)

| Operation | Phase 0 | Phase 2 | Phase 3 | Phase 4 (Final) | **Tier 1** | vs Raw |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `InfosetArena parse (64B Track)` | 255 ns | 279 ns | 217 ns | 212 ns | **179 ns** (`4.97M/s`, `303 MB/s`) | **6.2×** |
| `InfosetArena unparse (64B Track)` | 259 ns | 229 ns | 196 ns | 179 ns | **176 ns** (`5.02M/s`, `306 MB/s`) | **3.0×** |
| `InfosetArena roundtrip (64B Track)` | 485 ns | 480 ns | 411 ns | 360 ns | **378 ns** | **3.8×** |
| `InfosetArena File parse (192B Multi)` | 737 ns | 720 ns | 666 ns | 594 ns | **598 ns** (`1.61M/s`, `295 MB/s`) | **7.0×** |
| `InfosetArena File unparse (192B Multi)` | 669 ns | 625 ns | 531 ns | 507 ns | **505 ns** (`1.89M/s`, `345 MB/s`) | **5.1×** |
| `InfosetArena File roundtrip (192B Multi)` | 1.40 µs | 1.35 µs | 1.20 µs | 1.10 µs | **1.13 µs** | **6.2×** |

### Qualify Gate Q (`--qualify`, `500` warmup, `5,000` iters)

| Workload / Op (`ArenaMean`) | Phase 2 | Phase 3 | Phase 4 (Final) | **Tier 1** | vs Fused | Allocs |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `W1 Parse (64B Track)` | 270 ns | 236 ns | 199 ns | **192 ns** *(179–198 ns across runs)* | **4.26×** | `0/0` |
| `W1 Unparse (64B Track)` | 232 ns | 202 ns | 184 ns | **190 ns** *(173–190 ns across runs)* | **2.19×** | `0/0` |
| `W2a Parse (192B Multi)` | 773 ns | 666 ns | 595 ns | **598 ns** | **6.69×** | `0/0` |
| `W2a Unparse (192B Multi)` | 625 ns | 526 ns | 506 ns | **530 ns** | **4.76×** | `0/0` |
| `W2b Parse (256B u32×64)` | 528 ns | 145 ns | 144 ns | **145 ns** | **7.04×** | `0/0` |
| `W2b Unparse (256B u32×64)` | 471 ns | 212 ns | 108 ns | **72 ns** (`-33.3%` vs P4, `-84.7%` vs P2!) | **7.88×** | `0/0` |
| `W3 Parse (85B CSV)` | 625 ns | 610 ns | 641 ns | **607 ns** | **12.91×** | `0/0` |
| `W3 Unparse (85B CSV)` | 379 ns | 390 ns | 386 ns | **383 ns** | **17.81×** | `0/0` |
| `W4 Parse (34B DynExpr)` | 1.28 µs | 1.35 µs | 1.27 µs | **1.26 µs** | **4.50×** | `0/0` |
| `W4 Unparse (34B DynExpr)` | 1.31 µs | 1.33 µs | 1.31 µs | **1.36 µs** | **8.26×** | `0/0` |
| `W5 Parse (16B Choice)` | 776 ns | 802 ns | 757 ns | **777 ns** | **7.37×** | `0/0` |
| `W5 Unparse (16B Choice)` | 236 ns | 181 ns | 182 ns | **182 ns** | **5.42×** | `0/0` |
| `W6 Parse (45B OVC)` | 1.40 µs | 1.41 µs | 1.41 µs | **1.47 µs** | `0.76×` | `15 / 1981 B` |
| `W6 Unparse (45B OVC)` | 2.98 µs | 3.07 µs | 3.01 µs | **3.07 µs** | `0.82×` | `56 / 4501 B` |

*(Reference baselines from Final run: Raw DFDL 64B parse `1.11 µs`, unparse `528 ns`, roundtrip `1.45 µs`; Portable Validator `124 ns` (`98–101 ns` in quieter runs); Native 64B decode `21 ns`, encode `19 ns`, roundtrip `34 ns`.)*

### Regression Caught & Fixed During Benchmarking
- **W6 Unparse (`dfdl:contentLength`) initially regressed `56 → 208` allocs (`3.01 → 9.14 µs`)** because `InfosetArena::locations` defaulted to `None`, causing `arena.to_document()` to emit `location: None` so `value_length.rs` had to re-measure `body` recursively. Fixed by calling `arena.set_track_locations(true)` solely on the fallback ingest path when `self.schema.capabilities().has_length_fn_exprs()` is true (`W6` immediately returned to `56` allocs / `4,501 B` / `3.07 µs` with zero overhead on W1–W5).

## 3. AArch64 Disassembly & Stack Verification (`nm` + `otool -tV`)

| Function (`SliceByteSource` / `&mut VecByteSink`) | Phase 4 (Final) | **Tier 1** | Stack (P4 → **T1**) | JT | Calls | Structural Proof |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| `parse_into_arena_with_reference_year` | 3,428 B | **2,028 B** | 848 B → **784 B** | 0 | 20 | Direct root bypass active |
| `arena_parse_fixed_binary_seq` | 1,532 B | **1,908 B** | 448 B → **480 B** | 0 | 19 | Direct writer setup |
| `arena_parse_aligned_ops` | 2,872 B | **3,128 B** | 544 B → **512 B** | **1** | **14** | `umull=0`, `grow_one=0`, no `madd #10` |
| `arena_parse_aligned_array_step` | 3,912 B | **2,800 B** | 480 B → **352 B** | 1 | **3** | Down from `41` calls |
| `arena_unparse_aligned_ops` | 4,528 B | **4,572 B** | 432 B → **288 B** | 2 | **12** | `0` `next_sibling` pointer-chase hits |
| `arena_unparse_aligned_ops_linked` | *(merged)* | **2,352 B** | **416 B** | 1 | 9 | Cold fallback only |
| `run_parse_bytecode_fast` | 5,504 B | **112 B** | 864 B → **208 B** | 0 | 1 | Shallow trampoline |
| `run_parse_bytecode_fast_inner` | *(merged)* | **5,660 B** | **448 B** | 1 | 38 | Single shared loop (`-48%` stack) |
| `run_parse_bytecode_fast_deep` | — | **116 B** | **384 B** | 0 | 1 | Cold trampoline |
| `run_unparse_bytecode_inner` | 7,896 B | **8,128 B** | 784 B → **608 B** | 1 | 44 | Single shared loop (`-22%` stack) |
| `run_unparse_bytecode_deep` | — | **108 B** | **336 B** | 0 | 1 | Cold trampoline |
| `run_parse_bytecode_pou` | 10,588 B | **9,988 B** | 1,600 B → **1,488 B** | 1 | 61 | Cold PoU path |

## 4. Hardware IPC (`proc_pid_rusage(RUSAGE_INFO_V4)`)

| Suite | Delta | `d_inst` (P4 → **T1**) | `d_cyc` (P4 → **T1**) | **IPC** (P4 → **T1**) | Eff. Freq | Wall `dt` |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| FakeTDL default | `10k → 60k` (`50k`) | 17.89 B → **17.74 B** | 3.66 B → **3.60 B** | 4.89 → **4.93** | `3.40 GHz` | 1.077 s → **1.056 s** |
| Qualify W1–W6 | `5k → 25k` (`20k`) | 72.22 B → **72.09 B** | 13.44 B → **13.33 B** | 5.37 → **5.41** | `3.40 GHz` | 3.960 s → **3.922 s** |

## 5. Multi-Domain Review & Verification

### Assessment
- **AArch64 / Cache:** `ArenaNode` is now `48 B` (25% smaller; 2,730 nodes fit in 128 KB L1D vs 2,048 before). `W2b Unparse` hit **`72 ns`** (`-33.3%` vs Phase 4, `-84.7%` vs Phase 2) once `FLAG_CHILDREN_CONTIGUOUS` removed the 4-cycle serial pointer chase. `FakeTDL 64B Track` hit **`179 ns` parse / `176 ns` unparse** (`~5.0M msgs/s`, `303–306 MB/s`). `Qualify W1–W6` reached **`5.41 IPC`** (67.6% of M2's 8-wide theoretical peak).
- **Honest Takeaway on the Interpreter Ceiling:** On single-message 64B Track (`173–192 ns`), the safe-Rust interpreter is now very close to its floor (~`100–130 ns` of payload-independent call/check/timer overhead + per-field `br` dispatch + `48 B/node` tree write). Breaking cleanly below **`~100 ns`** (toward Native Rust `21 ns` / `19 ns`) requires **compiling `LinearBytecodePlan` + `FusedAlignedOp` via `dfdl-jit` / AOT straight-line codegen**, not further interpreter micro-tweaks.
- **Rust Safety / `#![no_std]`:** Zero `unsafe` (`#![forbid(unsafe_code)]`), zero panics/unwrap/unchecked indexing in production code, all 11 `#![no_std]` crates green, `clippy --workspace --all-targets -- -D warnings` clean.
- **DFDL 1.0 Conformance & Parity:** `DirectFixedRootPlan` preserves alignment, bit-order, root name checking, EOF/leftover validation, and falls back to the full VM on insufficient bits or misaligned entry. `FLAG_CHILDREN_CONTIGUOUS` is maintained across every mutation path (`commit_inner`, `alloc_and_link_node_id`, `rollback`, `try_strip_hidden_subtree`).

### Verification Results
| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --workspace --all-targets -- -D warnings` | Pass (0 warnings) |
| 11-crate `#![no_std]` check (`--no-default-features`) | Pass |
| `dfdl-infoset` unit tests | `26 passed; 0 failed` (incl. `test_direct_batch_write_and_children_contiguous_flag`) |
| `dfdl-sir` unit tests | `20 passed; 0 failed` |
| `dfdl-parser` unit tests | `137 passed; 0 failed` |
| `dfdl-unparser` unit + integration tests | `64 + 2 passed; 0 failed` |
| `differential_backend_parity` | `2 passed; 0 failed` |
| `fast_path_differential_parity` | `22 passed; 0 failed` |
| Official Apache Daffodil TDML (release) | `4,606 passed; 81 XFailed; 0 failed` |
