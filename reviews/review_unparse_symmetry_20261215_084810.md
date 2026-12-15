# Parse vs. Unparse Symmetry Engineering Review (`20261215_084810`)

**Scope:** Eliminating the 3.1× unparse-over-parse latency asymmetry in `dfdl-core` ([binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs), [expr_plan.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/expr_plan.rs), [lowering.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/lowering.rs), [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs), [iso.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/shared/calendar/iso.rs)).

---

## 1. Architecture, Semantic IR & Hot-Path Changes

- **Precompiled Calendar Pattern Reuse ([binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs#L1175-L1182)):**
  - In `collect_binary_calendar_digits`, when `props.compiled_calendar_pattern()` is present with `c.raw == p`, validation now calls `compiled.validate_binary_tokens(cal_st, rep_name)?` and `compiled.validate_for_type(cal_st)?` directly — mirroring [`parse_calendar_from_digits`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/binary.rs#L42-L67) and eliminating 4 runtime Pest PEG parses per 64B Track unparse (`validate_binary_calendar_pattern` fallback retained for programmatic `SchemaBuilder` schemas without a precompiled pattern).
- **Narrowed `needs_unparsed_start_bits` ([expr_plan.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/expr_plan.rs#L1470-L1780), [lowering.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/lowering.rs#L172-L194)):**
  - [`lower_expr_and_suspension_plans`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/expr_plan.rs#L1470) now returns `(Vec<TermExprPlan>, Vec<SuspensionPlan>, bool)` where the boolean `has_any_unparsed_expr` tracks any unparsed OVC, dynamic property, or `setVariable` dynamic expression.
  - [`SemanticSchema::lower_with_context`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/lowering.rs#L186-L192) now sets `needs_unparsed_start_bits = has_any_unparsed_expr || suspensions.iter().any(|sp| sp.uses_length_fn)`, replacing the pre-Gate-4 over-broad check (`analyses.iter().any(|a| a.can_suspend)` / `Prefixed` / `inputValueCalc`). Schemas such as `fakeTDL` whose only OVC is `fn:count(../item)` no longer format `InfosetPath` strings or populate `BTreeMap<String, usize>` twice per element.
- **Zero-Allocation `UnparserEngine::path_stack` Namespace Borrowing ([unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L84-L152), [emptiness.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups/emptiness.rs#L146-L150), [framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L1064-L1086)):**
  - Changed `path_stack` to `Vec<UnparsePathFrame<'a>>` (`(&'a str, Option<Cow<'a, str>>, Option<usize>)`) and added [`stack_ns_for`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L134-L147) to borrow the compiled schema term's namespace URI whenever `term.name.namespace == elem.name.namespace`.
- **Zero-Allocation Runtime Calendar Validators ([iso.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/shared/calendar/iso.rs#L35-L184), [calendar_props.pest](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/shared/calendar/calendar_props.pest)):**
  - Replaced Pest grammar invocations in [`validate_calendar_language_syntax`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/shared/calendar/iso.rs#L36-L59) and [`validate_calendar_time_zone`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/shared/calendar/iso.rs#L112-L184) with zero-allocation byte scanners sharing [`parse_tz_hm_spec_parts`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/shared/calendar/iso.rs#L62-L77) / [`parse_tz_hm_spec`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/shared/calendar/iso.rs#L81-L88) with [`parse_tz_offset_minutes`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/shared/calendar/iso.rs#L261).
  - Removed the now-unused `bcp47_lang` and `tz_property` rules from [calendar_props.pest](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/shared/calendar/calendar_props.pest), leaving only compile-time `xs_date_time` epoch validation in Pest.

---

## 2. DFDL 1.0 Specification & Conformance (§12.3, §13.11, §13.13, §18.5)

- **PEG-Equivalent Calendar Validation:** [`validate_calendar_time_zone`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/shared/calendar/iso.rs#L112-L184) preserves exact ordered-choice behavior (including rejecting out-of-range `Etc/GMT+15` and `GMT+99:99` without falling through to IANA lookup, while allowing `"GMT0"` via IANA fallback).
- **Sound `unparsed_start_bits` Guard:** `unparsed_start_bits` is only read by `dfdl:contentLength` / `dfdl:valueLength` in [`measure_dynamic_element_length`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/value_length.rs#L548); [`eval_ovc_for_path`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs#L1026) only tests `ctx.unparsed_start_bits.is_some()`, which `make_expr_context` continues to satisfy.
- **Apache Daffodil Official TDML Suite (`cargo test -p dfdl-tests --release --lib -- test_apache_daffodil_official_tdml_suite --nocapture`):**
  - **`4619 passed (98.5%)`**, **`68 xfailed (1.5%)`**, **`0 failed (0.0%)`** across `188` executed suites (`4687` total test cases) — zero regressions vs. Gate 4 baseline.

---

## 3. Embedded `no_std`, Memory Safety & Code Quality

- `#![no_std]` + `alloc`: `cargo check --no-default-features -p dfdl-core -p dfdl-schema -p dfdl-xml -p dfdl-regex -p dfdl-layers` → exit `0`, `0` warnings.
- `#![forbid(unsafe_code)]` preserved in `dfdl-core`.
- Workspace Clippy: `cargo clippy --workspace --all-targets -- -D warnings` → exit `0`, **0 warnings** (`unwrap_used`, `expect_used`, `panic`, `indexing_slicing`, `arithmetic_side_effects`, `type_complexity` all clean).

---

## 4. Benchmark Comparison (Release `BENCH_ITERS=5000`, `1000` warmup)

| Benchmark (`dfdl-benchmark`, Release) | Baseline (Pre-Fix) | After Fix (Run 1 → Run 2) | Delta vs. Baseline |
| --- | --- | --- | --- |
| Raw DFDL parse (64B Track) | `6.01 µs` mean (`5.92 µs` med; `7.05 µs` at 80k) | **`5.09 µs` mean** (`5.00 µs` med; run 1: `5.42 µs`) | **-15.3% faster** (vs `6.01 µs`) |
| Raw DFDL unparse (64B Track) | `19.07 µs` mean (`18.29 µs` med; `21.32 µs` at 80k) | **`4.20 µs` mean** (`4.17 µs` med; run 1: `4.40 µs`) | **-78.0% / 4.5× faster** |
| Raw DFDL roundtrip (64B Track) | `29.19 µs` mean (`24.92 µs` med at 80k) | **`10.52 µs` mean** (`9.96 µs` med) | **-64.0% / 2.8× faster** |
| Raw DFDLFile parse (192B Multi) | `17.81 µs` mean (`16.08 µs` med at 80k) | **`15.31 µs` mean** (`14.96 µs` med) | **-14.0% faster** |
| Raw DFDLFile unparse (192B Multi) | `52.31 µs` mean (`50.88 µs` med at 80k) | **`12.93 µs` mean** (`11.79 µs` med; run 1: `11.76 µs`) | **-75.3% / 4.0× faster** |
| Raw DFDLFile roundtrip (192B Multi) | `71.65 µs` mean (`68.79 µs` med at 80k) | **`28.29 µs` mean** (`27.92 µs` med) | **-60.5% / 2.5× faster** |

Unparse is now **17% faster than parse** on the 64B Track message (`4.20 µs` vs. `5.09 µs`), matching the direction of the native Rust codec (`21 ns` encode vs. `22 ns` decode).

---

## 5. Verification, Tests & Graft Index

- **Added / Updated Unit Tests:**
  - Updated [`test_semantic_lowering_bounds_presence_and_constant_fast_path_guards`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/tests.rs#L158-L291) and added [`test_needs_unparsed_start_bits_narrowed_to_length_fns`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/tests.rs#L294-L441).
  - Expanded [`validates_bcp47_and_timezones`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/shared/calendar/iso.rs#L350-L407).
  - Added [`test_unparse_binary_bcd_time_precompiled_and_fallback_patterns`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/tests/internal_scalars_and_validation.rs#L1607-L1695).
- **Test Runs:**
  - `cargo test -p dfdl-core --lib` → **`509 passed; 0 failed`**.
  - `cargo test -p dfdl-tests --release --lib -- test_apache_daffodil_official_tdml_suite --nocapture` → **`3 passed; 0 failed`** (`4619 passed`, `68 xfailed`, `0 failed`).
  - `cargo test --workspace` (skipping `test_dfdlschema_jpeg`, TDML suite already verified in release, and 3 pre-existing failures in the unrelated untracked WIP file [ogf_dfdl10_conformance.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tests/ogf_dfdl10_conformance.rs)) → all crates passed (`509` `dfdl-core`, `16` `dfdl-benchmark`, `187` `dfdl-tests`, `11` `dfdl-xml`, `4` doc-tests, plus all other workspace crates).
- **Graft Context Graph:** Refreshed via `graft build` (`6369 nodes`, `12238 edges`, `390 cards`).
