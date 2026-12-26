# Multi-Domain Review — Wave 2 SIR Lowering Fixes (#1–#13)

- **Date:** 2026-12-24 11:26:50 (+01:00)
- **Branch:** `feature/Linear_Bytecode_IR` (working tree, uncommitted)
- **Scope:** All 13 Pass-2 SIR lowering fixes delivered in Waves 2A (#1, #2, #4, #7), 2B (#3, #5, #6, #8, #9, #10), and 2C (#11, #12, #13).

## 1. Summary of Changes

### Wave 2A — Zero-Risk Quick Wins
1. **#1 `BinaryFormatPlan::parsed_packed_sign_codes`:** Wired into the remaining 3 runtime sites (`parse_binary_packed_number` in `dfdl-parser/src/binary.rs`, `read_binary_prefix_length` in `dfdl-parser/src/element/checks/prefix.rs`, `emit_prefix_binary_payload` in `dfdl-unparser/src/framing/prefix_payload.rs`; the other 3 sites already consumed it).
2. **#2 `DecodedPadChar`:** Added `TextFormatPlan::decoded_pad_char_for_simple_type` and `decoded_pad_char_for_value` in `dfdl-sir/src/semantic/format.rs`; wired into `dfdl-unparser/src/element/text/{encoding_helpers,padding,sub_byte}.rs`, `dfdl-unparser/src/element/nil.rs`, and `dfdl-parser/src/element/occurrence/nil.rs`.
3. **#4 `CompiledBinaryEpoch`:** Added `CompiledBinaryEpoch { wall_ms, tz_offset_ms, tz_byte_offset, has_tz }` (`parse` + zero-copy `tz_slice`) on `CalendarPlan`, lowered in `dfdl-hir/src/lowering/calendar.rs`, wired into `dfdl-parser/src/calendar/binary.rs` and `dfdl-unparser/src/element/binary/calendar.rs`. Invalid epochs and named IANA zones stay `None` and defer to runtime.
4. **#7 `OutputNewLine`:** Added `OutputNewLine { Lf, CrLf, Cr, Nel, Ls }` (`as_str`, `try_from_raw`) and `ExtendedFramingPlan::static_output_new_line` (fits inside padding next to `bool`), lowered in `dfdl-hir/src/lowering/format.rs`, wired into `dfdl-sir/src/semantic/bytecode.rs::resolve_output_nl` and `dfdl-unparser/src/framing/delimiters.rs`.

### Wave 2B — Text, Calendar, Escape, Delimiter & Nil Caches
5. **#3 `CompiledTextBooleanReps` & #6 `static_zero_reps` / `static_zero_first_alt`:** Stored under a single boxed `TextFormatPlan::compiled_extras: Option<Box<CompiledTextExtras>>` (keeps `TextFormatPlan == 296 B <= 320 B`). `CompiledTextBooleanReps` carries its exact validation key `(ignore_case, requires_equal_length, length_units_chars, encoding)` so pooled plans remain sound across scopes. Wired into `dfdl-parser/src/text/parse_scalar.rs` and `dfdl-unparser/src/element/text/mod.rs`.
6. **#5 `CompiledStopValues`:** Added `StopTypedValue` (`Eq`-safe via float bit patterns), `CompiledStopToken`, and `CompiledStopValues` boxed on `ExtendedFramingPlan` (keeps `136 B <= 160 B`). Lowered via `extended_framing_plan_for_term` (preserving element `simple_type` and `positive_int`), wired into `dfdl-parser/src/element/mod.rs` (`stop_value_allows_es_for_term`, `stop_value_matches`), `occurrence/statements.rs`, `occurrence/simple.rs`, and `dfdl-unparser/src/groups/mod.rs`.
7. **#8 `CalendarPlan::{language_valid, binary_pattern_valid}`:** Pre-validated during HIR→SIR lowering; runtime skips redundant BCP-47 and binary-token/type validation when static, valid, and unoverridden (`dfdl-parser/src/calendar/binary.rs`, `dfdl-parser/src/text/parse_scalar.rs`, `dfdl-unparser/src/element/binary/calendar.rs`, `dfdl-unparser/src/element/text/mod.rs`).
8. **#9 `DecodedEscapeChars` / `StaticEscapeChar`:** Stored in `SemanticSchema::aux_pools` (aligned with `escape_schemes: Box<[CompiledEscapeScheme]>` so `SemanticSchema` remains exactly `600 B`), wired into `dfdl-parser/src/text/escape.rs`, `dfdl-unparser/src/framing/escapes.rs`, and `dfdl-unparser/src/lib.rs::check_escape_delim_conflict`.
9. **#10 `CompiledStaticDelimiter::parse_tokens` & `CompiledNilUnparse`:** Pre-tokenized static delimiter alternatives on `CompiledStaticDelimiter` and pre-decoded static nil unparse first-alt cache on `NilPlan`, wired into `dfdl-unparser/src/element/nil.rs`.

### Wave 2C — Structural Consolidation
10. **#11 `StaticSdeSlot` / `static_term_sdes` & `static_text_standard_distinct_ok`:** Sparse sorted `static_term_sdes` inside `SemanticAuxPools` (0 B added to `SemanticSchema` and `SemanticTerm`) preserves unreached-branch TDML SDE semantics while surfacing static binary length SDEs (Rules 1–3) in O(1). `static_text_standard_distinct_ok` lives inside `CompiledTextExtras` while preserving `TextFormatPlan` default elision (`None` for all-default properties). Wired into `dfdl-parser/src/binary.rs`, `dfdl-parser/src/text/parse_scalar.rs`, and `dfdl-unparser/src/element/text/mod.rs`.
11. **#12 Total expression lowering (`CompiledExprEntry::parse_error`):** Fixed `ast_analysis.rs` to also parse unbraced `discriminator`/`assert.test_expr` strings and record syntax errors into `CompiledExprEntry::parse_error` (including OVC and unterminated expressions). Wired into `asserts.rs`, `ivc.rs`, `choice.rs`, and `dfdl-unparser/src/lib.rs`.
12. **#13 Self-contained `LinearBytecodePlan` & shared `static_layout.rs`:**
    - Added `BytecodeLookAheadSpec` (on `BytecodeLookAheadTable::spec`), `BytecodeLoopExprSpec` (`loop_expr_specs`), and `simple_byte_sizes` on `LinearBytecodePlan`. Removed `semantic_term(choice_term_id)` lookups from `dfdl-parser/src/bytecode_vm.rs::dispatch_choice_lookahead` and `dfdl-jit/src/bytecode.rs::emit_general_parse_cfg`, and delegated `simple_term_byte_sizes` / `resolve_*_count_*qname_idx` in `dfdl-jit/src/bytecode.rs` to the precomputed side-tables.
    - Added `#![no_std]` `crates/dfdl-sir/src/semantic/static_layout.rs` (`apply_static_alignment`, `check_static_bit_order_change`, `static_explicit_or_implicit_bit_width`), shared by `dfdl-validator/src/plan.rs` and `dfdl-jit/src/layout.rs`.

## 2. Multi-Domain Review Findings

- **Rust & Safety:**
  - `#![forbid(unsafe_code)]` intact across all non-JIT crates; all 12 core crates compile cleanly with `--no-default-features`.
  - Zero `unwrap`/`expect`/`panic`/`unreachable!` in production code (`unreachable!` replaced in `asserts.rs`).
  - `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings` pass with **0 warnings**.
  - Noted follow-up (non-blocking): `dfdl-parser/src/delimiters/scanning.rs` can wire `CompiledStaticDelimiter::parse_tokens` into a `match_static_delimiter` / `peek_static_delimiter_bits_on` helper when callers carry `StaticDelimId` instead of raw `&str`.
- **DFDL 1.0 Conformance:**
  - All unreached-branch SDE semantics preserved (invalid static epochs, `outputNewLine`, boolean reps, calendar languages/patterns, binary length rules, and unparseable expressions defer SDE emission to execution time).
  - Official Apache Daffodil TDML suite (`--release`): **`4,606 passed (98.3%) / 81 XFailed (1.7%) / 0 failed (0.0%)`** in `8.89s`.
  - `differential_backend_parity` (`2/2`), `fast_path_differential_parity` (`22/22`), `semantic_engine_integration` (`5/5`) all pass.
- **Architecture & Memory Budgets (PR 1–PR 6):**
  - `SemanticSchema`: `600 B` (budget `<= 600 B`)
  - `SemanticTerm`: `400 B` (budget `<= 448 B`)
  - `FramingPlan`: `144 B` (budget `<= 144 B`)
  - `ExtendedFramingPlan`: `136 B` (budget `<= 160 B`)
  - `PhysicalCodecPlan`: `64 B` (budget `<= 64 B`)
  - `LoweredValidationConstraints`: `56 B` (budget `<= 64 B`)
  - `TextFormatPlan`: `296 B` (budget `<= 320 B`)
  - `FusedAlignedOp`: `16 B` (compile-time asserted), `AlignedScalarOp`: `4 B`.
- **Performance (Release Benchmarks, Apple M2):**
  - **W1 JIT parse (`64B`):** `40.7 ns` batched (`4.10×` over Arena `166.9 ns`) — down from `41.5 ns`.
  - **W1 JIT unparse (`64B`):** `44.1 ns` batched (`2.92×` over Arena `128.6 ns`).
  - **W2a JIT parse / unparse (`192B`):** `158.1 ns` / `159.7 ns` (`3.60×` / `2.73×` over Arena).
  - **W2b JIT parse / unparse (`256B`):** `76.0 ns` / `69.0 ns` (`1.92×` / `1.09×` over Arena).
  - **InfosetArena (W1–W5 steady state):** `0` allocs / `0` bytes.
  - **Portable Validator (`64B`):** `27.5 ns` batched (`36.3M o/s`, `2.22 GB/s`); `29 ns` mean per-op (`32.8×` vs Raw DFDL parse `952 ns`).
  - Zero regressions observed.

## 3. Verification Matrix

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | PASS |
| `cargo clippy --workspace --all-targets -- -D warnings` | PASS (0 warnings) |
| 12 core crates `--no-default-features` (`#![no_std]`) | 12/12 PASS |
| `dfdl-sir` unit tests | 20/20 PASS |
| `dfdl-hir` unit + integration tests | 110/110 + 43/43 PASS |
| `dfdl-validator` unit tests | 8/8 PASS |
| `dfdl-jit` unit + integration tests | 27/27 + 8/8 PASS (4 ignored) |
| `dfdl-parser` unit tests | 137/137 PASS |
| `dfdl-unparser` unit + integration tests | 64/64 + 2/2 PASS |
| `differential_backend_parity` / `fast_path_differential_parity` / `semantic_engine_integration` | 2/2, 22/22, 5/5 PASS |
| Official Apache Daffodil TDML (`--release`) | **4,606 passed / 81 XFailed / 0 failed** |
| `dfdl-benchmark` + `--qualify` (`--release`) | PASS (zero regressions) |
| `graft build` | 8,792 nodes, 15,691 edges, 528 cards |
