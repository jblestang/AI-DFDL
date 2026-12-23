# Multi-Domain Review — 64-byte `Copy` `ArenaNode` & Extended `LinearBytecodePlan` VM (W3/W4/W5)

- **Date:** 2026-12-23 (`20261223_175638`)
- **Branch:** `feature/Linear_Bytecode_IR` (no commit or push performed)
- **Scope:** Phase 1 (64-byte `Copy` drop-free `ArenaNode`, packed 24-bit `ArenaNameId`, schema-bound `Arc<[QName]>` pool) and Phase 2 (`LinearBytecodePlan` + `InfosetArena` VM extensions for W3 delimited text sequences, W4 dynamic expressions, and W5 speculative `xs:choice` PoU rollback).

---

## 1. Rust / Memory Safety & `#![no_std]`

- **Pass — Layout & drop guarantees:** Compile-time assertions enforce `size_of::<ArenaNode>() == 64` (1 cache line), `!core::mem::needs_drop::<ArenaNode>()`, `size_of::<ArenaValue>() <= 24`, `size_of::<ArenaElementState>() <= 24`, and `size_of::<SemanticSchema>() == 600` (measured by `dfdl-benchmark --qualify`).
- **Pass — `#![forbid(unsafe_code)]` & `#![no_std]`:** All 11 `#![no_std]` crates (`dfdl-types`, `dfdl-infoset`, `dfdl-io`, `dfdl-core`, `dfdl-sir`, `dfdl-hir`, `dfdl-expression`, `dfdl-kernel`, `dfdl-parser`, `dfdl-unparser`, `dfdl-schema`) pass `cargo check --no-default-features` cleanly.
- **Pass — Panic safety & lints:** `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings` pass with zero errors or warnings (including `-D clippy::arithmetic-side-effects`).
- **Fixed during review:**
  - `BytecodeCompiler::emit_parse_term` and `emit_unparse_term` previously had early `return`s that bypassed `self.visiting.pop()`. Refactored both to delegate to `emit_parse_term_body` / `emit_unparse_term_body` so `self.visiting` is always popped on exit (and removed redundant inner pops).
  - Removed an accidentally duplicated integer-only `simple_type` guard inside `BytecodeCompiler::classify_delim_scalar` (kept exclusively in `classify_ivc_scalar`), which had rejected `xs:string` columns in CSV sequences.
- **Note (low risk):** `ArenaNameId` packs a 24-bit index (`NAME_ID_MASK = 0x00FF_FFFF`, ~16.7M distinct names) with 8-bit element flags. `LinearBytecodePlan::qnames` uses `u16` indices (≤ 65,535 names), so bytecode-compiled schemas cannot overflow the 24-bit field.

## 2. DFDL 1.0 Conformance

- **Pass — Root `ContentBoundary::Delimited` (§12.3.2):** `BytecodeCompiler::bytecode_expected_bits` accepts `ContentBoundary::Delimited` strictly when `depth == 0 && term.framing.terminator.is_none()`, ensuring terminator-free root complex elements span their child model group without masking inner delimited elements.
- **Pass — Classifier soundness guards:**
  - `classify_delim_scalar` rejects non-zero `text_output_min_length`, non-delimited `TextNumber`, trimming/padding, escape schemes, nillables, statements, and non-uniform grouping separators.
  - `classify_ivc_scalar` restricts `simple_type` to scalar types supported by `coerce_dfdl_to_arena_scalar` (`Byte`..`UnsignedLong`, `Boolean`, `Float`, `Double`).
  - `classify_dyn_len_string` rejects non-zero `text_output_min_length` and `truncate_specified_length_string`.
  - Unparse of `occursCountKind="expression"` arrays (§16.1.4) consumes infoset occurrences rather than evaluating `occursCount`.
- **Pass — PoU rollback & fatal errors (§9.5):** Speculative `xs:choice` (`PushPoU` / `EvalDiscriminator` / `PopPoU` / `FailChoice`) restores `arena`, `reader`, `bit_limit`, `fsp`, `lsp`, `parent_id`, `last_pushed_id`, and `nesting_depth` only for `!err.is_fatal() && !pou.discriminated`. Fatal resource-limit errors (`ImplementationLimit`) are never swallowed.
- **Pass — Conformance verification:**
  - Official Apache Daffodil TDML suite (release): **4,687 total / 4,606 passed (98.3%) / 81 XFailed (1.7%) / 0 failed** (8.70 s).
  - JPEG suite (release): **JPEG 6/6, JPEG-main 2/2, 0 failed** (44.43 s).
  - Differential parity tests: `differential_backend_parity` **2/2**, `fast_path_differential_parity` **22/22** (including CSV with negative and `>= 1000` grouped ints + malformed delimiter errors, dynamic `inputValueCalc`/length/`occursCount`, and speculative 4-branch `xs:choice` with all-fail and fatal nesting-depth errors).

## 3. Compiler / VM Architecture

- **Strength:** Pure `LinearBytecodePlan` compilation now covers fixed binary, `lookAhead` choice, delimited infix text sequences (W3), dynamic expressions (`eval_expr_program_on_arena`, W4), and speculative `xs:choice` PoU rollback (W5) on a single `InfosetArena` VM before falling back to hybrid `CallGeneral`.
- **Strength:** `eval_binary_with_kind` is reused as the non-integer fallback for `BoundExprOp::SelfEqLiteral`, while fixed-width integers and integral `DfdlValue::Decimal` literals compare inline in `i128` with zero heap allocation or `BigInt`/string cloning.
- **Strength:** `DfdlValue::Decimal` integral parsing is handled consistently in `coerce_dfdl_to_arena_scalar` and `dfdl_value_to_len_usize`.
- **Follow-up (out of scope):** Workload **W6** (forward-dependent `dfdl:outputValueCalc="{ dfdl:contentLength(../body, 'bytes') }"`) remains on the general engine (`15` / `56` allocs, `1.40 µs` / `2.98 µs` in Arena mode) because cross-sibling unparse suspension replay is not yet lowered into `LinearBytecodePlan`.
- **Minor maintenance note:** `BytecodeCompiler` in `crates/dfdl-sir/src/semantic/bytecode.rs` has grown to ~2,200 lines; future Phase 3 work should consider splitting classifiers into a sibling submodule (no refactor performed now to keep changes surgical).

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

| Workload / Op | Fused Mean | Arena Mean | Speedup (vs Fused) | Arena Allocs | Arena Bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| Parse: W1 Fixed Binary (64B Track) | 821 ns | 270 ns | 3.04× | 0 | 0 |
| Unparse: W1 Fixed Binary (64B Track) | 398 ns | 232 ns | 1.72× | 0 | 0 |
| Parse: W2a Repeated Multi-Msg (192B) | 3.97 µs | 773 ns | 5.14× | 0 | 0 |
| Unparse: W2a Repeated Multi-Msg (192B) | 2.43 µs | 625 ns | 3.88× | 0 | 0 |
| Parse: W2b Repeated uint32x64 (256B) | 1.01 µs | 528 ns | 1.91× | 0 | 0 |
| Unparse: W2b Repeated uint32x64 (256B) | 568 ns | 471 ns | 1.21× | 0 | 0 |
| Parse: W3 Delimited Text CSV (85B) | 7.75 µs | 625 ns | **12.40×** | **0** | **0** |
| Unparse: W3 Delimited Text CSV (85B) | 6.59 µs | 379 ns | **17.38×** | **0** | **0** |
| Parse: W4 Dynamic Expr Msg (34B) | 5.59 µs | 1.28 µs | **4.35×** | **0** | **0** |
| Unparse: W4 Dynamic Expr Msg (34B) | 11.04 µs | 1.31 µs | **8.44×** | **0** | **0** |
| Parse: W5 Speculative Choice (16B) | 5.51 µs | 776 ns | **7.10×** | **0** | **0** |
| Unparse: W5 Speculative Choice (16B) | 980 ns | 236 ns | **4.15×** | **0** | **0** |
| Parse: W6 Forward OVC Unparse (45B) | 1.12 µs | 1.40 µs | 0.80× | 15 | 1,981 |
| Unparse: W6 Forward OVC Unparse (45B) | 2.42 µs | 2.98 µs | 0.81× | 56 | 4,501 |

### Phase 0 vs Phase 1 vs Phase 2 Progression (`dfdl-benchmark`, 10,000 iters)

| Benchmark | Phase 0 (Pre-Copy) | Phase 1 (64B `Copy` Arena) | Phase 2 (Extended Bytecode VM) | Raw DFDL Mean | Speedup (vs Raw) |
| --- | ---: | ---: | ---: | ---: | ---: |
| InfosetArena parse (64B Track) | 255 ns | 247 ns | 279 ns | 1.12 µs | 4.0× |
| InfosetArena unparse (64B Track) | 259 ns | 260 ns | **229 ns** | 525 ns | 2.3× |
| InfosetArena roundtrip (64B Track) | 485 ns | 487 ns | **480 ns** | 1.47 µs | 3.1× |
| InfosetArena File parse (192B Multi) | 737 ns | 662 ns | 720 ns | 4.15 µs | 5.8× |
| InfosetArena File unparse (192B Multi) | 669 ns | 662 ns | **625 ns** | 2.62 µs | 4.2× |
| InfosetArena File roundtrip (192B Multi) | 1.40 µs | 1.33 µs | **1.35 µs** | 7.04 µs | 5.2× |

## 5. Verification Summary

- `cargo fmt --all -- --check`: PASS
- `cargo clippy --workspace --all-targets -- -D warnings`: PASS
- `cargo check --no-default-features` (all 11 `#![no_std]` crates): PASS
- Unit tests (`dfdl-infoset` 108, `dfdl-expression` 66, `dfdl-sir` 20, `dfdl-hir` 2+3+29+9+23): 260 passed, 0 failed
- `dfdl-tests` differential parity: `differential_backend_parity` 2/2, `fast_path_differential_parity` 22/22
- `dfdl-tests` non-TDML: 205 lib passed (2 ignored), 22 integration binaries passed, 0 failed
- Official TDML (release): 4,606 passed / 81 XFailed / 0 failed (8.70 s)
- JPEG suite (release): 6/6 + 2/2 passed, 0 failed (44.43 s)
- `graft build`: updated (8,472 nodes, 15,619 edges)
