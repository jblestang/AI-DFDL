# Independent Technical Audit of AI-DFDL

**Audit Date:** 2026-12-22
**Target External Audit Window:** T+45 days (2027-02-05)
**Auditor Role:** Independent Software Architect, Rust Expert, DFDL 1.0 Standards Specialist
**Primary Normative Reference:** OGF GFD-R-P.240 (*Data Format Description Language (DFDL) v1.0 Specification*, including published updates in local `GFD.240.pdf`)
**Repository Root:** `/Users/jean-baptiste/AI-DFDL`
**Git Branch:** `chore/remove-unused-crates` (tracking `origin/chore/remove-unused-crates`; user prompt typo `"brnahc remove-unused-crates"` resolved to this branch)
**HEAD Commit SHA:** `af7a5dba7db54a1b9298641b097802d50af34972` (`refactor,fix(workspace): split dfdl-core crates and enforce DFDL 1.0 property conformance`)
**Working Tree Status:** **DIRTY** — `831 files changed, 92089 insertions(+), 198617 deletions(-)` (`880` entries in `git status --short`, including `144` untracked files across `crates/dfdl-sir`, `crates/dfdl-kernel`, `fuzz/`, `OPERATIONAL_LIMITS.md`, `reviews/review_*.md`). **This audit evaluated the actual workspace on disk, not a clean checkout of HEAD.**

---

## 1. Executive Summary and Audit Verdict

### 1.1 Verdict

> **Audit Verdict: `Not ready for audit.`**

AI-DFDL has a **sound, well-layered 6-tier Rust architecture** (16 `#![no_std]` + `alloc` core crates, 7 host/`std` crates, 0 production `panic!`/`todo!`/`unimplemented!`/`unreachable!`, 0 warnings under `clippy --workspace --all-targets`, clean `cargo fmt`, passing `cargo deny`/`cargo audit`/`cargo vet`, and **4,608/4,687 [98.3%]** official Apache Daffodil TDML tests passing in compatibility mode). **A rewrite is NOT recommended.**

However, the project **cannot pass an independent external technical audit today** because of three Critical blockers and nine High findings:

1. **Unreproducible baseline (`AUD-01`):** 831 modified/deleted tracked files and 144 untracked files on disk, stray root artifacts (`budgeted.pcap`, `count.pcap`, `full_suite.pcap`, `GFD.240.pdf`, `scratch/`), and missing standard repository root files (`README.md`, `LICENSE*`, `SECURITY.md`, `CHANGELOG.md`).
2. **Fast-path vs. general-engine semantic drift (`AUD-02`):** 15 source-confirmed divergences across `FixedBinarySequencePlan`, `DirectArenaParser`/`DirectArenaUnparser`, and `PortableValidator` where optimized/specialized execution paths silently skip `@fixed`, drop `leadingSkip`, ignore namespaces/`unqualifiedPathStepPolicy`, mishandle padding/UTF-8/MTA, or skip `bitOrder` SDEs.
3. **DoS/resource-limit bypasses & silent pattern truncation (`AUD-03`):** `max_attributes` excludes `xmlns:*` (O(N²) scan), regex lookbehind/backreferences do not debit `steps_remaining`, delimited length scanning allocates/reads 1 MiB byte-by-byte per occurrence (taking **88.69 s in `--release`** on just 2 JPEGs and hanging >180 s in debug) while silently truncating past 1 MiB, and `max_schema_bytes` is bypassed on `xs:include`/`xs:import`.

With disciplined execution, **all mandatory blockers and pre-audit High items are cleanly remediable within 45 days (~34–46 engineering days total; ~28–36 engineering days for audit-gate readiness)** without altering the core crate topology.

### 1.2 Dimension Scores vs. Measured Conformance

Subjective engineering assessments (0–10) are explicitly separated from measured test/conformance counts.

| Dimension | Score / 10 | Key Evaluation Criteria | Justification |
|---|---:|---|---|
| **Code Quality & Maintainability** | **6.8 / 10** | Clippy/fmt cleanliness, panic safety, `unsafe` discipline, function/CC size, duplication, doc accuracy | Exemplary panic safety (`0` prod `panic!`/`expect`/`unwrap`), `0` clippy warnings, `36.5%` doc ratio, and tightly contained `unsafe` (33 sites). Pulled down by 171 functions ≥200 LOC, 33 ≥500 LOC, 113 CC ≥50, ~1,250 LOC HIR/SIR property-lookup duplication, and drifting root documentation. |
| **Software Architecture & Design** | **7.2 / 10** | Crate DAG, `no_std` purity, IR boundaries, compilation/runtime separation, fast-path parity, extension isolation | Strong 6-layer DAG with zero cycles and clean `no_std` + `alloc` separation. Weakened by 4 independent execution backends lacking shared semantic contracts (`AUD-02`), HIR/SIR duplication (`AUD-21`), and global mutable `pest` call-limit state (`AUD-10`). |
| **DFDL 1.0 Conformance (Engineering)** | **7.3 / 10** | GFD.240 normative fidelity, mandatory props, SDE vs PE classification, escape/encoding/PoU/nil/round-trip | Broad coverage of DFDL 1.0 features and high official TDML compatibility. Reduced by `StrictDfdl10` and `disallow_extensions` gaps (`AUD-04`), escape/UTF-16/PUA round-trip defects (`AUD-05`), binary string & `endOfParent` defects (`AUD-06`), discriminated PoU rollback/classification bugs (`AUD-07`), and restriction/variable scoping defects (`AUD-08`). |
| **Testing & Verification Quality** | **7.4 / 10** | Multi-tier tests, TDML harness, XFAIL hygiene, negative/round-trip/fuzzing, CI integrity | Rich test investment (117.7k test LOC, 4,687 TDML, 156 fallback-conformance, 297 DFDLSchemas, 950 differential parity vectors, 6 fuzz targets). Weakened by CI `--skip` masking 2 smoke tests, debug-mode JPEG hang risk, overly permissive `error_match.rs` Tier 0a, missing coverage re-run evidence, and blind spots around fast-path edge cases (`AUD-12`). |
| **Production Readiness** | **5.4 / 10** | Reproducible repo/CI, DoS bounds, determinism, concurrency safety, supply-chain audit depth, ops docs | Dirty baseline (`AUD-01`), missing `README`/`LICENSE`/`SECURITY`, 82 `cargo vet` exemptions incl. untrusted-input parsers (`AUD-11`), non-deterministic `current_utc_year()` and global `pest::set_call_limit` (`AUD-10`), and multiple DoS/truncation gaps (`AUD-03`). |
| **Technical Documentation** | **6.0 / 10** | Accuracy vs. code, crate/API docs, operational limits, audit evidence currency | High inline doc ratio (`36.5%`) and useful architecture/spec docs, but concrete factual drift across `PANIC_SAFETY.md`, `ARCHITECTURE.md`, `CONFORMANCE.md`, `UPSTREAM_TDML_DEFECTS.md`, and `DEPENDENCY_AUDIT.md` (`AUD-12`), plus missing root `README.md`/`LICENSE`/`SECURITY.md`/`CHANGELOG.md`. |

**Measured Conformance Results (Executed 2026-12-22 — Objective Telemetry):**

| Suite | Executed Command / Mode | Result | Notes |
|---|---|---|---|
| Workspace tests (excl. full TDML & JPEG) | `cargo test --workspace -- --skip test_apache_daffodil_official_tdml_suite --skip test_dfdlschema_jpeg` | **1,361 passed, 0 failed, 9 ignored, 4 filtered** | 77 test binaries/doc-tests ok |
| Skipped TDML helper tests | `cargo test -p dfdl-tests --lib test_apache_daffodil_official_tdml_suite_ -- --nocapture` | **2 passed, 0 failed** | Masked in CI by substring `--skip` |
| DFDLSchemas (excl. JPEG) | `cargo test --release -p dfdl-tests --lib test_dfdlschema_ -- --skip test_dfdlschema_jpeg --nocapture` | **13 suites: 287 passed, 2 xfailed, 0 failed** (2 ignored suites) | `syslog_5424_example_02` xfailed in Syslog & Syslog-Solarwinds |
| DFDLSchemas JPEG | `cargo test --release -p dfdl-tests --lib tests::dfdl_schemas::test_dfdlschema_jpeg -- --exact --nocapture` | **1 passed (8/8 cases: JPEG 6/6, JPEG-main 2/2), 0 failed** | **88.69 s** in release (`AUD-03`) |
| Official Apache Daffodil TDML (default) | `cargo test --release -p dfdl-tests tests::tdml_core::test_apache_daffodil_official_tdml_suite -- --exact --nocapture` | **4,608 passed (98.3%), 79 XFailed (1.7%), 0 failed (0.0%)** | 190 files, 2 known malformed XML skipped, 11.08 s |
| Official Apache Daffodil TDML (`TDML_STRICT_PROPS=1`) | `TDML_STRICT_PROPS=1 cargo test --release -p dfdl-tests --lib tests::tdml_core::test_apache_daffodil_official_tdml_suite -- --exact --nocapture` | **4,515 passed (96.3%), 78 XFailed (1.7%), 94 failed (2.0%)** | Exit 101; legacy §10 props missing in upstream schemas |
| Fallback conformance | `cargo test -p dfdl-fallback-conformance -- --nocapture` | **156 passed, 0 failed, 0 xfailed** | 6 suites (paths, defaults, entities, length fns, req props) |
| Differential backend parity | `cargo test -p dfdl-tests --test differential_backend_parity -- --nocapture` | **1 passed** (`schemas=27, validator_eligible=12, jit_eligible=8, total_vectors=950`) | Narrower than fast-path defect surface (`AUD-02`) |
| `no_std` check (16 core crates) | `cargo check --no-default-features` | **PASS (0 errors)** | `thumbv7m-none-eabi` target not installed locally |
| Static/supply-chain gates | `clippy --all-targets`, `fmt --check`, `deny check`, `vet --locked`, `audit` | **All exit 0** | `cargo vet`: 29 fully audited, **82 exempted** (`AUD-11`); `cargo audit`: 1,683 advisories, 134 deps |

### 1.3 Finding Triage Summary

- **Mandatory Audit Blockers (Must Fix Before External Audit):** `AUD-01`, `AUD-02`, `AUD-03`, `AUD-04`, `AUD-05`
- **Should Resolve Before Audit (High Credibility / Correctness Impact):** `AUD-06`, `AUD-07`, `AUD-08`, `AUD-09`, `AUD-10`, `AUD-11`, `AUD-12`
- **Acceptable Documented Limitations (if explicitly recorded in `CONFORMANCE.md` / `OPERATIONAL_LIMITS.md`):** `AUD-19`, `AUD-20`, plus documented upstream Daffodil TDML XFAILs (79) and `thumbv7m-none-eabi` / `daffodil` CLI host tooling availability.
- **Post-Audit Improvements:** `AUD-13`–`AUD-18` (prioritize `AUD-13` & `AUD-16` if schedule allows), `AUD-21` (HIR/SIR consolidation), full `pest` replacement inside `dfdl-core`/`dfdl-sir`.

### 1.4 Scope, Methodology, and Constraints

- **Reviewed revision:** `chore/remove-unused-crates` at `af7a5dba7db54a1b9298641b097802d50af34972` **with the dirty working tree on disk**.
- **Toolchain:** `rustc 1.98.1 (48a229cea 2026-09-01)`, `cargo 1.98.1 (797e8a9bc 2026-08-05)`, `cargo-llvm-cov`, `cargo-deny`, `cargo-vet`, `cargo-audit` installed; `daffodil` CLI **not** installed; `thumbv7m-none-eabi` **not** installed.
- **Read-only audit guarantee:** Zero production code, tests, manifests, or Git state were modified.
- **Evidence classes used on every finding:** `Confirmed by executable reproduction`, `Confirmed by source-code analysis`, `Probable defect requiring further investigation`, `Architectural risk`, `Documented implementation limitation`.
- **Examples restricted to general-purpose formats** (CSV, integers, ASCII/UTF-16 strings, fixed binary headers, hexBinary, timestamps).

---

## 2. Project-Wide Code Quality Assessment

### 2.1 Measurement Methodology

- Metrics were computed across all 23 workspace crates (`cargo metadata`), excluding `target/`, `fuzz/` (reported separately), and unit/integration test files/modules where noted.
- **Prod LOC** counts non-blank, non-comment source lines outside `#[cfg(test)]`/test modules; **Doc LOC** counts `///`/`//!` and doc-comment lines (percentage = `Doc / (Prod + Doc)`).
- **Cyclomatic complexity (CC)** is estimated by counting branching keywords/operators (`if`, `else if`, `match` arms, `for`, `while`, `loop`, `&&`, `||`, `?`) per production function. Exact manual spot-checks were performed where automated brace heuristics could miscount (for example, `dfdl-parser/src/lib.rs::check_eof_leftover` was flagged by a regex script as 2,389 lines, verified manually to be **79 lines** at lines 333–420).

### 2.2 Per-Crate Quantitative Metrics (370 Prod Files, 151,143 Prod LOC, 86,848 Doc LOC [36.5%], 117,699 Test LOC, 3,847 Prod Fns)

| Crate | Tier / `no_std` | Prod LOC | Doc % | Max Fn LOC | Max CC | `unsafe` / Notable Allows |
|---|---|---:|---:|---:|---:|---|
| `dfdl-types` | Core (`no_std`) | 834 | 55.4% | 31 | 9 | 0 |
| `dfdl-io` | Core (`no_std`) | 2,435 | 45.5% | 128 | 30 | 0 |
| `dfdl-encodings` | Core (`no_std`) | 4,813 | 43.8% | 287 | 131 | 0 |
| `dfdl-xml` | Core (`no_std`) | 1,462 | 38.6% | 510 | 88 | 0 |
| `dfdl-regex` | Core (`no_std`) | 3,790 | 43.8% | 303 | 53 | 0 |
| `dfdl-infoset` | Core (`no_std`) | 3,835 | 41.6% | 201 | 91 | 0 |
| `dfdl-core` | Core (`no_std`) | 7,065 | 41.5% | 250 | 62 | 0; 2 `pest_derive` `missing_docs` allows |
| `dfdl-sir` | Core (`no_std`) | 13,040 | 41.2% | 786 | 181 | 0; 2 `pest_derive`, 1 `upper_case` allow |
| `dfdl-kernel` | Core (`no_std`) | 5,588 | 37.5% | 810 | 162 | 0 |
| `dfdl-expression` | Core (`no_std`) | 9,318 | 33.6% | 775 | 170 | 0 |
| `dfdl-hir` | Core (`no_std`) | 16,337 | 31.7% | 952 | 153 | 0; 1 `test-helpers`-gated `unwrap_used` |
| `dfdl-parser` | Core (`no_std`) | 24,057 | 32.9% | 851 | 181 | 0; 1 `non_snake_case` allow |
| `dfdl-unparser` | Core (`no_std`) | 19,019 | 33.7% | 1,127 | 174 | 0; 1 `dead_code` (`framing/escapes.rs:110`) |
| `dfdl-validator` | Core (`no_std`) | 1,922 | 34.0% | 364 | 57 | 0 |
| `dfdl-schema` | Core (`no_std`) | 17,262 | 33.3% | 857 | 153 | 0; 1 `large_enum_variant` allow |
| `dfdl-layers` | Core (`no_std`) | 2,180 | 44.1% | 249 | 35 | 0 |
| `dfdl-jit` | Host (`std`) | 4,451 | 36.3% | 836 | 110 | 24 `unsafe` (all sound/commented) |
| `dfdl-fallback-conformance` | Host (`std`, tests) | 0 | 100.0% | 0 | 0 | 0 (38 test LOC harness) |
| `dfdl-tests` | Host (`std`, tests) | 6,516 | 34.3% | 480 | 195 | 0; 1 `chunks_exact` allow |
| `dfdl-dump` | Host (`std`, CLI) | 533 | 40.6% | 147 | 35 | 0 |
| `dfdl-benchmark` | Host (`std`, bench) | 2,389 | 40.3% | 490 | 33 | 9 `unsafe` (`GlobalAlloc`) |
| `dfdl-example` | Host (`std`) | 1,280 | 43.1% | 151 | 32 | 0 |
| `dfdl-payload-generator` | Host (`std`) | 3,017 | 39.6% | 530 | 76 | 0 |

Workspace-wide totals: **171** production functions ≥200 LOC, **33** ≥500 LOC, **113** with CC ≥50.

### 2.3 Top 12 Complexity Hotspots

| Rank | Function | File & Line Span | LOC | Est. CC | Refactoring Risk / Impact |
|---:|---|---|---:|---:|---|
| 1 | `validate_unparse_value` | [`crates/dfdl-unparser/src/element/validation.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/element/validation.rs#L798-L1924) | 1,127 | 174 | High — mixes facet, range, nil, and repType checks |
| 2 | `lower_with_context` | [`crates/dfdl-hir/src/lowering/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/lowering/mod.rs#L114-L1065) | 952 | 124 | High — central HIR lowering hub |
| 3 | `parse_element_node` | [`crates/dfdl-schema/src/compiler/elements/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/elements/mod.rs#L279-L1135) | 857 | 153 | High — XML element decoding + annotations |
| 4 | `resolve_calendar_fields_to_iso` | [`crates/dfdl-parser/src/calendar/parse/pattern_resolve.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/calendar/parse/pattern_resolve.rs#L14-L864) | 851 | 181 | High — calendar resolution edge cases |
| 5 | `flatten_term` | [`crates/dfdl-jit/src/layout.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/layout.rs#L1269-L2104) | 836 | 110 | Medium — JIT eligibility & layout flattening |
| 6 | `resolve_element_ref_and_props` | [`crates/dfdl-schema/src/compiler/lower/element/type_resolution.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/type_resolution.rs#L345-L1180) | 836 | 124 | High — precedence bugs (`AUD-08`) live here |
| 7 | `format_text_number_with_compiled` | [`crates/dfdl-kernel/src/shared/numbers/format.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-kernel/src/shared/numbers/format.rs#L419-L1228) | 810 | 162 | Medium — numeric formatting state machine |
| 8 | `lookup_dfdl_property` | [`crates/dfdl-sir/src/semantic/property_lookup.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/property_lookup.rs#L366-L1151) | 786 | 181 | High — duplicated HIR/SIR mirror (`AUD-21`) |
| 9 | `eval` (XSD functions) | [`crates/dfdl-expression/src/functions/xsd.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-expression/src/functions/xsd.rs) | 775 | 164 | Medium — large dispatch match |
| 10 | `parse_choice_term` | [`crates/dfdl-parser/src/groups/choice.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/groups/choice.rs) | 734 | 120 | High — PoU & discriminator bugs (`AUD-07`) |
| 11 | `eval_expr_fn_call` | `crates/dfdl-expression/src/` | 671 | 170 | Medium — XPath function dispatch |
| 12 | `parse_unordered_sequence` | [`crates/dfdl-parser/src/element/unordered.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/element/unordered.rs) | 655 | 132 | High — PoU rollback & replay interaction |

### 2.4 Qualitative Code Quality Evaluation

- **Idiomatic Rust & Ownership/Lifetimes:** Generally strong. Core crates use arena/index handles rather than complex self-referential lifetimes, keeping borrow-checker friction low and `no_std` compatibility intact. `.clone()` appears **607 times** in production code—reasonable overall for 151k LOC, though hot paths in delimited length scanning allocate unnecessarily (`AUD-03`).
- **Type Safety & Domain Modelling:** Strong ID newtypes and typed enums exist across `dfdl-types`, `dfdl-hir`, and `dfdl-sir`, **except** where unlowered `Option` sentinels leak across IR boundaries (`RuntimeValue::Dynamic(Option<ExprId>)`, `LoweredVarStmt.slot: Option<VarSlot>`, `AUD-21`) and where fast paths bypass `dfdl-sir` semantic contracts (`AUD-02`).
- **Error Handling & Panic Risks:** **Outstanding discipline in first-party production code.** Zero `panic!`, `todo!`, `unimplemented!`, `unreachable!`, and zero production `expect()`. The only 2 `.unwrap()` calls sit behind `#[cfg(any(test, feature = "test-helpers"))]` in `crates/dfdl-hir/src/lib.rs:44-64`. All `unsafe` (33 sites) is confined to `dfdl-benchmark/src/main.rs` (`GlobalAlloc`, 9) and `dfdl-jit` (24, audited sound). **Gap:** this discipline does **not** extend to the 82 exempted third-party dependencies (`AUD-11`), and `dfdl-infoset/src/pua.rs` silently truncates on OOM (`AUD-17`).
- **Code Duplication & Complexity:** The single biggest maintainability hazard is the dual HIR/SIR `lookup_dfdl_property` mirror (~1,250 LOC, `AUD-21`), alongside the 4 separate backend interpretations of schema semantics (`AUD-02`) and the 171 functions ≥200 LOC.
- **Dependency Management & Workspace Hygiene:** All 23 crates share consistent metadata (`v0.1.0`, `edition = 2021`, `license = MIT OR Apache-2.0`, `publish = false`, `[lints] workspace = true`). `cargo deny` and `cargo audit` pass. However, `cargo vet` relies on 82 exemptions (`AUD-11`), and `pest` pulls global mutable atomic state into `no_std` parsing (`AUD-10`).
- **Public API Consistency & Dead Code:** Only 1 `dead_code` allow exists (`crates/dfdl-unparser/src/framing/escapes.rs:110`). However, `dfdl-unparser` and `dfdl-schema` expose internal modules publicly, and `dfdl-parser::parse_document_into` leaves hidden groups unstripped (`AUD-18`).
- **Comment Accuracy & Documentation Quality:** High inline comment coverage (`36.5%`). However, several root markdown docs contradict current code (`AUD-12`): `PANIC_SAFETY.md` counts 14 core crates instead of 16 and asserts an unqualified Zero-Panic Mandate; `CONFORMANCE.md` lists `ibm390Hex` as a gap even though `crates/dfdl-io/src/codec/ibm390.rs` is wired; `CONFORMANCE.md` mislabels `emptyElementParsePolicy` as `dfdlx:`; `DEPENDENCY_AUDIT.md` claims `cargo deny` is blocked when it passes; `UPSTREAM_TDML_DEFECTS.md` carries stale counts (87/77/66) and omits the `Syslog` xfail.

---

## 3. Software Architecture Assessment

### 3.1 Existing Architecture (6-Layer DAG + 4 Execution Backends)

```mermaid
flowchart TD
    subgraph L0["Layer 0: Foundations (no_std + alloc)"]
        TYPES["dfdl-types"]
        ENC["dfdl-encodings"]
        XML["dfdl-xml"]
        REGEX["dfdl-regex"]
    end

    subgraph L1["Layer 1: Data & IO (no_std + alloc)"]
        IO["dfdl-io (bitstream, ibm390)"]
        INFO["dfdl-infoset (arena, PUA)"]
        CORE["dfdl-core (expr AST/pest)"]
        LAYERS["dfdl-layers (base64, gzip, bmark, checkDigit)"]
    end

    subgraph L2["Layer 2: Semantic IR & Shared Kernel (no_std + alloc)"]
        SIR["dfdl-sir (semantic model, property_lookup DUP)"]
        KERNEL["dfdl-kernel (numbers, calendar, tz, delim)"]
        EXPR["dfdl-expression (XPath eval)"]
    end

    subgraph L3["Layer 3: Schema Compilation & HIR (no_std + alloc)"]
        SCHEMA["dfdl-schema (XML->AST, imports, strict checks)"]
        HIR["dfdl-hir (lowering, property_lookup DUP, Option sentinels)"]
    end

    subgraph L4["Layer 4: Execution Engines (no_std + alloc)"]
        PARSER["dfdl-parser (general + FixedBinary + Arena fast paths)"]
        UNPARSER["dfdl-unparser (general + DirectArena fast path)"]
        VALID["dfdl-validator (PortableValidator)"]
    end

    subgraph L5["Layer 5: Host / std Tooling & JIT"]
        JIT["dfdl-jit (x86_64/aarch64 unsafe codegen)"]
        DUMP["dfdl-dump (CLI)"]
        BENCH["dfdl-benchmark"]
        TESTS["dfdl-tests / dfdl-fallback-conformance"]
        GEN["dfdl-payload-generator / dfdl-example"]
    end

    TYPES --> IO & INFO & CORE & SIR
    ENC --> IO & KERNEL & PARSER & UNPARSER
    XML --> SCHEMA & INFO
    REGEX --> PARSER & UNPARSER
    IO --> PARSER & UNPARSER & LAYERS
    INFO --> PARSER & UNPARSER & EXPR
    CORE --> EXPR & SIR & HIR & SCHEMA
    SIR --> HIR & VALID
    KERNEL --> PARSER & UNPARSER & VALID
    EXPR --> PARSER & UNPARSER
    SCHEMA --> HIR
    HIR --> PARSER & UNPARSER & VALID & JIT
    PARSER & UNPARSER & VALID & JIT --> TESTS & BENCH & DUMP
```

### 3.2 Recommended Incremental Target Architecture

No rewrite is needed. The target preserves all 6 layers and fixes **contract ownership** so conformance fixes are local instead of duplicated across 4 engines:

```mermaid
flowchart TD
    SCHEMA["dfdl-schema\n(single ingress limit + extension gate\nfor root, include, import, dfdlx:*)"]
    SIR["dfdl-sir (Single Source of Truth)\n- Unified property lookup\n- Total lowered IR (no Option sentinels)\n- Explicit FastPathEligibility proof"]
    HIR["dfdl-hir\n(thin lowering / view over SIR\nor merged property resolver)"]
    KERNEL["dfdl-kernel\n(shared padding, MTA, utf16Width,\nescape state machine, TZ rules)"]
    CONTRACT["Shared Differential Contract Tests\n(general == FixedBinary == Arena == Validator == JIT\n+ error class + consumed bits)"]

    subgraph ENGINES["Execution Engines (consume proven IR + shared kernel)"]
        P_GEN["dfdl-parser (general)"]
        P_FAST["dfdl-parser (fast paths:\neligible iff proof holds)"]
        U_GEN["dfdl-unparser (general)"]
        U_FAST["dfdl-unparser (DirectArena:\nshared padding/MTA/UTF-8)"]
        VAL["dfdl-validator (PortableValidator)"]
        JIT["dfdl-jit"]
    end

    SCHEMA --> SIR --> HIR
    SIR --> CONTRACT
    HIR --> P_GEN & P_FAST & U_GEN & U_FAST & VAL & JIT
    KERNEL --> P_GEN & P_FAST & U_GEN & U_FAST & VAL
    P_GEN & P_FAST & U_GEN & U_FAST & VAL & JIT --> CONTRACT
```

### 3.3 Layer-by-Layer Architectural Assessment

| Layer | Responsibility Clarity | Invalid States Prevented? | Invariants Enforced? | Info Loss Between Stages? | Optimization Duplication? | Error Consistency |
|---|---|---|---|---|---|---|
| **L0 Foundations** (`types`, `encodings`, `xml`, `regex`) | High | Good | Partial (`dfdl-xml` decl/ns checks `AUD-15`; regex prefilter `AUD-09`) | Low | Low | Good (`pua.rs` OOM caveat) |
| **L1 Data & IO** (`io`, `infoset`, `core`, `layers`) | High | Good | Partial (`try_set_bit_order` wrong error kind `AUD-18`; `pua.rs` `AUD-17`) | Low | Low | Mostly good |
| **L2 Semantic IR & Kernel** (`sir`, `kernel`, `expression`) | Medium-High | Partial (mirrors HIR) | Partial (`tz.rs` clamp `AUD-09`; `escape.rs` `AUD-05`) | Low | **High** (mirrors HIR `AUD-21`) | Good |
| **L3 Schema & HIR** (`schema`, `hir`) | Medium | **Weak** (`Option` sentinels `AUD-21`) | Partial (`imports.rs` bypasses limits & ext gate `AUD-03`/`AUD-04`) | **Medium** (restriction/doc-default precedence `AUD-08`; `endOfParent` nesting `AUD-06`) | **High** (~1,250 LOC mirror `AUD-21`) | Medium (`prefix.rs` SDE vs PE `AUD-07`) |
| **L4 Execution Engines** (`parser`, `unparser`, `validator`) | Medium | Partial | **Weak on fast paths** (`AUD-02`) | Low | **Critical** (4 separate backends `AUD-02`) | Medium (PoU fatal rollback `AUD-07`; `complex.rs` prefix `AUD-19`) |
| **L5 Host / Tooling & JIT** (`jit`, `dump`, `tests`, `bench`) | High | Good | Partial (`jit` 64-bit bool `AUD-14`; `dump` unbounded read `AUD-03`) | Low | Medium (`jit` separate layout) | Good |

### 3.4 Key Architectural Observation: Locality of Fixes

- **Strong today:** Codec bugs, layer bugs, and bitstream bugs are well localized in `dfdl-encodings`, `dfdl-layers`, and `dfdl-io`.
- **Weak today:** Any DFDL 1.0 property, `@fixed`, `leadingSkip`, padding, MTA, `bitOrder`, or `dfdlx:repType` fix currently requires auditing **4–5 separate locations** (`dfdl-hir`, `dfdl-sir`, `dfdl-parser` general + `FixedBinary` + `Arena`, `dfdl-unparser` general + `DirectArena`, `dfdl-validator`, and `dfdl-jit`). Fixing `AUD-02` and `AUD-21` eliminates this multiplier.

---

## 4. DFDL 1.0 Conformance Traceability Matrix

Normative source: **OGF GFD-R-P.240** (local `GFD.240.pdf`).
Classes: **M** = Mandatory, **O** = Optional, **ID** = Implementation-defined, **Ext** = Proprietary extension (`dfdlx:*` / compatibility mode).

| Requirement | Class | Spec Section | Source Location | Test Evidence | Status | Finding ID |
|---|---|---|---|---|---|---|
| DFDL schema annotations & placement | M | §6, §7 | `crates/dfdl-schema/src/compiler/schema_doc/mod.rs:880-909`, `annotations/mod.rs:781-796` | TDML; unit tests | Partial | `AUD-08`, `AUD-15` |
| Property applicability, precedence & inheritance | M | §8, §9 | `crates/dfdl-schema/src/compiler/lower/element/type_resolution.rs:885-895,1058-1086`, `dfdl-sir/src/semantic/property_lookup.rs:366-1151` | TDML (4,608 pass); fallback (156 pass) | Partial | `AUD-08`, `AUD-21` |
| Mandatory properties & no processor defaults | M | §10 | `crates/dfdl-schema/src/compiler/lower/element/validation/required_props.rs:216-667` | `dfdl-fallback-conformance` 156/156; `TDML_STRICT_PROPS=1` 4,515/4,687 (94 legacy fail) | Partial | `AUD-04` |
| Schema definition errors (SDE) vs processing errors (PE) | M | §2.3 | `crates/dfdl-parser/src/element/checks/prefix.rs:1158-1165`, `dfdl-io/src/io/bitstream.rs:245,1359` | TDML; `error_match.rs` (Tier 0a too broad) | Partial | `AUD-07`, `AUD-12`, `AUD-18` |
| Data syntax grammar & framing | M | §9.2 | `crates/dfdl-parser/src/element/occurrence/complex.rs`, `dfdl-unparser/src/framing/delimiters.rs` | TDML; DFDLSchemas 295/297 | Partial | `AUD-02`, `AUD-06` |
| Points of uncertainty & discriminator semantics | M | §9.3, §9.5 | `crates/dfdl-parser/src/groups/choice.rs:722,757,795`, `element/mod.rs:1786`, `unordered.rs:629,724` | TDML | Partial | `AUD-07` |
| Assertions (`dfdl:assert`, pattern & test) | M | §7.3, §9.5 | `crates/dfdl-parser/src/element/checks/asserts.rs:350,365,427-429` | TDML | Partial | `AUD-03`, `AUD-05` |
| Ordered sequences | M | §14.1 | `crates/dfdl-parser/src/groups/sequence.rs:1679-1691,1850-1859`, `dfdl-unparser/src/groups/ordered/mod.rs:655` | TDML; differential parity | Partial | `AUD-02`, `AUD-16` |
| Unordered sequences | O | §14.2 | `crates/dfdl-parser/src/element/unordered.rs:629,724`, `dfdl-unparser/src/groups/unordered.rs` | TDML | Partial | `AUD-07`, `AUD-16` |
| Choices & dispatch keys | M | §15 | `crates/dfdl-parser/src/groups/choice.rs`, `dfdl-hir/src/lowering/choice.rs` | TDML | Pass (w/ PoU caveat) | `AUD-07` |
| Arrays & occurrence counting (`occursCountKind`) | M | §16 | `crates/dfdl-validator/src/plan.rs:941-1015`, `dfdl-unparser/src/arena.rs:1596-1616` | TDML; parity | Partial | `AUD-02` |
| Separator positions & suppression policies | M | §14.2 | `crates/dfdl-hir/src/properties/resolution/groups.rs:1728-1738`, `dfdl-parser/src/groups/sequence.rs` | TDML | Partial | `AUD-08` |
| Initiators & terminators (`initiatedContent`, `%WSP*;`) | M | §12.2 | `crates/dfdl-parser/src/element/occurrence/nil.rs:2002`, `dfdl-unparser/src/arena.rs:1033-1046,1333-1340,1798-1806` | TDML; DFDLSchemas | Partial | `AUD-02`, `AUD-13` |
| Nil, empty, absent & normal representations | M | §9.2.2, §13.15 | `dfdl-parser/src/element/occurrence/nil.rs:342,424`, `dfdl-unparser/src/element/nil.rs:329-339`, `dfdl-unparser/src/arena.rs:1744-1753` | TDML | Partial | `AUD-02`, `AUD-13` |
| `emptyElementParsePolicy` (`"treatAsAbsent"` / `"treatAsEmpty"`) | M | §12.2 | Verified against local `GFD.240.pdf` (pp. / lines 6178–6195) | TDML; `CONFORMANCE.md` mislabels as `dfdlx:` | Pass (doc defect) | `AUD-12` |
| Default and fixed values | M | §9.4.2 | `dfdl-parser/src/groups/sequence.rs:1679-1691`, `dfdl-validator/src/engine.rs:878,891` | TDML | Partial | `AUD-02`, `AUD-04` |
| Length kinds (`explicit`, `delimited`, `implicit`, `prefixed`, `endOfParent`) & units | M | §12.3 | `dfdl-hir/src/ir/validation.rs:592-651`, `dfdl-parser/src/element/checks/length.rs:251-254,443-548`, `prefix.rs:1158-1165` | TDML; JPEG 8/8 (88.69 s) | Partial | `AUD-03`, `AUD-06`, `AUD-07` |
| Alignment, bit order & byte order | M | §11.4, §12.1 | `dfdl-validator/src/capability.rs:1066`, `dfdl-io/src/io/bitstream.rs:245,1359` | TDML | Partial | `AUD-02`, `AUD-18` |
| Character encoding & `encodingErrorPolicy` | M | §11.1, §11.2 | `crates/dfdl-parser/src/binary.rs:1945-2037`, `dfdl-encodings/src/utf16.rs:212-389`, `utf8.rs:53-112`, `encoding_impl.rs:306-380` | TDML | Fail (High) | `AUD-05`, `AUD-06`, `AUD-20` |
| Escape schemes (`escapeCharacter`, `escapeBlock`, `generateEscapeBlock`) | M | §13.2 | `crates/dfdl-sir/src/common/escape.rs:394-622`, `dfdl-parser/src/text/escape.rs:2149-2161`, `read_payload.rs:605,645,1440-1490` | TDML | Fail (High) | `AUD-05` |
| Numeric representations (binary, text, packed/BCD, zoned, IBM390) | M/ID | §13.6–§13.8 | `dfdl-kernel/src/shared/numbers/format.rs`, `dfdl-parser/src/text/zoned.rs:285-299`, `dfdl-io/src/codec/ibm390.rs` | TDML; DFDLSchemas | Partial (`ibm390Hex` done; doc stale) | `AUD-12`, `AUD-14` |
| Binary boolean (`binaryBooleanTrueRep`/`FalseRep`, 1..=32 bits) | M | §13.10 | `crates/dfdl-jit/src/layout.rs:1668` | TDML; JIT | Partial | `AUD-14` |
| Calendar representations & time zone / DST | M | §13.11 | `dfdl-kernel/src/shared/calendar/tz.rs:236-240,343-345`, `dfdl-parser/src/calendar/binary.rs:640-648`, `implicit.rs:384`, `mod.rs:57-72` | TDML | Partial | `AUD-09`, `AUD-10`, `AUD-17` |
| Variables (`defineVariable`, `newVariableInstance`, `setVariable`) | M | §7.8, §7.9 | `dfdl-schema/src/compiler/lower/validation.rs:94-148,348,423-444`, `lower/mod.rs:424-507` | TDML | Partial | `AUD-08` |
| Expression evaluation & XPath 2.0 / DFDL functions | M | §23 | `dfdl-expression/src/functions/xsd.rs`, `dfdl-sir/src/semantic/arena_eligibility.rs:316-380,581-590` | TDML; parity | Partial | `AUD-02`, `AUD-04` |
| Hidden groups (`hiddenGroupRef`) | M | §14.5 | `crates/dfdl-parser/src/lib.rs:1220-1231`, `dfdl-unparser/src/groups/emptiness.rs:245-336` | TDML | Partial | `AUD-16`, `AUD-18` |
| Infoset semantics & XML PUA escaping | M | §4, §13.16 | `crates/dfdl-infoset/src/pua.rs:51-197`, `dfdl-sir/src/common/facets.rs:224` | TDML | Partial | `AUD-05`, `AUD-17` |
| Extensions (`dfdlx:*`, `repType`, layers) | Ext | §18 / ext | `dfdl-schema/src/compiler.rs:1285-1325`, `dfdl-layers/src/` | TDML; DFDLSchemas | Partial | `AUD-04`, `AUD-13`, `AUD-14` |

> **Normative Note on `emptyElementParsePolicy`:** Per local `GFD.240.pdf` (lines 6178–6195), the only normative GFD.240 values are `"treatAsAbsent"` and `"treatAsEmpty"`. `"treatAsMissing"` is an Apache Daffodil 3.x extension, **not** a GFD.240 rule. Furthermore, GFD.240 explicitly specifies that under `"treatAsAbsent"`, *"default values or empty strings are never added to the Infoset"*. Neither behavior is classified as a defect here.

---

## 5. Prioritized Findings Register

Findings sharing a root cause are grouped. Stylistic preferences are separated from defects.

### `AUD-01` — Dirty Working Tree, Stray Root Artifacts, and Missing Repository Governance Files
- **Severity:** Critical
- **Confidence / Verification:** Confirmed by executable reproduction (`git status`, `git diff --shortstat`, `ls -la`)
- **Affected Crates / Files:** Repository root; `831` tracked files modified/deleted (`92,089` ins, `198,617` del) and `144` untracked files (`880` `git status --short` entries). Stray: `budgeted.pcap` (6.5 MB), `count.pcap` (156 KB), `full_suite.pcap` (530 KB), `GFD.240.pdf` (2.9 MB), `scratch/`. Missing: `README.md`, `LICENSE*`, `SECURITY.md`, `CHANGELOG.md`.
- **DFDL Clauses:** N/A (audit reproducibility / release engineering)
- **Root Cause:** Active multi-phase refactoring (`dfdl-sir`, `dfdl-kernel`, `fuzz/`) accumulated uncommitted on `chore/remove-unused-crates`; binary/scratch artifacts were left in root.
- **Minimal Reproduction:** Run `git status --short | wc -l` (`880`) and `ls -la` at repo root.
- **Expected Behavior:** Clean, tagged, commit-pinned repository with standard OSS/audit governance docs (`README.md`, `LICENSE-MIT`, `LICENSE-APACHE`, `SECURITY.md`, `CHANGELOG.md`) and no stray binaries/scratch directories.
- **Actual Behavior:** External auditors cannot reproduce the audited state from Git SHA `af7a5dba7db54a1b9298641b097802d50af34972`.
- **Impact:** Automatic audit reproducibility blocker; licensing ambiguity at repo root despite `Cargo.toml` metadata; repository bloat.
- **Recommended Remediation:** Review and commit (or split into logical PRs) all intended working-tree changes; remove or `.gitignore` `*.pcap`, `GFD.240.pdf`, and `scratch/`; add root `README.md`, `LICENSE-MIT`, `LICENSE-APACHE`, `SECURITY.md`, and `CHANGELOG.md`; tag an audit-candidate commit.
- **Estimated Effort:** 1–2 engineering days.
- **Acceptance Criteria / Regression Tests:** `git status --porcelain` empty; CI green on the tagged commit SHA; all 4 governance files present and linked.

### `AUD-02` — Fast-Path and Specialized-Engine Semantic Divergences (15 Confirmed Mismatches)
- **Severity:** Critical
- **Confidence / Verification:** Confirmed by source-code analysis (15 distinct sub-cases across 4 engines)
- **Affected Crates / Files:** `dfdl-parser`, `dfdl-unparser`, `dfdl-validator`, `dfdl-sir` (exact lines below)
- **DFDL Clauses:** §9.2.2, §9.4.2, §11.4, §12.1, §12.2, §12.3, §13.2, §13.6, §16, §23
- **Root Cause:** Specialized execution paths (`FixedBinarySequencePlan`, `DirectArenaParser`, `DirectArenaUnparser`, `PortableValidator`) re-implement subsets of DFDL semantics instead of consuming proven semantic contracts from a single source of truth, and differential parity testing (`950` vectors across `27` schemas) does not exercise these edge cases.
- **Sub-Cases (exact `file:line`):**
  1. `FixedBinarySequencePlan` skips `@fixed` validation — `crates/dfdl-parser/src/groups/sequence.rs:1679-1691,1850-1859` vs `crates/dfdl-hir/src/lowering/sequence.rs:461`.
  2. Arena parser/unparser ignore namespaces and `unqualifiedPathStepPolicy` in `../<local>` and `fn:count(../<local>)` — `crates/dfdl-sir/src/semantic/arena_eligibility.rs:316-342,366-380,581-590`, `crates/dfdl-parser/src/arena.rs:214-245`, `crates/dfdl-unparser/src/arena.rs:445-458,1595-1607`.
  3. `DirectArenaUnparser` rejects short `TextPadKind::None` ASCII strings instead of `fillByte`-padding — `arena_eligibility.rs:703-721`, `crates/dfdl-unparser/src/arena.rs:406-410,1985-2013` vs `crates/dfdl-unparser/src/element/text/padding.rs:367-377`.
  4. `DirectArenaUnparser` ignores `textTrimKind="head"` padding placement and rejects `TextJustification::None` — `crates/dfdl-unparser/src/arena.rs:1985-2011`, `crates/dfdl-kernel/src/shared/binary_scalar.rs:648` vs `padding.rs:171`.
  5. `DirectArenaUnparser` writes raw non-ASCII UTF-8 bytes for >256 B `FixedAsciiString` — `crates/dfdl-unparser/src/arena.rs:2125-2136,2424-2427`.
  6. `DirectArenaUnparser` omits 8-bit MTA before static ASCII `initiator` on binary/complex elements — `crates/dfdl-unparser/src/arena.rs:1033-1046,1333-1340,1798-1806` vs `crates/dfdl-unparser/src/framing/delimiters.rs:820`.
  7. `DirectArenaUnparser` diverges on `ArenaElementState::Empty` (`xs:string`/`xs:hexBinary`), `max_hex_binary_length_in_bytes`, and narrow signed OVC `fn:count` bounds — `crates/dfdl-unparser/src/arena.rs:1596-1616,1744-1753,1933-1960,2563-2650`.
  8. `PortableValidator` omits GFD.240 §11.4 `bitOrder` byte-boundary SDE — `crates/dfdl-sir/src/semantic/capability.rs:1066`, `crates/dfdl-validator/src/plan.rs:834-1180`, `crates/dfdl-validator/src/engine.rs:757-1120`.
  9. `PortableValidator` drops `leadingSkip` for occurrences `1..count` in fixed simple arrays — `capability.rs:1045-1047`, `dfdl-validator/src/plan.rs:941-1015`.
  10. `PortableValidator` ignores `ContentBoundary::FixedBits` on explicit-length complex elements — `capability.rs:1073-1084`, `dfdl-validator/src/plan.rs:432-502,917-934`.
  11. `PortableValidator` checks `dfdlx:repType` `@fixed`/ranges against wire ints and drops logical `xs:enumeration` — `dfdl-validator/src/plan.rs:1330-1409`, `dfdl-validator/src/engine.rs:815-845`.
  12. `PortableValidator` misreads unaligned `HexBinary`/`AsciiString` via `abs_start / 8` and omits MTA — `capability.rs:1322-1359`, `dfdl-validator/src/engine.rs:975-977,1027-1029`.
  13. `PortableValidator` cannot accept sub-byte total wire length (`exact_wire_bits % 8 != 0`) with default config — `dfdl-validator/src/engine.rs:141,444,469-478`.
  14. `PortableValidator` `Float` `@fixed` uses `f64::EPSILON` tolerance and `enumeration` rejects `NaN` — `dfdl-validator/src/engine.rs:878,891`.
  15. `PortableValidator` accepts `BinaryStandardInt` with `explicit_bits > type_max_bits` and ignores `disallow_signed_integer_length_1bit` — `capability.rs:1196-1203`.
- **Minimal Reproduction:** Example (sub-case 1): fixed binary sequence of two `xs:unsignedInt` fields where field 1 has `fixed="42"`, input `[0x00,0x00,0x00,0x01,...]`. General engine flags validation error; `FixedBinarySequencePlan` accepts. Example (sub-case 9): fixed array of 3 `xs:unsignedByte` with `leadingSkip="1"`; input `[0xFF,0x01,0xFF,0x02,0xFF,0x03]` mis-decodes elements 2–3 in `PortableValidator`.
- **Expected Behavior:** Every eligible fast path and validator produces identical infoset, error class, and consumed bit position as the general parser/unparser — or disqualifies itself cleanly to the general path.
- **Actual Behavior:** Silent semantic divergence (wrong accept/reject, wrong bytes written, skipped SDE, or mis-aligned read) depending on whether optimization eligibility triggers.
- **Impact:** Severe correctness and audit risk: an optimization flag changes normative semantics without warning.
- **Recommended Remediation:** Tighten eligibility predicates immediately for all 15 cases (fail-closed to general path), fix the underlying logic in `DirectArenaUnparser` and `PortableValidator`, and expand `differential_backend_parity` to cover all 15 patterns (asserting identical infoset, error class, and consumed bits).
- **Estimated Effort:** 8–10 engineering days.
- **Acceptance Criteria / Regression Tests:** 15 new targeted parity tests failing before fix and passing across general, `FixedBinary`, `Arena`, and `PortableValidator` paths.

### `AUD-03` — DoS / Resource-Limit Bypasses, Algorithmic Blowup, and Silent Pattern Truncation
- **Severity:** Critical
- **Confidence / Verification:** Confirmed by source-code analysis and executable reproduction (JPEG release runtime = 88.69 s; debug hung >180 s)
- **Affected Crates / Files:** `dfdl-xml`, `dfdl-regex`, `dfdl-parser`, `dfdl-schema`, `dfdl-dump`
- **DFDL Clauses:** §2.3, §12.3.5, §7.3 (plus operational safety: limits must not silently alter semantics)
- **Root Cause & Exact Locations:**
  - `crates/dfdl-xml/src/reader.rs:1141,1461-1474`: `max_attributes` does not count `xmlns:*` bindings, allowing O(N²) duplicate-scan DoS.
  - `crates/dfdl-regex/src/vm.rs:1126-1166,1322-1357,1022-1047`: `collect_lookbehind_starts` (up to 65,536 chars/call) and `eval_backref` do not debit `steps_remaining`.
  - `crates/dfdl-parser/src/element/checks/length.rs:443-490,542-548`: allocates/reads up to 1 MiB byte-by-byte per occurrence (**88.69 s release on 2 JPEGs**); `match_opt == None` past 1 MiB silently returns `Ok(0)`; split UTF-8 at the 1 MiB boundary inserts `U+FFFD` causing silent early match truncation.
  - `crates/dfdl-parser/src/element/checks/asserts.rs:365,427-429`: `is_eof = slice.len() < 65536` triggers a false-positive `ImplementationLimit` on an exact 65,536-byte match; patterns longer than 65,536 bytes silently return `Ok(false)`.
  - `crates/dfdl-schema/src/compiler.rs:1273-1283` vs `crates/dfdl-schema/src/compiler/schema_doc/imports.rs:286,336`: `max_schema_bytes` is enforced only on the root file, not on `xs:include`/`xs:import` or cumulatively.
  - `crates/dfdl-dump/src/lib.rs:489`: unbounded `fs::read_to_string`/`fs::read` on CLI inputs.
- **Minimal Reproduction:** (a) XML element with 10,000 `xmlns:pN` attributes; (b) `lengthKind="pattern"` input >1 MiB with no match; (c) `test_dfdlschema_jpeg` in debug vs release (88.69 s release).
- **Expected Behavior:** Hard limits fire deterministically with `ImplementationLimit` (never silent `Ok(0)` or `Ok(false)`); lookbehind/backrefs debit step budgets; `lengthKind="pattern"` scans incrementally without per-occurrence 1 MiB byte-by-byte allocation; `max_schema_bytes` tracks cumulative bytes across includes/imports.
- **Actual Behavior:** O(N²) CPU, bypassed step/byte limits, 88.69 s release latency on 2 JPEG files, and silent semantic truncation past fixed buffers.
- **Impact:** Denial-of-service exposure on untrusted schemas/inputs and silent semantic corruption when hitting limits.
- **Recommended Remediation:** Count `xmlns:*` against `max_attributes`; debit `steps_remaining` inside lookbehind/backref loops; switch `length.rs` to reusable growing/windowed buffer returning `ImplementationLimit` on cap and handling UTF-8 chunk boundaries; fix `asserts.rs` exact-EOF probe (`65537`-byte probe); enforce cumulative `max_schema_bytes` in `imports.rs`; add bounded reads in `dfdl-dump`.
- **Estimated Effort:** 5–7 engineering days.
- **Acceptance Criteria / Regression Tests:** Targeted limit tests for XML `xmlns:*`, regex lookbehind/backref timeout, 1 MiB+1 pattern non-match returning `ImplementationLimit`, split UTF-8 boundary test, exact 65,536 B assert test, cumulative `xs:include` limit test; `test_dfdlschema_jpeg` runtime reduced dramatically (<10 s release, completes in debug).

### `AUD-04` — `StrictDfdl10` Missing Mandatory Checks and `disallow_extensions` Bypasses
- **Severity:** High
- **Confidence / Verification:** Confirmed by source-code analysis
- **Affected Crates / Files:**
  - `crates/dfdl-schema/src/compiler/lower/element/validation/required_props.rs:216-292,306-311,555-568,579-619,633-667`
  - `crates/dfdl-schema/src/compiler.rs:1285-1325`
  - `crates/dfdl-schema/src/compiler/schema_doc/imports.rs:286`
  - `crates/dfdl-schema/src/compiler/annotations/mod.rs:550-563`
- **DFDL Clauses:** §10, §11.4, §13.6, §13.15
- **Root Cause:** Incomplete strict-property coverage (`bitOrder` omitted on complex/seq/choice; `binaryNumberCheckPolicy` omitted on packed/BCD/IBM4690 calendars; `useNilForDefault` omitted on `element ref` to nillable global with `default`/`fixed`; `encoding` skipped on `repType` with `initiator`/`terminator`) and extension gating applied only to root attributes/elements, missing 4 bypasses (`xs:include`/`xs:import`, `<dfdl:property name="dfdlx:...">`, `dfdlx:*` XPath functions, unprefixed extension attrs such as `direction="parseOnly"`).
- **Minimal Reproduction:** Compile a `StrictDfdl10` + `disallow_extensions = true` schema with an imported file containing `<dfdl:property name="dfdlx:repType">` or a complexType missing `bitOrder`.
- **Expected Behavior:** SchemaDefinitionError rejecting missing mandatory §10 property or forbidden extension in every included/imported document and annotation form.
- **Actual Behavior:** Schema compiles without error.
- **Impact:** Undermines the core compliance claim of strict DFDL 1.0 mode and allows extensions in restricted environments.
- **Recommended Remediation:** Add the 4 missing `required_props.rs` checks and centralize `disallow_extensions` checks across `imports.rs`, `annotations/mod.rs`, expression function validation, and unprefixed extension attributes.
- **Estimated Effort:** 3–4 engineering days.
- **Acceptance Criteria / Regression Tests:** Negative SDE test for each of the 4 `StrictDfdl10` omissions and 4 `disallow_extensions` bypasses.

### `AUD-05` — Escape-Scheme, UTF-16 Surrogate/Width, and XML PUA Round-Trip Corruptions
- **Severity:** High
- **Confidence / Verification:** Confirmed by source-code analysis
- **Affected Crates / Files:**
  - `crates/dfdl-encodings/src/utf16.rs:212-227,248-285,356-389`
  - `crates/dfdl-encodings/src/encoding_impl.rs:306-380`
  - `crates/dfdl-parser/src/element/checks/length.rs:493`, `asserts.rs:350`
  - `crates/dfdl-infoset/src/pua.rs:51-146`, `crates/dfdl-sir/src/common/facets.rs:224`
  - `crates/dfdl-parser/src/text/escape.rs:2149-2161`, `crates/dfdl-parser/src/text/read_payload.rs:605,645,1440-1490`
  - `crates/dfdl-sir/src/common/escape.rs:394-400,475-500,588-622`
- **DFDL Clauses:** §11.1, §13.2, §13.16
- **Root Cause:** (a) UTF-16 decoder maps literal `U+E800..=U+EFFF` to lone surrogates `0xD800..=0xDFFF`; `length.rs:493` & `asserts.rs:350` ignore `utf16_width`, and `encoding_impl.rs:306-380` lacks `utf16_variable`. (b) Infoset PUA remapping collides literal PUA chars with escaped C0/non-chars. (c) Parser strips escaped trailing pad before unescaping. (d) `dfdl-sir/src/common/escape.rs` mishandles `Delimiters` tail escaping + missing `eec`, `All` overlapping multi-char delimiters / UTF-16 surrogate split / `eec=None` asymmetry, and `EscapeBlock` trailing `eec` runs.
- **Minimal Reproduction:** Round-trip a UTF-16 string containing literal `U+E800`; parse/unparse delimited string ending with escaped pad char; round-trip `escapeBlock` ending with literal `escapeEscapeCharacter`.
- **Expected Behavior:** Lossless DFDL-conformant parse/unparse round-trip and exact `utf16Width` character counting.
- **Actual Behavior:** Silent character corruption or asymmetric unparse output.
- **Impact:** Data integrity defects on real-world text formats using escapes, UTF-16, or XML-forbidden control characters.
- **Recommended Remediation:** Use non-colliding escape scheme/state for literal PUA/lone surrogates; wire `utf16_width` into `length.rs`, `asserts.rs`, and `encoding_impl.rs`; unescape after pad-boundary detection rather than stripping escaped pad first; fix `Delimiters`/`All`/`EscapeBlock` rules in `dfdl-sir/src/common/escape.rs`.
- **Estimated Effort:** 5–6 engineering days.
- **Acceptance Criteria / Regression Tests:** Property-based round-trip suite covering `U+E800..=U+EFFF`, C0 controls, escaped trailing pad, `escapeBlock` trailing `eec` runs, and overlapping multi-char delimiters.

### `AUD-06` — `parse_binary_string` Encoding/Length Bugs and `endOfParent` Nesting Defect
- **Severity:** High
- **Confidence / Verification:** Confirmed by source-code analysis
- **Affected Crates / Files:** `crates/dfdl-parser/src/binary.rs:1945-2037`, `crates/dfdl-hir/src/ir/validation.rs:592-651`, `crates/dfdl-parser/src/element/checks/length.rs:251-254`, `crates/dfdl-parser/src/element/occurrence/complex.rs:468,617`, `crates/dfdl-parser/src/text/read_payload.rs:912-941`
- **DFDL Clauses:** §11.2, §12.3.1, §12.3.3
- **Root Cause:** `parse_binary_string` ignores `encoding_error_policy_error` and miscomputes fixed multi-byte `LengthUnits::Characters`. `validate_end_of_parent_element` fails to inspect nested `sequence`/`choice`/`groupRef` inside `lengthKind="delimited"` parent, and runtime consumes to EOF.
- **Minimal Reproduction:** Fixed-length multi-byte UTF-8 string with invalid byte sequence under `encodingErrorPolicy="error"`; `endOfParent` element inside a nested sequence inside a delimited parent.
- **Expected Behavior:** Processing error on invalid encoding under `encodingErrorPolicy="error"`; exact character-unit byte math; SDE on invalid `endOfParent` nesting (or bounded parent consumption).
- **Actual Behavior:** Invalid bytes silently replaced; wrong length consumed; nested `endOfParent` consumes past parent terminator to EOF.
- **Impact:** Silent parse corruption on multi-byte encodings and nested delimited formats.
- **Recommended Remediation:** Enforce `encoding_error_policy_error` and character-unit decoding in `parse_binary_string`; recurse through nested groups in `validate_end_of_parent_element`.
- **Estimated Effort:** 2 engineering days.
- **Acceptance Criteria / Regression Tests:** Unit + TDML-style tests for invalid UTF-8 under `error` policy, multi-byte fixed `characters` length, and nested `endOfParent`.

### `AUD-07` — Discriminated PoU Failure Rollback & `prefixIncludesPrefixLength` Error Misclassification
- **Severity:** High
- **Confidence / Verification:** Confirmed by source-code analysis
- **Affected Crates / Files:** `crates/dfdl-parser/src/groups/choice.rs:722,757,795`, `crates/dfdl-parser/src/element/mod.rs:1786`, `crates/dfdl-parser/src/element/unordered.rs:629,724`, `crates/dfdl-parser/src/element/checks/prefix.rs:1158-1165`
- **DFDL Clauses:** §2.3, §9.3.3, §9.5, §12.3.4
- **Root Cause:** After a discriminator resolves a Point of Uncertainty, a subsequent failure triggers full rollback against `max_backtrack_bytes` instead of `FatalPreserveDiagnostics`. Separately, `adjust_prefix_includes_length` classifies runtime wire underflow (`prefix_len < header_len`) as fatal `SchemaDefinition` instead of backtrackable `Parse`.
- **Minimal Reproduction:** Choice branch with discriminator evaluating `true` followed by parse failure near backtrack budget; prefixed-length element whose wire prefix value is smaller than `prefixLengthType` length inside a choice.
- **Expected Behavior:** Discriminated failure aborts PoU cleanly preserving original diagnostic without rollback-limit blowup; runtime prefix underflow raises backtrackable `Parse` error.
- **Actual Behavior:** Potential spurious backtrack-limit error masking root cause; fatal SDE prevents choice backtracking on malformed wire prefix.
- **Impact:** Wrong error classification and broken backtracking on malformed real-world inputs.
- **Recommended Remediation:** Switch post-discriminator failures to `FatalPreserveDiagnostics`; change `adjust_prefix_includes_length` underflow to `Parse` error.
- **Estimated Effort:** 1.5 engineering days.
- **Acceptance Criteria / Regression Tests:** Regression tests asserting exact error kind and original diagnostic preservation in choice, element, and unordered sequence PoUs, plus backtracking on prefix underflow.

### `AUD-08` — Schema Precedence, Undefined Variable, and Annotation Discard Defects
- **Severity:** High
- **Confidence / Verification:** Confirmed by source-code analysis
- **Affected Crates / Files:**
  - `crates/dfdl-schema/src/compiler/lower/element/type_resolution.rs:885-895,1058-1086`
  - `crates/dfdl-schema/src/compiler/lower/groups.rs:1728-1738`
  - `crates/dfdl-schema/src/compiler/lower/validation.rs:94-101,116-148,348,423-427,440-444`
  - `crates/dfdl-schema/src/compiler/lower/mod.rs:424-459,483-507`
  - `crates/dfdl-schema/src/compiler/annotations/mod.rs:781-796`
- **DFDL Clauses:** §7.8, §7.9, §8, §9
- **Root Cause:** Reversed `simpleType` restriction-chain and document-default precedence; undefined `dfdl:*` variables accepted; path-predicate variables (`../arr[$undef]`) skipped during validation; imported `defineVariable` diagnostics ignore `var_def.namespaces`; invalid DFDL annotations on `xs:complexType`/`xs:restriction` silently discarded.
- **Minimal Reproduction:** Chained `xs:restriction` defining conflicting `textNumberPattern`; expression referencing `$undef` in `../arr[$undef]`; invalid `dfdl:invalidProp="x"` on `xs:complexType`.
- **Expected Behavior:** Correct GFD.240 inner-to-outer restriction precedence and SDE on undefined variables/invalid annotations.
- **Actual Behavior:** Silent mis-resolution or accepted invalid schema.
- **Impact:** Subtle schema compilation bugs that mask invalid DFDL schemas.
- **Recommended Remediation:** Reverse restriction/default merge order; enforce variable resolution in path predicates and reject unknown `dfdl:*` vars; pass `var_def.namespaces` in imported diagnostics; fail on invalid annotations on `xs:complexType`/`xs:restriction`.
- **Estimated Effort:** 3–4 engineering days.
- **Acceptance Criteria / Regression Tests:** Negative SDE tests for undefined vars (incl. predicates), invalid annotations on complexType/restriction, imported var namespace diagnostics, and chained restriction precedence test.

### `AUD-09` — Case-Insensitive Regex Prefilter Miss and Calendar TZ Year Clamping
- **Severity:** High
- **Confidence / Verification:** Confirmed by source-code analysis
- **Affected Crates / Files:** `crates/dfdl-regex/src/compiler.rs:95-97,647-661`, `crates/dfdl-kernel/src/shared/calendar/tz.rs:236-240,343-345`
- **DFDL Clauses:** §13.11, §23 (regex matching)
- **Root Cause:** `StartPrefilter::AsciiBitmap` skips non-ASCII case-fold equivalents (`U+212A` Kelvin sign, `U+017F` long s) under `(?i)`. `tz.rs` clamps years outside `1900..=2100` to non-leap `1900`/`2100`, turning Feb 29 under `calendarObserveDST="no"` into `+00:00`.
- **Minimal Reproduction:** Match `(?i)k` against `U+212A`; parse `2400-02-29T12:00:00` with named TZ and `calendarObserveDST="no"`.
- **Expected Behavior:** Match succeeds; valid leap-year offset preserved.
- **Actual Behavior:** False negative regex match; silent `+00:00` offset corruption.
- **Impact:** Incorrect pattern/assert matches and silent timestamp offset corruption for historical/far-future dates.
- **Recommended Remediation:** Disable `AsciiBitmap` prefilter for `k`/`K`/`s`/`S` (or include Unicode fold mappings) under `(?i)`; map out-of-range years to a leap/non-leap representative year matching `is_leap(year)` or use exact proleptic Gregorian offset lookup.
- **Estimated Effort:** 1 engineering day.
- **Acceptance Criteria / Regression Tests:** Unit tests for `(?i)k`/`U+212A`, `(?i)s`/`U+017F`, and `1896-02-29` / `2400-02-29` with `calendarObserveDST="no"`.

### `AUD-10` — Non-Deterministic `current_utc_year()` and Global Mutable `pest::set_call_limit`
- **Severity:** High
- **Confidence / Verification:** Confirmed by source-code analysis
- **Affected Crates / Files:** `crates/dfdl-parser/src/calendar/mod.rs:57-72`, `crates/dfdl-parser/src/arena.rs:485`, `crates/dfdl-core/src/expr/parser.rs:267,841` (+10 more call sites; upstream `pest-2.9.2/src/parser_state.rs:104`)
- **DFDL Clauses:** §13.11 (plus determinism & thread safety)
- **Root Cause:** `current_utc_year()` calls `SystemTime::now()` under `std` vs hardcoded `2026` under `no_std`, and `parse_into_arena` hardcodes `has_reference_year: false`. `pest::set_call_limit` mutates a process-global `AtomicUsize`, creating a cross-thread data race in concurrent compilation.
- **Minimal Reproduction:** Parse a 2-digit year (`yy`) across `std` vs `no_std` or in 2027+; compile two schemas with different recursion limits concurrently.
- **Expected Behavior:** Explicit configurable reference year (deterministic across `std`/`no_std`/time); thread-local or per-parser call limits with zero global mutable state.
- **Actual Behavior:** Environment- and wall-clock-dependent parse output; racy global call-limit override under multi-threading.
- **Impact:** Breaks deterministic execution and concurrent server safety.
- **Recommended Remediation:** Require/propagate explicit `reference_year` in parse config (and wire into `parse_into_arena`); short-term mitigate `pest::set_call_limit` via a global `Once` / immutable ceiling (or mutex-guarded compile entry under `std`), long-term replace `pest` parser with hand-written bounded recursive-descent parser (post-audit).
- **Estimated Effort:** 2 engineering days (pre-audit mitigation); 5–8 days (post-audit `pest` removal).
- **Acceptance Criteria / Regression Tests:** `std` and `no_std` produce identical 2-digit year results for a given `reference_year`; concurrent compilation stress test passes under configured limit.

### `AUD-11` — 82 `cargo vet` Exemptions Including Untrusted-Input Core Dependencies
- **Severity:** High
- **Confidence / Verification:** Confirmed by executable reproduction (`cargo vet --locked` → `29 fully audited, 82 exempted`)
- **Affected Crates / Files:** `supply-chain/config.toml`, `PANIC_SAFETY.md`
- **DFDL Clauses:** N/A (supply-chain assurance / panic safety claim)
- **Root Cause:** Large exemption backlog covers core untrusted-input parsing/decompression deps (`jiff`, `jiff-core`, `pest`, `regex-syntax`, `miniz_oxide`, `icu_*`), contradicting `PANIC_SAFETY.md`'s unqualified "Zero-Panic Mandate".
- **Minimal Reproduction:** Run `cargo vet --locked`.
- **Expected Behavior:** Zero unreviewed high-risk parser/decoder exemptions (or explicit risk acceptance + qualified panic-safety claim scoped to first-party crates + fuzz evidence).
- **Actual Behavior:** 74% of `cargo vet` entries (82/111) are exempted.
- **Impact:** External security/supply-chain auditors will flag the gap between policy doc and exemption count.
- **Recommended Remediation:** Audit or replace top-risk untrusted-input deps (`miniz_oxide`, `pest`, `jiff-core`, `regex-syntax`, `icu_*`); qualify `PANIC_SAFETY.md` honestly to distinguish first-party code from third-party deps and link fuzzing evidence.
- **Estimated Effort:** 4–6 engineering days.
- **Acceptance Criteria / Regression Tests:** High-risk parser deps either audited in `supply-chain/audits.toml` or documented with residual-risk sign-off; `cargo vet --locked` green; `PANIC_SAFETY.md` accurate.

### `AUD-12` — CI Blind Spots, Permissive TDML Error Matching, and Documentation Drift
- **Severity:** High
- **Confidence / Verification:** Confirmed by executable reproduction + source-code analysis
- **Affected Crates / Files:** `.github/workflows/*`, `crates/dfdl-tests/src/tdml/error_match.rs:344-347`, `PANIC_SAFETY.md`, `ARCHITECTURE.md`, `CONFORMANCE.md`, `UPSTREAM_TDML_DEFECTS.md`, `DEPENDENCY_AUDIT.md`, `crates/dfdl-schema/src/compiler.rs:265,599`, `crates/dfdl-jit/src/layout.rs:67`
- **DFDL Clauses:** §2.3, §12.2 (`emptyElementParsePolicy`), §13.7 (`ibm390Hex`)
- **Root Cause:** Substring `--skip test_apache_daffodil_official_tdml_suite` silently skips `test_apache_daffodil_official_tdml_suite_smoke` and `_reporter_coverage`; `test_dfdlschema_jpeg` runs unoptimized in debug; `error_match.rs` Tier 0a accepts `ImplementationLimit`/`InternalInvariant` as matching expected DFDL errors; 5 root markdown docs drifted from code reality.
- **Minimal Reproduction:** Run `cargo test -p dfdl-tests --lib test_apache_daffodil_official_tdml_suite_ -- --nocapture` (2 tests pass that CI skips); check `crates/dfdl-io/src/codec/ibm390.rs` vs `CONFORMANCE.md`; check `cargo deny check` vs `DEPENDENCY_AUDIT.md`.
- **Expected Behavior:** CI uses `--exact` skips, runs heavy DFDLSchemas tests in `--release`, rejects `ImplementationLimit`/`InternalInvariant` in negative TDML matching, and documentation reflects measured reality.
- **Actual Behavior:** Masked tests, debug-mode hang risk, potentially masked internal errors in negative tests, and factually wrong docs.
- **Impact:** Erodes auditor trust in reported metrics and CI gates.
- **Recommended Remediation:** Use `--exact` in CI; run JPEG in `--release`; tighten `error_match.rs` Tier 0a; update all 5 root docs + stale inline comments (`compiler.rs:265,599`, `dfdl-jit/src/layout.rs:67`).
- **Estimated Effort:** 1.5–2 engineering days.
- **Acceptance Criteria / Regression Tests:** Zero unintentionally skipped tests in CI; negative TDML suite passes without Tier 0a accepting `ImplementationLimit`/`InternalInvariant`; doc facts cross-checked by script/checklist.

### `AUD-13` — `nilKind="logicalValue"` on `dfdlx:repType` and Dynamic `%WSP*;` Nil Initiators
- **Severity:** Medium | **Confidence:** Confirmed by source-code analysis
- **Affected Files:** `crates/dfdl-parser/src/element/occurrence/nil.rs:342,424,2002`, `crates/dfdl-parser/src/element/checks/mod.rs:117-125`, `crates/dfdl-unparser/src/element/nil.rs:329-339`
- **DFDL Clauses:** §12.2, §13.15 | **Root Cause:** `logicalValue` checks raw rep rather than transformed logical value on `repType`; `try_parse_nil` misses dynamic `%WSP*;` initiators under `initiatedContent="yes"`.
- **Minimal Repro:** Nillable `dfdlx:repType` element with `nilKind="logicalValue"`; nillable initiated element with `initiator="%WSP*;NIL"`.
- **Expected vs Actual:** Logical nil recognized / whitespace initiator consumed vs. false non-nil or parse error.
- **Impact:** Broken nil handling on enumerated/repType and WSP-initiated formats.
- **Remediation / Effort / Test:** Evaluate nil against logical value post-`inputValueCalc`/repType (and inverse on unparse); reuse delimiter matcher in `try_parse_nil`. **1.5 d.** Round-trip nil tests.

### `AUD-14` — Minor Codec/Layer/JIT Validation Gaps (`Ucs2`, `boundaryMark`, `checkDigit`, 64-bit Bool)
- **Severity:** Medium | **Confidence:** Confirmed by source-code analysis
- **Affected Files:** `crates/dfdl-parser/src/text/zoned.rs:285-299`, `crates/dfdl-layers/src/boundary_mark.rs:112`, `crates/dfdl-layers/src/check_digit.rs:94-118`, `crates/dfdl-jit/src/layout.rs:1668`
- **DFDL Clauses:** §13.7, §13.10, §18 (layers) | **Root Cause:** `validate_zoned_encoding` omits `Ucs2Be|Ucs2Le`; `boundaryMark` uses lossy encode; `checkDigit` silently falls back to length 10; JIT permits 64-bit `BinaryBoolean` (GFD.240 §13.10 caps at 32 bits).
- **Minimal Repro:** Zoned number with UCS-2 encoding; 64-bit `xs:boolean` binary element in JIT.
- **Expected vs Actual:** Proper SDE/error instead of silent fallback or out-of-spec 64-bit bool.
- **Impact:** Edge-case conformance gaps.
- **Remediation / Effort / Test:** Add the 4 missing checks/errors. **1 d.** Negative unit tests for each.

### `AUD-15` — `dfdl-xml` Declaration/Namespace Edge Cases and Bare Top-Level `<dfdl:*>`
- **Severity:** Medium | **Confidence:** Confirmed by source-code analysis
- **Affected Files:** `crates/dfdl-xml/src/reader.rs:342,365,479-490,516-540,1280-1314`, `crates/dfdl-schema/src/compiler/schema_doc/mod.rs:880-909`
- **DFDL Clauses:** §6, XML 1.0 | **Root Cause:** `Token::Declaration` does not enforce offset 0 or reject duplicates; `resolve_default_ns` diverges from `in_scope_namespace_bindings`; infallible `Vec::push` bypasses fallible allocation; bare `<dfdl:*>` accepted directly under `<xs:schema>`.
- **Minimal Repro:** XML with second `<?xml ...?>` mid-document; `<xs:schema><dfdl:format .../></xs:schema>` without `<xs:annotation><xs:appinfo>`.
- **Expected vs Actual:** XML parse error / SDE vs. accepted malformed document/schema.
- **Impact:** Hardening gap against malformed schemas and OOM resilience.
- **Remediation / Effort / Test:** Enforce offset-0/single decl, unify ns resolution, use `try_push`, reject bare `<dfdl:*>`. **1.5 d.** Negative XML + schema tests.

### `AUD-16` — Per-Sequence `max_suspension_replays` and `skip_term_children_visited` Cap Gaps
- **Severity:** Medium | **Confidence:** Confirmed by source-code analysis
- **Affected Files:** `crates/dfdl-unparser/src/groups/ordered/mod.rs:655`, `crates/dfdl-unparser/src/groups/unordered.rs:218`, `crates/dfdl-unparser/src/groups/emptiness.rs:245-336`
- **DFDL Clauses:** §9.4 (unparsing / operational limits) | **Root Cause:** `max_suspension_replays` resets per sequence rather than globally; `skip_term_children_visited` lacks `sibling_name_cap` and hidden check on `Choice`/`Sequence`.
- **Minimal Repro:** Deeply nested sequences each replaying near the cap.
- **Expected vs Actual:** Engine-global suspension replay ceiling and bounded emptiness traversal.
- **Impact:** Unparse CPU amplification on adversarial schemas.
- **Remediation / Effort / Test:** Thread global replay counter in unparse context; add cap and hidden check in `emptiness.rs`. **1 d.** Unparser limit tests.

### `AUD-17` — `pua.rs` Silent Truncation on OOM and Binary vs. Text Calendar Year Bounds
- **Severity:** Medium | **Confidence:** Confirmed by source-code analysis
- **Affected Files:** `crates/dfdl-infoset/src/pua.rs:76-94,129-147,179-197`, `crates/dfdl-parser/src/calendar/binary.rs:640-648`, `crates/dfdl-parser/src/calendar/parse/implicit.rs:384`
- **DFDL Clauses:** §13.11, §13.16 | **Root Cause:** `pua.rs` silently truncates strings on allocation failure; binary calendar checks min year 1 (`Parse`) while text checks min year 0 (`ImplementationLimit`).
- **Minimal Repro:** Parse year `0000` in binary vs. text calendar.
- **Expected vs Actual:** Propagated OOM error; consistent year-bound & error classification across binary and text calendars.
- **Impact:** Silent truncation under memory pressure; inconsistent error kind.
- **Remediation / Effort / Test:** Return `Result` on allocation failure in `pua.rs`; align calendar min-year & error class. **1 d.** Unit tests for year 0 and OOM mock/limit path.

### `AUD-18` — Public API Surface Leakage, Hidden Groups in `parse_document_into`, and Unused `try_set_bit_order`
- **Severity:** Medium | **Confidence:** Confirmed by source-code analysis
- **Affected Files:** `crates/dfdl-parser/src/lib.rs:1220-1231`, `crates/dfdl-unparser/src/lib.rs`, `crates/dfdl-schema/src/lib.rs`, `crates/dfdl-io/src/io/bitstream.rs:245,1359`
- **DFDL Clauses:** §11.4, §14.5 | **Root Cause:** `parse_document_into` leaves hidden groups unstripped; internal modules exported as `pub` enlarge semver surface; unused `try_set_bit_order` returns `Parse`/`Unparse` instead of `SchemaDefinition`.
- **Minimal Repro:** Call `parse_document_into` on schema with `hiddenGroupRef`.
- **Expected vs Actual:** Hidden groups excluded from public Infoset output; minimal curated `pub` API; SDE on illegal bitOrder change.
- **Impact:** API stability friction and hidden-group leak for direct API callers.
- **Remediation / Effort / Test:** Strip hidden groups in `parse_document_into`, tighten `pub(crate)` visibility, fix or remove `try_set_bit_order`. **1–2 d.** API test for `hiddenGroupRef`.

### `AUD-19` — Fatal Error Message Double-Prefixing in `complex.rs`
- **Severity:** Low | **Confidence:** Confirmed by source-code analysis
- **Affected Files:** `crates/dfdl-parser/src/element/occurrence/complex.rs:647-687`
- **DFDL Clauses:** N/A (diagnostic clarity) | **Root Cause:** Prepends `"Parse Error:"` text onto fatal errors (error kind itself is preserved).
- **Minimal Repro:** Trigger fatal error inside complex occurrence.
- **Expected vs Actual:** Clean diagnostic message matching actual error kind.
- **Impact:** Minor operator confusion.
- **Remediation / Effort / Test:** Only prefix when kind is `Parse`. **0.25 d.** Diagnostic string assertion.

### `AUD-20` — Lenient Layer/UTF-8 Edge Cases (Acceptable Documented Tradeoffs)
- **Severity:** Low | **Confidence:** Probable defect / implementation tradeoff requiring policy decision
- **Affected Files:** `crates/dfdl-layers/src/base64.rs:148-153`, `crates/dfdl-layers/src/gzip.rs:423-427`, `crates/dfdl-encodings/src/utf8.rs:53-68,102-112`
- **DFDL Clauses:** §11.2, §18 (layers) | **Root Cause:** `base64_MIME` permits non-zero trailing pad bits; `gzip` uses `0x1F 0x8B` lookahead for multi-member detection; UTF-8 emits 1 `U+FFFD` per 2-byte overlong sequence (policy-dependent).
- **Minimal Repro:** Base64 with non-zero trailing pad bit; overlong 2-byte UTF-8 sequence.
- **Expected vs Actual:** Strictness policy must be explicitly documented or tightened.
- **Impact:** Minor interoperability variance with strict decoders.
- **Remediation / Effort / Test:** Document in `CONFORMANCE.md` or tighten trailing-pad check. **0.5 d.**

### `AUD-21` — Dual HIR/SIR `lookup_dfdl_property` Mirror and Unlowered `Option` Sentinels
- **Severity:** Medium | **Confidence:** Architectural risk (confirmed by source-code analysis)
- **Affected Files:** `crates/dfdl-sir/src/semantic/property_lookup.rs:366-1151`, `crates/dfdl-hir/src/properties/` (mirror ~1,250 LOC total), `RuntimeValue::Dynamic(Option<ExprId>)`, `LoweredVarStmt.slot: Option<VarSlot>`
- **DFDL Clauses:** §8, §9 (maintainability risk) | **Root Cause:** Incomplete migration from HIR to SIR left ~1,250 LOC duplicated property lookup logic and optional unlowered placeholders in IR structs.
- **Minimal Repro:** Modify a property inheritance rule — requires synchronized edits in both HIR and SIR.
- **Expected vs Actual:** Single authoritative property resolver and non-optional lowered IR types.
- **Impact:** High regression risk for future DFDL conformance fixes.
- **Remediation / Effort / Test:** Post-audit consolidation into `dfdl-sir`, turning `Option` sentinels into distinct lowered vs. unlowered types. **4–5 d.**

---

## 6. Comparison with Apache Daffodil

> **Note:** `daffodil` CLI was **not installed** in the audit environment, so live differential CLI runs were not executed. This comparison uses the official Apache Daffodil 4,687-case TDML corpus (executed directly against AI-DFDL) plus architectural inspection of both systems. Daffodil is treated as an independent reference, **not** the normative authority.

| Dimension | AI-DFDL | Apache Daffodil | Assessment |
|---|---|---|---|
| **Language / Embedded Target** | Rust, 16 `#![no_std]` + `alloc` core crates | Scala/JVM (GC, runtime deps) | **AI-DFDL stronger** for embedded/safety-critical/deterministic-memory targets |
| **Panic / Null Safety** | 0 prod `panic!`/`unwrap`/`expect`, 0 `unsafe` in core | JVM exceptions; mature runtime guards | **Equivalent/AI-DFDL stronger** (modulo 82 `cargo vet` exemptions `AUD-11`) |
| **Compiler Architecture** | 6-layer DAG; schema → HIR/SIR (currently duplicated `AUD-21`) | Mature multi-phase DSOM → Gram → Parser/Unparser compiler | **Daffodil stronger** today on single source of truth |
| **Runtime Architecture** | General engine + 3 fast paths + JIT (drift risk `AUD-02`) | Unified combinator runtime (+ C backend codegen) | **Daffodil stronger** on semantic uniformity; **AI-DFDL stronger** on zero-GC / JIT headroom |
| **Error Classification** | Clean typed enums; minor `prefix.rs`/`PoU` gaps (`AUD-07`) | Mature SDE/PE/Validation taxonomy | **Daffodil slightly stronger** |
| **Test & Conformance Evidence** | 4,608/4,687 official TDML (98.3%), 156 fallback, 295/297 DFDLSchemas | Reference TDML suite author, full DFDL 1.0 + extensions | **Daffodil stronger** overall breadth; **AI-DFDL strong** on core TDML compatibility |
| **Extensibility** | `dfdl-layers`, `dfdlx:repType`, `disallow_extensions` (4 bypasses `AUD-04`) | Mature SPI for layers, charsets, UDFs | **Daffodil stronger** on mature plugin ecosystem |
| **Maintainability / Complexity** | 151k prod LOC, 171 fns ≥200 LOC, clean crate DAG | Large Scala codebase, steep DSOM learning curve | **AI-DFDL more accessible**, needs function splitting & HIR/SIR merge |
| **Performance / Resource Profile** | Fast TDML (11.08 s for 4,687 tests in release); JPEG 88.69 s outlier (`AUD-03`) | JVM startup overhead; mature streaming & bounded buffers | **AI-DFDL stronger** on startup & footprint; **must fix `AUD-03`** for large-input parity |

---

## 7. Testing and Verification Audit

### 7.1 Executed Test Inventory (2026-12-22)

- **Workspace suite (excl. full TDML & JPEG):** `1,361 passed, 0 failed, 9 ignored, 4 filtered` (77 binaries/doc-tests). Log: `/tmp/ai_dfdl_ws_clean.log`.
- **CI-masked TDML helper tests:** `2 passed, 0 failed` (`test_apache_daffodil_official_tdml_suite_smoke`, `test_apache_daffodil_official_tdml_suite_reporter_coverage`).
- **Official Apache Daffodil TDML (default):** `4,608 passed (98.3%), 79 XFailed (1.7%), 0 failed (0.0%)` across 190 files, 11.08 s. Log: `/tmp/ai_dfdl_tdml.log`.
- **Official Apache Daffodil TDML (`TDML_STRICT_PROPS=1`):** `4,515 passed (96.3%), 78 XFailed (1.7%), 94 failed (2.0%)` (legacy missing §10 props: `escapeCharacterPolicy`, `bitOrder`, `outputNewLine`, `encodingErrorPolicy`, `leadingSkip`, `terminator`). Log: `/tmp/ai_dfdl_tdml_strict.log`.
- **Fallback conformance (`dfdl-fallback-conformance`):** `156 passed, 0 failed, 0 xfailed` (`04_paths`: 3, `01_no_property_defaults`: 8, `02_invalid_entities`: 13, `03_length_functions`: 8, `06_required_properties_to_verify`: 20, `05_required_properties_matrix`: 104).
- **DFDLSchemas:** 295 passed, 2 xfailed, 0 failed across 15 active suites (CSV=4, GIF=1, ntp=5, MagVar=4, faketdl=7, tcpMessage=1, Syslog=18+1 xfail, Syslog-Solarwinds=19+1 xfail, ethernetIP=7, ethernetIP-address=1, BMP=1, envelope-payload=2, PNG=175, mil-std-2045=33, PCAP=9, JPEG=6+2 in **88.69 s** release). Log: `/tmp/ai_dfdl_jpeg.log`.
- **Differential backend parity:** 1 passed (`schemas=27, validator_eligible=12, jit_eligible=8, total_vectors=950`).

### 7.2 Audit of Ignored, Skipped, and XFailed Tests

- **9 Ignored Tests (verified legitimate):**
  - 2 microbenchmarks in `dfdl-dump` (`test_benchmark_decode_speed`, `test_benchmark_pure_parse_unparse`).
  - 5 microbenchmarks in `dfdl-jit` (`bench_*`).
  - 2 upstream WIP/stub tests in `dfdl-tests` (`test_dfdlschema_gps_sps`, `test_dfdlschema_pcap2`).
- **2 Accidentally Skipped Tests in CI (`AUD-12`):** `test_apache_daffodil_official_tdml_suite_smoke` and `_reporter_coverage` are suppressed by substring `--skip test_apache_daffodil_official_tdml_suite`.
- **79 Official TDML XFAILs & 2 Malformed XML Skips (`hasDocType.tdml`, `escapeScheme.tdml` duplicate attr at L123):** Independently audited — **genuinely justified**, 0 concealed AI-DFDL defects.
- **2 DFDLSchemas XFAILs:** `syslog_5424_example_02` in `Syslog` and `Syslog-Solarwinds` (missing from `UPSTREAM_TDML_DEFECTS.md`, tracked in `AUD-12`).

### 7.3 Coverage, Fuzzing, and Test Blind Spots

- **Code/branch coverage:** `cargo-llvm-cov` is installed but **was not re-executed during this read-only audit** (no fresh line/branch coverage percentage is claimed here; prior baseline notes in `CONFORMANCE.md` should be refreshed at Gate 3).
- **Fuzzing:** 6 fuzz targets exist under `fuzz/` (untracked, part of `AUD-01`). No sustained OSS-Fuzz/CI nightly corpus run evidence is present.
- **Key blind spots:**
  1. `differential_backend_parity` missed all 15 `AUD-02` mismatches (doesn't stress `@fixed`, `../<local>` namespaces, `leadingSkip` in arrays, `TextPadKind::None`, >256 B ASCII, MTA before initiator, `repType` enum, sub-byte validator lengths).
  2. `error_match.rs:344-347` Tier 0a accepts `ImplementationLimit`/`InternalInvariant` as passing negative TDML tests (`AUD-12`).
  3. No automated CI tests for `lengthKind="pattern"` beyond 1 MiB, `assert` at exact 65,536 B, `xmlns:*` flood, or cumulative `xs:include` bytes (`AUD-03`).
  4. No `no_std` cross-compile check for `thumbv7m-none-eabi` in this local environment.

---

## 8. Production Readiness Assessment

| Criterion | Status | Evidence / Gap |
|---|---|---|
| Malformed & truncated input handling | **Partial** | Strong panic safety, but `AUD-03`, `AUD-05`, `AUD-07`, `AUD-15` expose DoS/truncation/error-kind issues |
| Error recovery & diagnostics | **Partial** | Good typed errors; `AUD-07` rollback masking, `AUD-19` prefix |
| Resource limits & semantic neutrality | **Fail** | `length.rs` silently returns `Ok(0)` >1 MiB; `asserts.rs` returns `Ok(false)` >64 KiB; `max_attributes`/`max_schema_bytes`/regex lookbehind bypasses (`AUD-03`) |
| Deterministic execution | **Fail** | `current_utc_year()` wall-clock/`std` divergence (`AUD-10`) |
| Streaming & large inputs | **Partial** | Fixed/binary paths lean; `lengthKind="pattern"` allocates/reads 1 MiB byte-by-byte per occurrence (88.69 s JPEG, `AUD-03`) |
| Memory consumption | **Good (w/ caveats)** | `no_std` + arena infoset; `pua.rs` OOM silent truncation (`AUD-17`); `dfdl-dump` unbounded read (`AUD-03`) |
| Concurrent use & thread safety | **Fail** | Global mutable `pest::set_call_limit` `AtomicUsize` (`AUD-10`) |
| API stability | **Partial** | All crates `v0.1.0`, `publish = false`; leaked internal `pub` modules & `parse_document_into` hidden groups (`AUD-18`) |
| Configuration management | **Partial** | `StrictDfdl10`/`disallow_extensions` bypasses (`AUD-04`) |
| Dependency provenance | **Partial** | `cargo deny`/`audit` pass; **82 `cargo vet` exemptions** (`AUD-11`) |
| CI/CD quality & reproducibility | **Fail** | Dirty working tree (`AUD-01`); substring `--skip` & debug JPEG (`AUD-12`) |
| Operational documentation | **Partial** | `OPERATIONAL_LIMITS.md` exists (untracked); missing `README`/`LICENSE`/`SECURITY`/`CHANGELOG`; 5 drifted root docs (`AUD-12`) |

**Minimum Acceptance Criteria for Production Release:**
1. Clean tagged Git commit with CI green (incl. `--exact` skips, release JPEG, `no_std` check, `cargo deny`/`audit`/`vet` policy).
2. Zero Critical/High findings open (`AUD-01`–`AUD-12` closed or formally risk-accepted).
3. All resource limits raise `ImplementationLimit` — zero silent semantic truncation.
4. Deterministic `reference_year` and thread-safe compilation (no global mutable `pest` limit race).
5. Differential parity suite passing across all execution paths including the 15 `AUD-02` patterns.
6. Complete `README.md`, `LICENSE-MIT`, `LICENSE-APACHE`, `SECURITY.md`, `CHANGELOG.md`, and refreshed coverage report (`cargo-llvm-cov`).

---

## 9. Technical Debt Inventory

| ID | Debt Item | Location | Severity | Effort | Recommended Timing |
|---|---|---|---|---|---|
| `TD-01` | Dual HIR/SIR `lookup_dfdl_property` mirror (~1,250 LOC) | `dfdl-sir/src/semantic/property_lookup.rs` & `dfdl-hir` | High | 4–5 d | Post-audit (`AUD-21`) |
| `TD-02` | Unlowered `Option` sentinels in IR (`Dynamic(Option<ExprId>)`, `slot: Option<VarSlot>`) | `dfdl-hir` / `dfdl-sir` | Medium | 2–3 d | Post-audit (`AUD-21`) |
| `TD-03` | `pest` dependency w/ global mutable `AtomicUsize` call limit | `dfdl-core/src/expr/parser.rs`, `dfdl-sir` | High | 5–8 d | Mitigate pre-audit; replace post-audit (`AUD-10`) |
| `TD-04` | 33 functions ≥500 LOC / 113 functions CC ≥50 | Top 12 table (§2.3) | Medium | 10–15 d | Incremental post-audit |
| `TD-05` | 82 `cargo vet` exemptions | `supply-chain/config.toml` | High | 4–6 d | Triage top risk pre-audit (`AUD-11`) |
| `TD-06` | Publicly exposed internal modules (`dfdl-unparser`, `dfdl-schema`) | Crate roots | Low-Med | 1–2 d | Post-audit (`AUD-18`) |
| `TD-07` | Unused `try_set_bit_order` returning wrong error kind | `dfdl-io/src/io/bitstream.rs:245,1359` | Low | 0.25 d | Pre- or post-audit (`AUD-18`) |
| `TD-08` | Dead code allow in `dfdl-unparser/src/framing/escapes.rs:110` | `dfdl-unparser` | Low | 0.25 d | Cleanup sprint |
| `TD-09` | Missing `thumbv7m-none-eabi` CI build gate verification & `cargo-llvm-cov` baseline refresh | `.github/workflows/*` | Medium | 1 d | Gate 3 |

---

## 10. Prioritized 45-Day Remediation Roadmap

Estimated total effort: **~34–46 engineering days** (~28–36 days for mandatory + High audit-gate closure; ~6–10 days for Medium/buffer/mock audit). **All changes preserve the existing 6-layer DAG — no rewrite.**

### Phase 1 — Baseline Hygiene & CI Integrity (Days 1–7) · **Gate 1 (Day 7)**
| Task | Findings | Deps | Effort | Acceptance Criteria |
|---|---|---|---|---|
| Commit/split dirty tree; remove/ignore `*.pcap`, `GFD.240.pdf`, `scratch/`; add `README.md`, `LICENSE-MIT`, `LICENSE-APACHE`, `SECURITY.md`, `CHANGELOG.md` | `AUD-01` | — | 1–2 d | `git status --porcelain` empty on tagged baseline |
| Fix CI `--exact` skip, run JPEG in `--release`, tighten `error_match.rs` Tier 0a, add `thumbv7m-none-eabi` job | `AUD-12`, `TD-09` | `AUD-01` | 1–1.5 d | CI runs all TDML helpers + release JPEG green; Tier 0a rejects `ImplementationLimit`/`InternalInvariant` |
| Fix `AUD-09` regex prefilter & TZ leap-year clamp + `AUD-19` prefix | `AUD-09`, `AUD-19` | `AUD-01` | 1.25 d | Targeted unit tests pass |
| **Gate 1 Exit:** Clean baseline tag, trustworthy CI, zero accidental skips. | | | | |

### Phase 2 — Security Limits, Determinism & Conformance Core (Days 8–20) · **Gate 2 (Day 20)**
| Task | Findings | Deps | Effort | Acceptance Criteria |
|---|---|---|---|---|
| Close all 6 DoS/limit/truncation defects (`xmlns:*`, regex budget, `length.rs` buffer & JPEG perf, `asserts.rs` 64 KiB, cumulative `max_schema_bytes`, `dfdl-dump` bound) | `AUD-03` | Gate 1 | 5–7 d | All limit tests emit `ImplementationLimit` (no silent `Ok(0)`/`Ok(false)`); JPEG <10 s release |
| Close 4 `StrictDfdl10` gaps + 4 `disallow_extensions` bypasses | `AUD-04` | Gate 1 | 3–4 d | 8 new negative SDE tests green |
| Fix `AUD-06` (`parse_binary_string` + `endOfParent` nesting) & `AUD-07` (discriminated PoU + `prefixIncludesPrefixLength`) | `AUD-06`, `AUD-07` | Gate 1 | 3.5 d | Unit & PoU backtracking tests green |
| Fix `AUD-10` deterministic `reference_year` + thread-safe `pest` call-limit mitigation | `AUD-10` | Gate 1 | 2 d | `std`/`no_std` year parity; concurrent compile stress test green |
| **Gate 2 Exit:** Zero open DoS/truncation/strict-mode/determinism defects. | | | | |

### Phase 3 — Fast-Path Parity, Escapes/UTF-16 & Schema Scoping (Days 21–33) · **Gate 3 (Day 33)**
| Task | Findings | Deps | Effort | Acceptance Criteria |
|---|---|---|---|---|
| Close all 15 `AUD-02` fast-path/validator divergences (fail-closed eligibility + fixes) & expand `differential_backend_parity` | `AUD-02` | Gate 2 | 8–10 d | 15 parity regressions pass across general, `FixedBinary`, `Arena`, `PortableValidator` |
| Fix UTF-16 `U+E800..=U+EFFF`/width, PUA collisions, escaped trailing pad, `escape.rs` rules | `AUD-05` | Gate 2 | 5–6 d | Round-trip property tests pass |
| Fix restriction precedence, undefined/predicate vars, imported var namespaces, complexType/restriction annotation discards | `AUD-08` | Gate 2 | 3–4 d | All negative SDE + precedence tests pass |
| Refresh `cargo-llvm-cov` baseline report & triage top-risk `cargo vet` exemptions | `AUD-11`, `TD-05` | Gate 2 | 4–6 d | High-risk parser deps audited or signed off; fresh coverage artifact recorded |
| **Gate 3 Exit:** Full parity across backends; escapes/UTF-16 lossless; schema validation airtight. | | | | |

### Phase 4 — Hardening, Documentation Sync & Mock Audit (Days 34–45) · **Gate 4 (Day 45)**
| Task | Findings | Deps | Effort | Acceptance Criteria |
|---|---|---|---|---|
| Fix high-value Mediums (`AUD-13` `repType` nil / `%WSP*;`, `AUD-16` global replay cap, `AUD-17` `pua.rs` OOM & calendar year bound, `AUD-14` 64-bit bool/zoned/layer checks) | `AUD-13`, `AUD-14`, `AUD-16`, `AUD-17` | Gate 3 | 4.5 d | All targeted tests pass (defer `AUD-15`/`AUD-18` only if schedule compresses) |
| Synchronize `PANIC_SAFETY.md`, `ARCHITECTURE.md`, `CONFORMANCE.md`, `UPSTREAM_TDML_DEFECTS.md`, `DEPENDENCY_AUDIT.md`, `OPERATIONAL_LIMITS.md`, inline comments; document `AUD-20` tradeoffs | `AUD-12`, `AUD-20` | Gate 3 | 1 d | Every claimed metric matches executed CI output |
| Full dry-run verification: clippy, fmt, deny, audit, vet, `no_std`, workspace tests, release JPEG, TDML (default + strict telemetry), DFDLSchemas, differential parity, fuzz smoke | All | Gate 3 | 1–2 d | Tag `audit-ready-v0.1.0-rc1`; handoff pack verified |
| **Gate 4 Exit (Day 45):** **Ready for audit** (with only documented, justified limitations). | | | | |

*(Post-audit backlog: `AUD-21` HIR/SIR unification, `TD-03` full `pest` replacement, `TD-04` hotspot decomposition, `AUD-18` public API tightening.)*
