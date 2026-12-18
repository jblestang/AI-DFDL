# Code & Microarchitecture Review — Phase 1 Optimization (`InfosetPath`, `count_nodes_in_elem`, Binary Calendars)

- **Date**: `2026-12-18T07:33:25+01:00` (`20261218_073325`)
- **Scope**:
  - **Lot 1.1 (`count_nodes_in_elem`)**: `crates/dfdl-core/src/infoset/tree/builder.rs`
  - **Lot 1.2 (`StepTarget::QName` & `InfosetPath` reuse / skip)**: `crates/dfdl-core/src/types.rs`, `crates/dfdl-core/src/infoset/tree/{builder.rs, query.rs}`, `crates/dfdl-core/src/schema/ir/path_match.rs`, `crates/dfdl-core/src/expr/eval/{mod.rs, navigation.rs}`, `crates/dfdl-core/src/kernel/unparser/{mod.rs, framing.rs, suspensions.rs, element/mod.rs, element/binary.rs, groups/ordered.rs}`, `crates/dfdl-payload-generator/src/schema_walk.rs`
  - **Lot 1.3 (Dedicated Binary Calendar Types)**: `crates/dfdl-core/src/infoset/calendar.rs` (new), `crates/dfdl-core/src/infoset/{mod.rs, value.rs}`, `crates/dfdl-core/src/kernel/shared/{binary_scalar.rs, coercion.rs}`, `crates/dfdl-core/src/kernel/parser/{binary.rs, text/parse_scalar.rs}`, `crates/dfdl-core/src/kernel/unparser/{measure.rs, element/{binary.rs, nil.rs, text.rs, validation.rs}, groups/{mod.rs, ordered.rs}}`, `crates/dfdl-core/src/expr/eval/{helpers.rs, navigation.rs, operators.rs, functions/{dfdl.rs, xsd.rs, xpath/calendar.rs}}`, plus test/downstream call sites in `dfdl-core`, `dfdl-layers`, and `dfdl-tests`
  - **Bridge alignment (concurrent `dfdl-encodings` WIP)**: `crates/dfdl-core/src/expr/properties/resolution/framing.rs`, `crates/dfdl-core/src/expr/eval/value_length.rs`, `crates/dfdl-core/src/kernel/parser/binary.rs`, `crates/dfdl-core/src/expr/eval/tests/extended.rs`
- **Status**: All workspace Clippy lints (`-D warnings`), `no_std` host & ARM (`thumbv7m-none-eabi`), unit/integration suites, Apache Daffodil TDML corpus (**4,619 / 4,687 passed, 68 XFailed, 0 failed**), `--qualify`, FakeTDL standalone, and Apple M2 `xctrace` PMU traces pass with zero regressions.

---

## 1. Rust & `#![no_std]` Systems Review

1. **Zero layout inflation on hot value & IR types**:
   - `SemanticTerm == 400` bytes (unchanged, verified by `--qualify`).
   - `size_of::<BinaryDate>() == 8`, `size_of::<BinaryTime>() == 12`, `size_of::<BinaryDateTime>() == 16`, `CalendarTz == 2`, and `size_of::<DfdlValue>() <= 32` enforced via compile-time `const _: () = assert!(...)` in `calendar.rs` and `value.rs`.
2. **Panic-free & `#![no_std]` + `alloc` compliance**:
   - Zero `unsafe` code added; `IsoStackBuf` uses a 48-byte fixed stack buffer indexed via `.get(..)`/`.get_mut(..)` without panics or heap allocations.
   - Strict workspace Clippy denies (`unwrap_used`, `expect_used`, `panic`, `indexing_slicing`, `arithmetic_side_effects`, `needless_lifetimes`, `needless_borrows_for_generic_args`) pass across all targets (`-- -D warnings`).
   - Both `cargo check --no-default-features` and `--target thumbv7m-none-eabi --no-default-features` succeed cleanly across `dfdl-encodings`, `dfdl-core`, `dfdl-schema`, `dfdl-xml`, `dfdl-regex`, and `dfdl-layers`.
3. **O(1) `total_nodes` accounting (`Lot 1.1`)**:
   - Replaced redundant post-parse `InfosetDocument::count_nodes_in_elem(&elem)` O(N) traversal in `InfosetBuilder::end_element` with `debug_assert_eq!(self.doc.total_nodes, InfosetDocument::count_nodes_in_elem(&elem))`, verified across all 21 debug `infoset::` tests.
4. **Zero-alloc path matching & Clark precomputation (`Lot 1.2`)**:
   - Precomputing `clark_name: Option<String>` once inside `Arc<QNameInner>` allows `StepTarget::QName(QName)` to preserve exact `"{uri}local"` `raw_target()` compatibility without allocating transient `String`s per element.
   - `UnparserEngine` reuses an in-place `InfosetPath` scratch buffer (`try_fill_current_infoset_path`) and skips path construction when `!ast.needs_full_current_path()`.

---

## 2. DFDL 1.0 & XPath 2.0 Semantics Review

1. **Lossless Calendar Representation (`Lot 1.3`)**:
   - `CalendarDate`, `CalendarTime`, and `CalendarDateTime` separate common canonical values (`Binary(BinaryDate | BinaryTime | BinaryDateTime)`) from non-canonical spellings, out-of-range years (`> i32::MAX`), or `> 9` fractional second digits (`Raw(Box<str>)`).
   - Canonical round-trip check (`out.write_to(&mut buf) == s`) guarantees 100% lexical fidelity for `-00:00` vs `+00:00` vs `Z`, proleptic negative years (`-0001`, `0000`), and `24:00:00` midnight forms.
2. **XPath 2.0 Calendar Functions & Timezone Comparisons**:
   - `xpath/calendar.rs` dispatches directly on `Binary*` variants without heap `String` round-trips, including `24:00:00` rollover handling.
   - `eval_cmp` and `eval_eq` in `expr/eval/operators.rs` format into stack `IsoStackBuf`s when evaluating timezone-normalized UTC comparisons.
3. **No Silent Fallbacks**:
   - Fixed `framing.rs` to use `crate::encoding::parse_name_with_byte_order(raw, byte_order)` cleanly returning `DFDLErrorKind::SchemaDefinition` with the verbatim `"Supported encodings:"` diagnostic required by TDML `TestBitsCharsetDefinition`.

---

## 3. Benchmarks & Apple M2 Microarchitecture (`xctrace` PMU) Results

### 3.1 Latency & Heap Allocations (`dfdl-benchmark` Release)

| Benchmark / Workload | Baseline Mean | Phase 1 Mean | Delta | Baseline Allocs / Bytes | Phase 1 Allocs / Bytes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `--qualify` W1 Fixed Binary Parse (Fused) | `817 ns` | **`750 ns`** | **`-8.2%`** | `9` / `2 332 B` | **`7`** / **`2 316 B`** |
| `--qualify` W1 Fixed Binary Unparse (Mean / Fused) | `647 ns` / `452 ns` | **`457 ns`** / **`449 ns`** | `-29.4%` / `-0.7%` | `2` / `352 B` | `2` / `352 B` |
| `--qualify` W2a FakeTDL Parse (Mean / Fused) | `4.80 µs` / `4.12 µs` | **`3.74 µs`** / **`3.88 µs`** | **`-22.1%`** / **`-5.8%`** | `49` / `7 911 B` | **`35`** (`-28.6%`) / **`6 867 B`** (`-13.2%`) |
| `--qualify` W2a FakeTDL Unparse (Mean / Fused) | `2.85 µs` / `2.68 µs` | **`2.66 µs`** / `2.74 µs` | **`-6.7%`** / `+2.2%` | `29` / `4 558 B` | **`28`** / **`3 606 B`** (`-20.9%`) |
| `--qualify` W2b `uint32x64` Parse (Fused) | `1.10 µs` | **`975 ns`** | **`-11.4%`** | `2` / `6 528 B` | `2` / `6 528 B` |
| FakeTDL Standalone 64B Parse (`10k` iters) | `1.11 µs` | **`772 ns`** | **`-30.5%`** | — | — |
| FakeTDL Standalone 64B Unparse (`10k` iters) | `580 ns` | **`446 ns`** | **`-23.1%`** | — | — |
| FakeTDL Standalone 64B Roundtrip (`10k` iters) | `1.51 µs` | **`1.25 µs`** | **`-17.2%`** | — | — |
| FakeTDL Standalone 192B File Parse | `4.09 µs` | **`3.89 µs`** | **`-4.9%`** | — | — |
| FakeTDL Standalone 192B File Roundtrip | `7.19 µs` | **`7.03 µs`** | **`-2.2%`** | — | — |

### 3.2 Apple M2 PMU Hardware Counters (`xctrace`)

| Metric | `--qualify` Before | `--qualify` After | FakeTDL Before | FakeTDL After |
| :--- | :--- | :--- | :--- | :--- |
| Total Process Cycles | `3.17B` (`3,168,347,366`) | **`3.02B`** (`3,017,865,886`, `-4.75%`) | `734.5M` | **`700.0M`** (`-4.69%`) |
| Clean On-Core IPC | `5.382` | **`5.402`** | `4.943` | **`4.971`** |
| Useful Slots | `73.69%` | **`74.64%`** (`+0.95 pt`) | `66.50%` | **`67.82%`** (`+1.32 pt`) |
| Delivery Bottleneck (BW / Lat) | `15.01%` (`11.04%` / `4.31%`) | `15.45%` (`11.55%` / **`4.08%`**) | `20.23%` (`11.59%` / `8.18%`) | **`20.10%`** (`12.03%` / **`7.30%`**) |
| Processing Bottleneck | `7.30%` | **`6.96%`** (`-0.34 pt`) | `8.18%` | **`7.50%`** (`-0.68 pt`) |
| Discarded Bottleneck | `4.03%` | **`3.41%`** (`-15.4%` rel.) | `5.13%` | **`4.60%`** (`-10.3%` rel.) |
| Cond Branch Mispred MPKI (FakeTDL) | — | — | `0.260` | **`0.252`** |
| `encode_bcd_layout` L1D Load PMI | — | — | `4.7%` | **Eliminated from top hotspots** |
| `count_nodes_in_elem` L1D Load PMI | — | — | `1.0%` | **Eliminated (0 samples)** |
| Remaining Top L1D PMI (`p1_ftdl_l1d`) | — | — | `libsystem_malloc` `36.6%`L/`38.6%`S, `memmove` `22.2%`S | `libsystem_malloc` `40.0%`L/`38.1%`S, `memmove`/`memset` `24.7%`S, `Vec<PathStep>::clone` `9.7%`S |

### 3.3 Architectural Takeaway for Phase 2 (`InfosetArena`)
Phase 1 reduced FakeTDL 64B parse latency by **30.5%** (`1.11 µs -> 772 ns`), cut W2a parse allocations by **28.6%** (`49 -> 35`), trimmed `~5%` of hardware cycles across both suites, and pushed FakeTDL Delivery Latency down from `8.18%` to `7.30%`. The dominant remaining PMU bottleneck (~63–65% of FakeTDL L1D load/store misses) is **`libsystem_malloc` + `memmove`/`memset` + `Vec<PathStep>::clone`**, which Phase 2 (`InfosetArena` flat arena with index links and reusable backing buffers) directly targets.

---

## 4. Verification Matrix (Post Final Edit)

| Gate | Command | Result |
| :--- | :--- | :--- |
| Clippy workspace | `cargo clippy --workspace --all-targets -- -D warnings` | **Passed**, 0 warnings |
| Host `no_std` + `alloc` | `cargo check --no-default-features -p dfdl-encodings -p dfdl-core -p dfdl-schema -p dfdl-xml -p dfdl-regex -p dfdl-layers` | **Passed**, 0 warnings |
| ARM `no_std` + `alloc` | `cargo check --target thumbv7m-none-eabi --no-default-features -p dfdl-encodings -p dfdl-core -p dfdl-schema -p dfdl-xml -p dfdl-regex -p dfdl-layers` | **Passed**, 0 warnings |
| Debug `infoset::` (checks `debug_assert_eq!`) | `cargo test -p dfdl-core --lib -- infoset::` | **21 passed**, 0 failed |
| Release `dfdl-core` lib & integration tests | `cargo test --release -p dfdl-core --lib && cargo test --release -p dfdl-core --tests` | **563 lib passed**, all integration tests passed, 0 failed |
| Release workspace crates | `cargo test --release -p dfdl-encodings -p dfdl-schema -p dfdl-jit -p dfdl-benchmark -p dfdl-payload-generator -p dfdl-layers` | **Passed**, 0 failed |
| Release `dfdl-tests` (non-corpus) | `cargo test --release -p dfdl-tests -- --skip test_apache_daffodil_official_tdml_suite --skip test_dfdlschema_jpeg` | **190 passed**, 0 failed, 2 ignored |
| Official Apache Daffodil TDML corpus (`--release`) | `cargo test --release -p dfdl-tests tests::tdml_core::test_apache_daffodil_official_tdml_suite -- --exact --nocapture` | **4,619 passed (98.5%)**, 68 XFailed (1.5%), **0 failed** |
