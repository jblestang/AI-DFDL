# Benchmark Fixes & W1 Performance Review

- **Timestamp:** `2026-12-22 21:19:13 +0100`
- **Branch / Base Commit:** `chore/remove-unused-crates` (on top of `b199663`, uncommitted)
- **Scope:** Fix both `dfdl-benchmark` regressions (`AUD-15` inline validator XSD + `InfosetArena` eligibility for FakeTDL `W1`/`W2a`), apply profiled W1 parse optimizations (`strip_hidden_in_place` guard + zero-realloc `InfosetElement::drop`), and re-measure both release benchmark modes.

---

## 1. Changes Implemented

1. **`crates/dfdl-benchmark/src/main.rs` (`AUD-15`):** Wrapped `<dfdl:format .../>` in `VALIDATOR_FAKETDL_TRACK_XSD` inside `<xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">...</xs:appinfo></xs:annotation>` to satisfy GFD.240 §6.2.
2. **`crates/dfdl-parser/src/lib.rs` (W1 profile win #1):** Guarded `builder.strip_hidden_in_place()` behind `if self.schema.capabilities().has_hidden_groups()`, eliminating the full-tree walk and `Vec` worklist reallocation on non-hidden schemas (~10% of W1 CPU).
3. **`crates/dfdl-infoset/src/tree/mod.rs` (W1 profile win #2):** Replaced `Vec<InfosetNode>` merging (`try_reserve` + `append`) in `Drop for InfosetElement` with an inline 8-slot `[Option<Vec<InfosetNode>>; 8]` stack of child vector headers spilling to `heap_stack: Vec<Vec<InfosetNode>>` (zero `realloc`/node copies on wide trees, stack-safe on arbitrarily deep trees, `#![no_std]`-compatible). Added `test_infoset_element_drop_wide_and_deep`.
   - *(Note: `parse_sequence_term` in `crates/dfdl-parser/src/groups/sequence.rs:802` already calls `builder.reserve_current_children(seq.members.len().min(64))`, so no duplicate change was needed.)*
4. **`crates/dfdl-kernel/src/shared/binary_scalar.rs`:** Added `encode_fixed_ascii_padded_with_policy` (delegating pure ASCII straight to `encode_fixed_ascii_padded`, and substituting non-ASCII Unicode scalars with `b'?'` when `replace_invalid == true`, matching `dfdl-encodings::ascii` and Apache Daffodil). Added `test_encode_fixed_ascii_padded_with_policy`.
5. **`crates/dfdl-hir/src/lowering/sequence.rs`:** Lowered `FixedAsciiString` with `TextPadKind::None && fill_byte_defined && text_trim_kind == TextTrimKind::None` to `(Some(props.fill_byte), TextJustification::Left)` (and returned `None` when `TextPadKind::None && text_trim_kind == TextTrimKind::PadChar` to avoid conflicting trim/fill justification).
6. **`crates/dfdl-unparser/src/arena.rs`:** Filled trailing unused bytes with `term.framing.fill_byte` under `TextPadKind::None`, updated `arena_value_fits_codec`, and wired `encode_fixed_ascii_padded_with_policy` into all 3 fixed-ASCII unparse sites.
7. **`crates/dfdl-sir/src/semantic/arena_eligibility.rs`:**
   - Updated `unprefixed_sibling_path_ok` to match `non_prefixed_step_matches` (`query.rs:347-366`): allow `NoNamespace` and `PreferDefaultNamespace` when siblings have `namespace == None && prefix == None` (enforced in `Sequence`), and allow `DefaultNamespace` only when no non-empty default `xmlns` is in scope.
   - Allowed `TextPadKind::None` when `term.framing.fill_byte_defined` (still rejecting `TextTrimKind::Head` and `TextPadKind::PadChar` with `TextJustification::None`).
   - Allowed `encodingErrorPolicy="replace"` on `TextString` (both parse and unparse now match general engine semantics: `U+FFFD` on parse, `b'?'` on unparse; `truncateSpecifiedLengthString="yes"` remains disallowed on unparse).
   - **Key root-cause fix:** Aligned BCD calendar timezone check (`c.time_zone.is_none()`) with `BcdNumericLayout::try_compile` (`crates/dfdl-sir/src/semantic/calendar.rs:165`), permitting `None`, `""`, or `"UTC"`. This was the exact blocker keeping FakeTDL `W1`/`W2a` (`sendTime`, `time`) off the direct zero-alloc arena path.
8. **`crates/dfdl-tests/tests/differential_backend_parity.rs`:** Updated `s_pad_none` parity test (now asserts arena eligibility + exact `b"hi      "` parity with general unparser), added default `xmlns="http://www.w3.org/2001/XMLSchema"` eligibility test, and added `encodingErrorPolicy="replace"` parse (`0xFF` → `U+FFFD`) and unparse (`"aé"` → `b"a?  "`) parity test.
9. **`crates/dfdl-core/src/encoding.rs`:** Import line-wrapping only from `cargo fmt --all`.

---

## 2. Before / After Benchmark Results (Release)

### `dfdl-benchmark` (Default FakeTDL, 1,000 warmup / 10,000 iters)

| Operation | Before (broken / fallback) | After | Speedup |
|---|---:|---:|---:|
| Status | FAILED (validator XSD SDE) | **PASS** | — |
| `Raw DFDL parse (64B Track)` | 3.51 µs *(Gate E)* | **1.11 µs** | **3.2× vs Gate E** |
| `Raw DFDL unparse (64B Track)` | 1.78 µs *(Gate E)* | **524 ns** | **3.4× vs Gate E** |
| `Raw DFDL roundtrip (64B Track)` | 4.60 µs *(Gate E)* | **1.49 µs** | **3.1× vs Gate E** |
| `Arena parse (64B Track)` | 1.41 µs *(0.8× Raw, fallback)* | **370 ns** (**2,546,095 o/s**) | **3.0× faster than Raw** |
| `Arena unparse (64B Track)` | 1.47 µs *(0.4× Raw, fallback)* | **262 ns** (**3,510,620 o/s**) | **2.0× faster than Raw** |
| `Arena roundtrip (64B Track)` | 2.88 µs *(0.5× Raw, fallback)* | **627 ns** (**1,540,852 o/s**) | **2.4× faster than Raw** |
| `Arena File parse (192B Multi)` | 5.19 µs *(0.8× Raw, fallback)* | **954 ns** (**1,023,659 o/s**) | **4.2× faster than Raw** |
| `Arena File unparse (192B Multi)` | 4.61 µs *(0.5× Raw, fallback)* | **733 ns** (**1,323,795 o/s**) | **3.4× faster than Raw** |
| `Arena File roundtrip (192B Multi)` | 10.08 µs *(0.7× Raw, fallback)* | **1.75 µs** (**564,884 o/s**) | **3.8× faster than Raw** |
| `Portable Validator (64B Track)` | 88 ns *(Gate E)* | **94 ns** (**8,625,954 o/s**) | **11.8× faster than Raw** |

### `dfdl-benchmark --qualify` (500 warmup / 5,000 iters)

| Workload / Op | Before | After | Change / Notes |
|---|---:|---:|---|
| Stage `[5/5]` Status | FAILED (W1 15/19 allocs) | **PASS** | **0 allocs / 0 B on W1, W2a, W2b** |
| `Parse: W1 Fixed Binary (64B Track)` (Stage 3) | 1.37 µs (587,875 o/s) | **1.14 µs** (737,576 o/s) | **−16.8%**, **+25.5% o/s** |
| `Parse: W1` Fused / Allocs (Stage 4) | 937 ns / 10 allocs | **815 ns / 7 allocs** | **−13.0%**, −3 allocs (Gen 20→17) |
| `Parse: W1` Arena / Allocs (Stage 5) | 15 allocs (5,036 B) | **361 ns / 0 allocs (0 B)** | **2.26× vs Fused** |
| `Unparse: W1` Arena / Allocs (Stage 5) | 19 allocs (4,840 B) | **259 ns / 0 allocs (0 B)** | **1.58× vs Fused** |
| `Parse: W2a` Arena / Allocs (Stage 5) | fallback | **986 ns / 0 allocs (0 B)** | **4.01× vs Fused** |
| `Unparse: W2a` Arena / Allocs (Stage 5) | fallback | **735 ns / 0 allocs (0 B)** | **3.24× vs Fused** |
| `Parse: W2b` Fused / Allocs (Stage 4) | 1.31 µs / 7 allocs | **1.09 µs / 2 allocs** | **−16.8%**, −5 allocs (**6.42× vs Gen**) |
| `Parse: W2b` Arena / Allocs (Stage 5) | — | **936 ns / 0 allocs (0 B)** | **1.16× vs Fused** |
| `Unparse: W2b` Arena / Allocs (Stage 5) | — | **562 ns / 0 allocs (0 B)** | **1.01× vs Fused** |

---

## 3. Domain Review Remarks

1. **Performance & Memory Safety:** Zero-allocation direct-arena execution is now active and differentially verified on W1, W2a, and W2b (`0 allocs / 0 B` steady-state), bringing FakeTDL 64B Track parsing down to **361 ns** (unparse **259 ns**). `InfosetElement::drop` no longer merges/reallocates child `Vec`s on wide trees while staying strictly iterative and stack-safe.
2. **DFDL 1.0 Conformance & Parity:** `encodingErrorPolicy="replace"` (`U+FFFD` parse, `b'?'` unparse) and `textPadKind="none"` (trailing `fillByte`) now match the general parser/unparser verbatim, backed by differential parity tests. `BcdNumericLayout::try_compile` and `arena_eligibility.rs` now share the exact `None | "" | "UTC"` contract.
3. **Rust / `#![no_std]` / Panic Safety:** Clean across all workspace lints (`unwrap_used`, `expect_used`, `panic`, `indexing_slicing`, `arithmetic_side_effects`), zero `clippy -D warnings`, zero `fmt` diffs.
4. **Follow-up (optional, untouched here):** JPEG roundtrip unparse still spends ~85% of its 45.5 s release time in `step_matches_elem` / `non_prefixed_step_matches` during deeply nested `outputValueCalc` `if/else` evaluation; a separate caching/index optimization on `InfosetDocument` sibling lookups would address that.

---

## 4. Verification Results

- `cargo fmt --all -- --check`: **PASS** (0 diffs)
- `cargo clippy --workspace --all-targets -- -D warnings`: **PASS** (0 warnings)
- `cargo check --no-default-features` (`dfdl-infoset`, `dfdl-sir`, `dfdl-hir`, `dfdl-parser`, `dfdl-unparser`, `dfdl-kernel`): **PASS**
- Unit & integration suites (`dfdl-infoset`, `dfdl-sir`, `dfdl-hir`, `dfdl-parser`, `dfdl-unparser`, `dfdl-kernel`, `dfdl-benchmark`, `wave3_regressions` 4/4, `w01_w07_differential` 9/9): **PASS**
- `differential_backend_parity`: **PASS** (2/2; `schemas=27`, `validator_eligible=12`, `jit_eligible=8`, `total_vectors=950`)
- Release official Daffodil TDML suite: **PASS** (**4,607 passed [98.3%] / 80 XFailed [1.7%] / 0 failed [0.0%]**, 8.72 s)
- `cargo run --release -p dfdl-benchmark`: **PASS**
- `cargo run --release -p dfdl-benchmark -- --qualify`: **PASS**
