# Multi-Domain Review: Closing SIR Lowering Gaps (Gaps A–E)

**Timestamp:** `2026-12-24 10:48:00 +0100`
**Branch:** `feature/Linear_Bytecode_IR` (base HEAD `9f26f66`, uncommitted working tree)
**Domains Reviewed:** Rust & Memory Layout Safety · SIR/HIR Cleanliness · DFDL 1.0 Conformance · `#![no_std]` & Bounds Safety · Performance

---

## 1. Executive Summary

Closed the 5 highest-ROI missing SIR lowerings across `dfdl-sir`, `dfdl-hir`, `dfdl-parser`, `dfdl-unparser`, `dfdl-validator`, and `dfdl-jit`:

- **Gap A (`AlignedScalarOp::AsciiPadRight` / `AsciiTrimOnly`):** Eliminated opaque `AsciiGeneral` fallback for left/none-justified fixed ASCII strings with asymmetric trim/pad (including FakeTDL's `trim_pad_byte = None, pad_byte = Some(b'X')`), keeping `size_of::<AlignedScalarOp>() == 4` and `size_of::<FusedAlignedOp>() == 16`.
- **Gap B (Shared SIR `classify_aligned_simple_term` & `static_ascii_initiator_bytes`):** Moved standalone scalar classification (using pre-compiled `CalendarPlan::bcd_layout` slots instead of raw `pattern_raw` strings) and static ASCII initiator lookup (`CompiledStaticDelimiter::static_ascii_literal_bytes`) into `dfdl-sir`, deleting **~270 lines** of duplicated logic (`AsciiPadOverride`, `resolve_jit_fused_ops`, `SimpleSpec`, `classify_simple_term`) from `dfdl-jit/src/bytecode.rs`.
- **Gap C (`LoweredValidationConstraints::typed_facets`):** Pre-parsed numeric range facets (`LoweredNumericRange`, preserving `f32` precision for `xs:float`) and enumeration members (`LoweredFacetConst`) during HIR→SIR lowering behind a single `Option<Box<LoweredTypedFacets>>`, keeping `LoweredValidationConstraints` within its **≤ 64 B** PR 5 memory budget. `dfdl-validator` consumes `typed_facets` directly when `wire_st == logical_type`.
- **Gap D (Pre-tokenized static delimiters & `NilPlan`):** Added `CompiledStaticDelimiter::unparse_pieces` (`%#rXX;` without `%NL;`) and `NilPlan::static_nil_tokens`; wired both into `dfdl-unparser/src/framing/delimiters.rs` and `dfdl-parser/src/element/occurrence/nil.rs` (falling back cleanly to runtime parsing for dynamic `{ expr }` properties).
- **Gap E (`ExtendedFramingPlan::prefix_compiled_number_pattern` & `LoweredAssert::is_dot_pattern`):** Pre-compiled text prefix `textNumberPattern` (wired in `dfdl-parser/src/element/checks/prefix.rs`) and pre-classified `"."`/`"^."` pattern assertions (wired in `dfdl-parser/src/element/checks/asserts.rs`).

Also caught and fixed one subtle edge case via our new unit test `test_sir_lowering_gaps_a_to_e`: in `classify_aligned_simple_term`, `term.text_format(schema) == None` represents default `TextFormatPlan` (`justification = Left`, `text_pad_char = " "`), which previously caused a premature `None` return.

---

## 2. Verification Results

- `cargo fmt --all -- --check` — **PASS**
- `cargo clippy --workspace --all-targets -- -D warnings` — **PASS (0 warnings)**
- `#![no_std]` checks (`--no-default-features`) — **12/12 PASS** (`dfdl-types`, `dfdl-infoset`, `dfdl-io`, `dfdl-encodings`, `dfdl-kernel`, `dfdl-expression`, `dfdl-core`, `dfdl-hir`, `dfdl-sir`, `dfdl-parser`, `dfdl-unparser`, `dfdl-validator`)
- Unit & parity tests:
  - `dfdl-sir`: **20/20 passed**
  - `dfdl-hir`: **109/109 passed** + integration (`arena_eligibility_tests` 2/2, `capability_tests` 3/3, `expr_core_integration` 29/29, `expression_schema_integration` 9/9)
  - `dfdl-validator`: **8/8 passed**
  - `dfdl-jit`: **27/27 unit** + `test_dump_assembly` 1/1 + `test_faketdl_comparison` 2/2 + `test_linear_bytecode_jit` 5/5
  - `dfdl-parser`: **137/137 passed**
  - `dfdl-unparser`: **64/64 passed** + `expr_value_length_integration` 2/2
  - `dfdl-tests`: `differential_backend_parity` **2/2**, `fast_path_differential_parity` **22/22**
- Official Apache Daffodil TDML Suite (`--release`): **`4,606 passed (98.3%) / 81 XFailed (1.7%) / 0 failed (0.0%)`** (`188` suites, `2` known malformed skipped)

---

## 3. Release Benchmark Deltas (Apple M2)

| Workload / Op | Before (Post-Option A) | After (Gaps A–E) | Delta | Notes |
|---|---:|---:|---:|---|
| **`InfosetArena` unparse (64B Track, per-op)** | 178 ns | **150 ns** | **−15.7%** | `AsciiPadRight` eliminated cold `encode_single_aligned_op_cold` |
| **`InfosetArena` unparse (64B Track, `[5b]` 5k)** | 159.6 ns | **127.9 ns** | **−19.9%** | Inline right-pad loop |
| **`InfosetArena` unparse (64B Track, `[5/5]` 5k)** | 188 ns | **147 ns** | **−21.8%** | Zero allocations (`0 / 0 B`) |
| **`InfosetArena` roundtrip (64B Track, per-op)** | 358 ns | **330 ns** | **−7.8%** | `4.0×` faster than Raw DFDL (`1.30 µs`) |
| **`InfosetArena` File unparse (192B, per-op)** | 500 ns | **439 ns** | **−12.2%** | `5.8×` faster than Raw DFDL |
| **`InfosetArena` File unparse (192B, `[5b]` 5k)** | 482.9 ns | **414.9 ns** | **−14.1%** | Inline right-pad across all 3 msg types |
| **`InfosetArena` File roundtrip (192B, per-op)** | 1.12 µs | **1.05 µs** | **−6.3%** | `6.6×` faster than Raw DFDL |
| **`JitLinearCodec` parse (64B Track, `[5b]` 5k)** | 41.6 ns | **41.4 ns** | **−0.5%** | Same emitted code (`6,344 B / 7,440 B`) |
| **`JitLinearCodec` unparse (64B Track, `[5b]` 5k)** | 44.0 ns | **44.0 ns** | **0.0%** | Zero `semantic_term` reach-back |
| **`JitLinearCodec` W2b parse / unparse (`[5b]` 5k)** | 76.1 / 69.0 ns | **78.8 / 71.0 ns** | ~noise | Still `1.95×` / `1.09×` Arena (`624 B / 416 B`) |
| **Portable Validator (64B Track, per-op)** | 27 ns | **28 ns** | ~noise | `32.8×` faster than Raw DFDL (`19.8M o/s`) |

*(All struct sizes in Gate Q `[1/5]` stayed unchanged: `ResolvedProperties = 1016 B`, `SemanticSchema = 600 B`, `SemanticTerm = 400 B`, `ArenaValue = 24 B`, `ArenaNode = 56 B`, `AlignedScalarOp = 4 B`, `FusedAlignedOp = 16 B`, `LoweredValidationConstraints <= 64 B`.)*

---

## 4. Remaining Multi-Domain Notes
1. **Rust / Safety:** `#![forbid(unsafe_code)]` preserved across all 12 core crates; `unsafe` remains strictly confined to `dfdl-jit`. All hex/slice indexing in `dfdl-hir/src/lowering/validation.rs` uses checked `.get(...)` and `saturating_*` arithmetic.
2. **Deferred Lower-Priority SIR Items:**
   - Total compile-time expression lowering (removing the 10 rare fallback `parse_expr` sites in parser/unparser for unlowered dynamic properties/messages).
   - Shared SIR `StaticBitLayout` unifying `dfdl-jit/src/layout.rs` (`flatten_term`) and `dfdl-validator/src/plan.rs` (`lower_term`).
3. **Documentation:** Updated [BYTECODE_ISA.md](file:///Users/jean-baptiste/AI-DFDL/BYTECODE_ISA.md) (`AlignedScalarOp`: 27 variants; removed `resolve_jit_fused_ops` references).
