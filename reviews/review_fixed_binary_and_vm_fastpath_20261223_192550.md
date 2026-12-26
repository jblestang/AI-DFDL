# Multi-Domain Review — Phase 3 Fixed-Binary & Bytecode VM Fast Paths

- **Date:** 2026-12-23 (`20261223_192550`)
- **Branch:** `feature/Linear_Bytecode_IR` (base commit `9f26f66`; no commit or push performed)
- **Scope:**
  - PoU-free fast bytecode VM split (`LinearBytecodePlan::has_pous`), outlined cold handlers (`ParseDelimitedScalar`, `EvalInputValueCalc`, `ParseDynLenString`, `CallGeneral`, `resolve_loop_expr_count`), 1-byte `peek_bytes(1)` `ChoiceLookAhead`, and `u32 == u32` `ChoiceSelect` dispatch (`BytecodeUnparseChoiceEntry::first_qname_idx`).
  - Compact `AlignedFixedOp` / `AlignedScalarOp` table on `FixedBinarySequencePlan` (including inline 3-byte `BcdTimeHms { hour12 }`), `ArenaChildBatch::push_simple_id_loc`, `ArenaChildBatch::extend_fixed_scalars`, `InfosetArena::nodes_slice`, hoisted fixed-array loops (`as_chunks` / `as_chunks_mut`), and tight `[0u8; 64]`/`[0u8; 256]` unparse staging buffers.

---

## 1. Rust / Memory Safety & `#![no_std]`

- **Pass — Layout budgets preserved:** `ArenaNode = 64 B` (`Copy`, `!needs_drop`), `ArenaValue = 24 B`, `SemanticTerm = 400 B`, `SemanticSchema = 600 B` (zero growth across all four types).
- **Pass — `#![forbid(unsafe_code)]` & `#![no_std]`:** All 11 `#![no_std]` crates pass `cargo check --no-default-features` cleanly.
- **Pass — Panic safety & lints:** `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings` pass with zero warnings (including `-D clippy::indexing-slicing`, `-D clippy::arithmetic-side-effects`, and `-D clippy::chunks_exact_to_as_chunks`).
- **Fixed during review:**
  - Used `as_chunks::<N>()` / `as_chunks_mut::<N>()` in `arena_parse_aligned_ops` / `arena_unparse_aligned_ops` to eliminate per-element `first_chunk` / `first_chunk_mut` fallbacks and satisfy clippy.
  - Removed unused `last_pushed_id` in `run_parse_bytecode_fast` while keeping it strictly in `run_parse_bytecode_pou`.
  - Fixed `verify_linear_bytecode` to check `first_qname_idx` only on `ChoiceSelect` (`BytecodeUnparseChoiceEntry`), not `ChoiceLookAhead`.
- **Unit test added:** `test_batch_loc_and_extend_fixed_scalars` in `crates/dfdl-infoset/src/arena.rs` verifying raw location spans, sibling chain linking, and `ImplementationLimit` rejection on batch overflow.

## 2. DFDL 1.0 Conformance

- **Pass — `BcdTimeHms { hour12 }` (§13.11.1 / §13.13):** Exact 3-byte `xs:time` specialization requires `simple_type == Time`, `byte_len == 3`, `slot_count == 3`, strict nibble offsets `[0, 2, 4]`, validates all 6 BCD nibbles `<= 9`, validates `minute <= 59` / `second <= 59`, maps `12 -> 00` on decode and `0 | 12 -> 12` on encode for `hh` (`Hour12`), and rejects `tz`, fractional seconds, and `24:00:00` cleanly. `ArenaValue::TimeRaw` falls back to `encode_bcd_layout_arena`.
- **Pass — `BoolU8` / `AsciiPlain` / `AsciiTrimRight`:** Preserves `trueRep`-wins-on-tie order, `encodingErrorPolicy="replace"` vs `"error"`, and right-trim/right-pad left-justification semantics.
- **Pass — `ChoiceSelect` `u32 == u32` fast path (§15):** Enabled strictly when `fast_names` holds (bound `Arc<[QName]>`) AND every branch in the choice is a simple/complex element with a pairwise distinct interned `first_qname_idx`. Any duplicate/group branch clears all `first_qname_idx` entries to `None` and delegates to `ChoicePlan::select_unparse_branch`.
- **Pass — Cursor parity on mid-sequence errors (`AUD-M04` / `AUD-17`):** `arena_parse_aligned_ops` returns `Err((consumed_bytes, err))` so `self.reader.skip_bits(consumed_bytes * 8)` synchronizes the cursor before returning.
- **Pass — Conformance verification:**
  - Official Apache Daffodil TDML suite (release): **4,687 total / 4,606 passed (98.3%) / 81 XFailed (1.7%) / 0 failed**.
  - JPEG suite (release): **JPEG 6/6, JPEG-main 2/2, 0 failed**.
  - Differential parity: `differential_backend_parity` **2/2**, `fast_path_differential_parity` **22/22**.

## 3. Compiler / VM Architecture

- **Strength:** Splitting `run_parse_bytecode_fast` from `run_parse_bytecode_pou` via `LinearBytecodePlan::has_pous` eliminated both the ~350 B stack `pous` array and the per-opcode closure wrapper on every non-speculative workload, while outlining cold handlers preserves L1 I-cache density.
- **Strength:** Lowering `FixedBinarySequencePlan::aligned_ops` once at compile time replaces nested `FixedBinaryScalarCodec` matching with a single flat `Copy` tag (`AlignedScalarOp`), hoists homogeneous array loops outside the codec match, and enables `Vec::extend` batch insertion with a single capacity check.
- **Note / Future work:**
  - W6 (forward `dfdl:outputValueCalc`) remains on the general engine (`15 / 56` allocs, `1.41 µs / 3.07 µs`).
  - Moving W1 (64B Track) substantially below `~200 ns` would require either bypassing per-leaf `ArenaNode` (64 B) linked-list materialization or JIT-compiling `FixedBinarySequencePlan` via `dfdl-jit` (Cranelift).

## 4. Performance Verification

All numbers measured in release mode (`dfdl-benchmark -- --qualify`, 500 warmup / 5,000 iters, and `dfdl-benchmark`, 10,000 iters):

### Type Footprint (`dfdl-benchmark --qualify`)

| Type | Size (bytes) |
| --- | ---: |
| `ArenaNode` | **64** (`Copy`, `!needs_drop`) |
| `ArenaValue` | **24** |
| `SemanticTerm` | **400** |
| `SemanticSchema` | **600** |

### Multi-Workload Arena Telemetry (`dfdl-benchmark --qualify`, 500 warmup / 5,000 iters)

| Workload / Op | Fused Mean | Phase 2 Arena | Phase 3 Arena | vs Phase 2 | Speedup vs Fused | Allocs / Bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Parse: W1 Fixed Binary (64B Track) | 851 ns | 270 ns | **236 ns** | **-12.6%** | **3.61×** | **0 / 0 B** |
| Unparse: W1 Fixed Binary (64B Track) | 404 ns | 232 ns | **202 ns** | **-12.9%** | **2.00×** | **0 / 0 B** |
| Parse: W2a Repeated Multi-Msg (192B) | 4.01 µs | 773 ns | **666 ns** | **-13.8%** | **6.02×** | **0 / 0 B** |
| Unparse: W2a Repeated Multi-Msg (192B) | 2.48 µs | 625 ns | **526 ns** | **-15.8%** | **4.72×** | **0 / 0 B** |
| Parse: W2b Repeated uint32x64 (256B) | 1.03 µs | 528 ns | **145 ns** | **-72.5% (3.64×)** | **7.09×** | **0 / 0 B** |
| Unparse: W2b Repeated uint32x64 (256B) | 574 ns | 471 ns | **212 ns** | **-55.0% (2.22×)** | **2.71×** | **0 / 0 B** |
| Parse: W3 Delimited Text CSV (85B) | 7.71 µs | 625 ns | **610 ns** | -2.4% | **12.63×** | **0 / 0 B** |
| Unparse: W3 Delimited Text CSV (85B) | 6.60 µs | 379 ns | 390 ns | +2.9% | **16.91×** | **0 / 0 B** |
| Parse: W4 Dynamic Expr Msg (34B) | 5.62 µs | 1.28 µs | 1.35 µs | +5.5% | **4.17×** | **0 / 0 B** |
| Unparse: W4 Dynamic Expr Msg (34B) | 11.35 µs | 1.31 µs | 1.33 µs | +1.5% | **8.53×** | **0 / 0 B** |
| Parse: W5 Speculative Choice (16B) | 5.71 µs | 776 ns | 802 ns | +3.4% | **7.11×** | **0 / 0 B** |
| Unparse: W5 Speculative Choice (16B) | 964 ns | 236 ns | **181 ns** | **-23.3%** | **5.33×** | **0 / 0 B** |
| Parse: W6 Forward OVC Unparse (45B) | 1.13 µs | 1.40 µs | 1.41 µs | +0.7% | 0.80× | 15 / 1,981 B |
| Unparse: W6 Forward OVC Unparse (45B) | 2.43 µs | 2.98 µs | 3.07 µs | +3.0% | 0.79× | 56 / 4,501 B |

### Phase 0 → Phase 1 → Phase 2 → Phase 3 Progression (`dfdl-benchmark`, 10,000 iters)

| Benchmark | Phase 0 | Phase 1 | Phase 2 | Phase 3 | vs Phase 0 | Raw DFDL | Speedup vs Raw |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| InfosetArena parse (64B Track) | 255 ns | 247 ns | 279 ns | **217 ns** | **-14.9%** | 1.14 µs | **5.2×** |
| InfosetArena unparse (64B Track) | 259 ns | 260 ns | 229 ns | **196 ns** | **-24.3%** | 528 ns | **2.7×** |
| InfosetArena roundtrip (64B Track) | 485 ns | 487 ns | 480 ns | **411 ns** | **-15.3%** | 1.46 µs | **3.5×** |
| InfosetArena File parse (192B Multi) | 737 ns | 662 ns | 720 ns | **666 ns** | **-9.6%** | 4.05 µs | **6.1×** |
| InfosetArena File unparse (192B Multi) | 669 ns | 662 ns | 625 ns | **531 ns** | **-20.6%** | 2.45 µs | **4.6×** |
| InfosetArena File roundtrip (192B Multi) | 1.40 µs | 1.33 µs | 1.35 µs | **1.20 µs** | **-14.3%** | 7.11 µs | **5.9×** |

## 5. Verification Summary

- `cargo fmt --all -- --check`: PASS
- `cargo clippy --workspace --all-targets -- -D warnings`: PASS
- `cargo check --no-default-features` (all 11 `#![no_std]` crates): PASS
- Unit tests (`dfdl-infoset` 108, `dfdl-sir` 20, `dfdl-hir` 67, `dfdl-parser` 137, `dfdl-unparser` 66): 398 passed, 0 failed
- Differential parity: `differential_backend_parity` 2/2, `fast_path_differential_parity` 22/22
- Non-TDML `dfdl-tests`: 205 lib passed (2 ignored), 22 integration binaries passed, 0 failed
- Official TDML (release): 4,606 passed / 81 XFailed / 0 failed
- JPEG suite (release): 6/6 + 2/2 passed, 0 failed
- `graft build`: updated (8,495 nodes, 15,733 edges)
