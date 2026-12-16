# Root-Cause Performance Optimization & Multi-Domain Review (`20261216_134854`)

**Timestamp:** `2026-12-16T13:48:54+01:00`  
**Baseline Commit:** `90ece6bf01ec20ee21e79447758ffcf57ad0dd57` (`chore/remove-unused-crates`)  
**Scope:** End-to-end elimination of CPU and heap-allocation bottlenecks (#1–#7) identified from release profiling (`sample`) across `ParserEngine`, `UnparserEngine`, `SemanticSchema`, calendar codecs, `InfosetBuilder`, and fixed-binary sequence execution.

---

## 1. Implemented Optimizations (#1–#7)

1. **#1 — Lazy `active_variable_map` (17 heap allocs saved per parse/unparse on variable-free schemas):**
   - [lowering.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/lowering.rs): Added `has_runtime_variables: bool` (via `variable_map.variables.len() > 4`, `EffectFlags` variable/layer hooks, and recursive `expr_ast_references_variable` over `ExprAst` and `PathStep` predicates) + `SemanticSchema::has_runtime_variables()`.
   - [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs), [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs), [suspensions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/suspensions.rs), [length.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks/length.rs): Initialized `active_variable_map: None` in `new()`, materialized `fresh_copy()` lazily only when `has_runtime_variables()` in expression-context builders, and routed `get_variable_validated_*` length lookups through `variable_map_mut()` so shared schema `Cell<VariableState>` stays immutable across runs.
2. **#2 — Enable BCD `HHmmss`/`hhmmss` fast paths with `calendarLanguage="en"` & valid languages:**
   - [calendar/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/binary.rs): Fast-accepted `"en"` (`DFDLGeneralFormatBase` default) and validated custom tags once, removing the `calendar_language.is_none()` blocker and duplicate option reads in `parse_calendar_from_digits`.
   - [unparser/element/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs): Enabled the matching `HHmmss`/`hhmmss` fast path in `collect_binary_calendar_digits` even when `calendarLanguage` is set (fast-accepting `"en"`).
3. **#3 — Zero-allocation delimited text unparsing:**
   - [framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs) & [ordered.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups/ordered.rs): Added `resolve_output_new_line_cow` (`Cow<'static, str>`) and unified `write_delimiter_first_alt_with_mta` / `write_delimiter_text_bytes` so delimiters decode at most once and plain literals (`!contains('%')`) and `%NL;` stream directly via `writer.write_bytes` for UTF-8 and ASCII-compatible encodings (`Ascii`, `Iso8859_1`, `Cp1252`, `Iso8859_13`).
   - [emptiness.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups/emptiness.rs): Replaced per-sequence `Vec<bool>` pairs in `compute_subsequent_output_flags` with stack-inline `SubsequentOutputFlags::Inline(u64)` (`<= 64` members) and skipped `visited` pushes for scalar/leaf elements.
4. **#4 — Fast ASCII `bare_local_name` without `QNameRef::parse`:**
   - [query.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/query.rs) & [builder.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/builder.rs): Shared single-scan `bare_local_name` short-circuiting plain ASCII element names (`!contains([':', '{', ..=' ', >= 0x80])`) and eliminated duplicate `bare_local_name` calls inside `non_prefixed_step_matches`.
5. **#5 — O(1) early return in `SemanticSchema::term_origin_namespaces`:**
   - [lowering.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/lowering.rs#L1426-L1446): Restored immediate `entry.ns_env.as_deref().unwrap_or(...)` return when a `CompiledExprEntry` exists, eliminating fallback scans into `ResolvedProperties::binding_namespaces`.
6. **#6 — General dispatch & fused byte-aligned fixed-binary speedups:**
   - **6a (`DynamicPropOverrides` bypass):** Added `EffectFlags::HAS_SIMPLE_DYNAMIC_OVERRIDES` in [analysis.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/analysis.rs), `DynamicPropOverrides::is_empty()` in [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs), and skipped `resolve_simple_dynamic_overrides` / `core::mem::take` / drop in [checks/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks/mod.rs) for static elements (preserving text-boolean facet rep validation).
   - **6b (Zero-alloc 1-byte `lookAhead` choice dispatch):** Added stack `[u8; 3]` key formatting for `ChoiceParseDispatch::Direct` with `is_jit_single_byte_lookahead` in [choice.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/groups/choice.rs).
   - **6c (Aligned slice parse & `[u8; 256]` stack-buffer unparse):** Added shared aligned integer / boolean / 3-byte BCD `HHmmss`/`hhmmss` helpers in [binary_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/shared/binary_scalar.rs), `all_byte_aligned` on `FixedBinarySequencePlan` in [semantic/sequence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/sequence.rs), single-borrow `peek_bytes` + single `skip_bits` fast path with exact error/fallback resumption in [parser/groups/sequence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/groups/sequence.rs), and single-flush stack encoding in [ordered.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups/ordered.rs).
7. **#7 — Infoset allocation reduction & reusable `InfosetBuilder` API:**
   - [infoset/tree/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/mod.rs), [builder.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/builder.rs), [choice.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/groups/choice.rs), [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs): Lowered default `InfosetElement::try_add_child` reserve from `24` to `4`, reserved `1` child in `parse_choice_term` containers, pre-reserved `stack` capacity `4` on first `StartElement`, and added `InfosetBuilder::{stack_capacity, reset, take_document}` + `ParserEngine::parse_document_into` (delegated from `parse_document_with_diagnostics`).

---

## 2. Multi-Domain Review Remarks

- **DFDL 1.0 Specification & Error Parity:**
  - Verified zero regressions across all **4,619 passed / 68 upstream xfailed / 0 failed** Apache Daffodil TDML tests plus DFDLSchemas `mil-std-2045` (`33/33`), `PCAP` (`9/9`), and `JPEG` (`6/6` + `2/2`).
  - Differential check [w01_w07_differential.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/tests/w01_w07_differential.rs) (`w08_aligned_slice_be_le_bcd_lookahead_and_mid_error_position`) verified identical infosets, wire outputs, and exact mid-sequence bit position on invalid scalar failures between aligned slice fusion and `force_general=true`.
  - Delimiter `%ES;` handling in `write_delimiter_first_alt_with_mta` skips `align_for_delimiter` when the decoded token is empty; choice dispatch falls back cleanly on EOF/unaligned `lookAhead` so EOF diagnostics stay unchanged.
- **Rust / `#![no_std]` / `#![forbid(unsafe_code)]`:**
  - Zero `unsafe` code introduced; workspace clippy (`-D warnings`, `-D clippy::indexing-slicing`, `-D clippy::unwrap-used`, `-D clippy::arithmetic-side-effects`) exits `0` across all 9 crates and all targets.
  - `#![no_std]` + `alloc` compiles cleanly on host and `thumbv7m-none-eabi` across `dfdl-core`, `dfdl-schema`, `dfdl-xml`, `dfdl-regex`, and `dfdl-layers`.
- **Bounds & Concurrency / State Isolation:**
  - Slice/array conversions use checked `.get(...)` + `try_into` / `first_chunk_mut`; `FixedBinarySequencePlan` stack unparse bounds strictly to `<= 256` bytes.
  - Sequential runs sharing `&SemanticSchema` cannot pollute compile-time `VariableState` cells (`has_runtime_variables` + `variable_map_mut()` verified in `test_lazy_variable_map_zero_alloc_on_var_free_and_isolated_across_runs`).
- **Residual Non-Blocking Observations:**
  - `W3` CSV Unparse still invokes per-element general formatting/path checks across 20 elements (`69` allocs / `951 B`), dominated by integer/float formatting and `InfosetPath` bookkeeping rather than delimiters.
  - `Raw DFDLFile` (192B multi-message) still uses general sequence/choice dispatch around its inner track message; fusing sequences with inline `xs:choice` wrappers remains an orthogonal future opportunity.

---

## 3. Before (`90ece6b`) vs After Benchmark & Allocation Telemetry

### Controlled `--qualify` (`500` warmup, `5000` iters)

| Workload / Op | Before `[3/4]` Mean | After `[3/4]` Mean (Med) | Speedup | After `[4/4]` Fused Mean | Allocs / Bytes (Before → After) |
|---|---:|---:|---:|---:|---:|
| **Parse: W1 Fixed Binary (64B)** | 2.41 µs | **1.55 µs** (1.46 µs) | **1.55x** | **1.32 µs** | 40 / 4 105 B → **18 / 3 299 B** |
| **Unparse: W1 Fixed Binary (64B)** | 1.53 µs | **757 ns** (750 ns) | **2.02x** | **633 ns** | 29 / 1 200 B → **4 / 354 B** |
| Parse: W2a Multi-Msg (192B) | 9.61 µs | **8.54 µs** (8.25 µs) | **1.13x** | **7.14 µs** | 125 / 12 768 B → **95 / 11 904 B** |
| Unparse: W2a Multi-Msg (192B) | 6.24 µs | **4.76 µs** (4.62 µs) | **1.31x** | **4.59 µs** | 83 / 5 631 B → **47 / 4 675 B** |
| Parse: W2b uint32x64 (256B) | 1.69 µs | **1.35 µs** (1.29 µs) | **1.25x** | **1.31 µs** | 19 / 7 298 B → **2 / 6 528 B** |
| **Unparse: W2b uint32x64 (256B)** | 1.37 µs | **728 ns** (667 ns) | **1.88x** | **713 ns** | 20 / 1 378 B → **3 / 608 B** |
| Parse: W3 CSV (85B) | 7.15 µs | **7.07 µs** (6.50 µs) | 1.01x | **6.63 µs** | 52 / 4 045 B → **35 / 3 275 B** |
| **Unparse: W3 CSV (85B)** | 5.20 µs | **4.31 µs** (4.00 µs) | **1.21x** | **4.20 µs** | 130 / 1 909 B → **69 / 951 B** |
| Parse: W4 Dynamic Expr (34B) | 10.09 µs | **8.22 µs** (7.92 µs) | **1.23x** | **8.31 µs** | 176 / 13 872 B → **159 / 13 102 B** |
| Unparse: W4 Dynamic Expr (34B) | 8.07 µs | **6.37 µs** (6.17 µs) | **1.27x** | **6.42 µs** | 163 / 9 290 B → **146 / 8 520 B** |
| Parse: W5 Speculative Choice (16B) | 7.73 µs | **6.42 µs** (6.21 µs) | **1.20x** | **6.30 µs** | 92 / 20 126 B → **75 / 11 676 B** |
| Unparse: W5 Speculative Choice (16B) | 1.32 µs | **1.02 µs** (959 ns) | **1.29x** | **997 ns** | 22 / 1 170 B → **5 / 400 B** |
| Parse: W6 Forward OVC (45B) | 1.60 µs | **1.22 µs** (1.21 µs) | **1.31x** | **1.20 µs** | 35 / 2 769 B → **18 / 1 999 B** |
| Unparse: W6 Forward OVC (45B) | 2.86 µs | **2.46 µs** (2.33 µs) | **1.16x** | **2.38 µs** | 70 / 4 021 B → **51 / 3 249 B** |

### FakeTDL Release Benchmark (`BENCH_ITERS=10000`)

| Operation | Gate Q (`63bd8dc`) | Before (`90ece6b`) | After Mean (Med) | After Throughput | Speedup vs Before |
|---|---:|---:|---:|---:|---:|
| **Raw DFDL parse (64B Track)** | 5.15 µs | 2.46 µs | **1.35 µs** (1.25 µs) | **676 171 o/s** (`41.27 MB/s`) | **1.82x** |
| **Raw DFDL unparse (64B Track)** | 3.69 µs | 1.55 µs | **656 ns** (625 ns) | **1 454 916 o/s** (`88.80 MB/s`) | **2.36x** |
| **Raw DFDL roundtrip (64B Track)** | 8.69 µs | 4.03 µs | **2.03 µs** (1.88 µs) | **460 372 o/s** (`28.10 MB/s`) | **1.99x** |
| Raw DFDLFile parse (192B Multi) | 12.84 µs | 9.41 µs | **7.17 µs** (6.92 µs) | **133 190 o/s** (`24.39 MB/s`) | **1.31x** |
| Raw DFDLFile unparse (192B Multi) | 10.64 µs | 6.37 µs | **4.68 µs** (4.38 µs) | **212 233 o/s** (`38.86 MB/s`) | **1.36x** |
| Raw DFDLFile roundtrip (192B Multi) | 24.36 µs | 16.71 µs | **12.30 µs** (11.96 µs) | **79 055 o/s** (`14.48 MB/s`) | **1.36x** |

---

## 4. Verification Matrix

- `cargo clippy --workspace --all-targets -- -D warnings`: **exit 0 (0 warnings)**
- `cargo check -p dfdl-core -p dfdl-schema -p dfdl-xml -p dfdl-regex -p dfdl-layers --no-default-features`: **exit 0**
- `cargo check -p dfdl-core -p dfdl-schema -p dfdl-xml -p dfdl-regex -p dfdl-layers --no-default-features --target thumbv7m-none-eabi`: **exit 0**
- `cargo test --workspace --exclude dfdl-tests`: **all passed, 0 failed** (`dfdl-core`: 556 lib + 57 integration + 4 doc; `dfdl-schema`: 193 lib + 8 `w01_w07_differential`; `dfdl-benchmark`: 19; `dfdl-jit`: 23 lib + 3 integration; `dfdl-payload-generator`: 4 + 21; `dfdl-example`: 6 + 45; `dfdl-dump`: 11; `dfdl-layers`: 11; `dfdl-regex`: 19; `dfdl-xml`: 11)
- `cargo test --release -p dfdl-tests --lib -- --nocapture`: **194 passed, 0 failed, 2 ignored**; Apache Daffodil TDML conformance: **4,619 passed / 68 xfailed / 0 failed** (`188/190` suites executed); DFDLSchemas `mil-std-2045`: **33/33**, `PCAP`: **9/9**, `JPEG`: **6/6** & **2/2**
- `./target/release/dfdl-benchmark --qualify` & `BENCH_ITERS=10000 ./target/release/dfdl-benchmark`: **exit 0** (all validation checks PASS)
