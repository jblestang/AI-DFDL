# Multi-Domain Code Review — TDML Conformance Remediation (Phases 1–4)

**Date:** 2026-12-01 04:27:30 CET  
**Baseline Audit:** [`reviews/review_tdml_expert_audit_20261130_231356.md`](file:///Users/jean-baptiste/AI-DFDL/reviews/review_tdml_expert_audit_20261130_231356.md)  
**Domains Reviewed:** TDML Conformance · DFDL v1.0 Specification · Rust / `#![no_std]` Engineering · Performance · Safety & Security  

---

## Executive Summary

All four phases of the TDML conformance remediation roadmap (`P0-1..P0-5`, `P1-1..P1-6`, `P2-1..P2-3`) have been completed, verified against both the full workspace and all external schema/Daffodil TDML corpora, and checked under `#![no_std]` and `-D warnings`:

- **4,687 / 4,687** unique Apache Daffodil TDML test cases executed (**4,645 passed (99.1%)**, **42 upstream-defect `xfailed` (0.9%)**, **0 failed (0.0%)**) across **188 executed suites** (190 discovered, 2 known malformed upstream files explicitly skipped).
- **26 / 26** active `test_tdml_*` & `test_dfdlschema_*` suites passed (**0 failed**, **2 upstream-ignored** `gps_sps` & `pcap2`).
- **35 / 35** unit tests in [`tdml::tests`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/tests.rs) passed.
- **0 warnings** under `cargo clippy --workspace --all-targets -- -D warnings`, `#![no_std]` check passed (`dfdl-core --no-default-features`), and all non-`dfdl-tests` workspace unit + doc tests passed.

---

## Domain Reviews

### 1. TDML Conformance Domain (OGF DFDL Appendix F & Apache Daffodil TDML)

| Audit Item | Resolution Implemented | Verification |
| :--- | :--- | :--- |
| **P1-3 / P1-5 / P1-6 (Phase 1)** | Enforced `total_failed == 0`, zero IO/XML skip tolerance outside the 2 explicit upstream malformed files, `xfailed` accounting separated from `passed`, empty expected infoset rejection, and missing external infoset error reporting. | Verified via [`tdml_core.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tests/tdml_core.rs#L887-L947) and [`tests.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/tests.rs#L1012-L1080). |
| **P0-1 / P0-3 / P0-4 / P1-1 (Phase 2)** | Parsed `match="all"\|"any"` (default `all`), `defaultValidation`, `<tdml:warnings>`, and `ignoreUnexpectedWarnings`; removed the schema-compilation auto-pass for `"Parse Error"` tests; tightened [`error_match.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/error_match.rs); enforced dual `<tdml:infoset>` + `<tdml:validationErrors>` verification on all 90+ validation tests. | Verified in [`runner.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs) & [`tests.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/tests.rs#L1136-L1249). |
| **P0-2 / P1-2 / P2-1 (Phase 3)** | Executed mandatory `onePass`, `twoPass`, and `threePass` round-trips for both parser and unparser test cases using exact bit counts via [`bitstreams_equal`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L602-L640); hardened hex/bit document part parsing and full DFDL character/byte entities in [`document.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/document.rs). | Verified bit-exact across 4,687 Daffodil + 25 external schema suites + [`tests.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/tests.rs#L1250-L1372). |
| **P0-5 / P1-4 / P2-2 / P2-3 (Phase 4)** | Removed `ex`/`tns` pre-seeding in [`parse_infoset_xml`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L480-L650); added [`verify_infoset_with_schema`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L22-L73) verifying `DfdlValue::simple_type()` and strict `actual.name.namespace == schema` at every element; enforced strict expected-vs-actual namespaces when `schema.is_none() \|\| rootNS.is_some()`; removed `is_float_lexical` on strings (`f32` `1e-6`, `f64` `1e-14`); preserved strict `&#xD;` checking while retaining XML 1.0 §2.11 LF normalization only when expected XML has no CR; made `ElementState` match exhaustive; isolated [`parser.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/parser.rs#L254-L990) states (`in_infoset`, `defineSchema`, `defineConfig`) with attribute escaping & custom `targetNamespace`; parsed `rootNS` & `ignoreCase`; deleted 6 duplicate root `.tdml` files. | Verified across all suites & [`tests.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/tests.rs#L1375-L1579). |

**Minor Observation (Non-Blocking):**  
Standard Daffodil TDML shorthand expected infosets (104+ Daffodil cases + 4 external `dfdl_schemas` cases) omit prefixes on qualified children or carry legacy prefix discrepancies (`<sl:ESXi>` vs unqualified local `ESXi`, `<message_security_group_with_PI>` vs `ms2045:message_security_group_with_PI`). Checking **actual-vs-schema** namespaces strictly on every node while reserving **expected-vs-actual** namespace checks for standalone DOM assertions and `rootNS`-pinned tests catches genuine engine namespace bugs without fabricating false failures on upstream fixtures.

---

### 2. DFDL v1.0 Specification Domain

Executing strict schema-typed infoset verification (`P0-5`), mandatory round-trips (`P0-2`), and bit-exact unparser checks (`P1-2`) surfaced real DFDL engine defects that were resolved at their root causes:

- **Binary `xs:decimal` / `xs:integer` Infoset Typing ([`binary.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L824-L838)):** Removed early returns that emitted `Int`/`Long`/`UnsignedInt`/`UnsignedLong` when `binaryDecimalVirtualPoint == 0`, ensuring `DfdlSimpleType::Decimal` consistently produces `DfdlValue::Decimal`.
- **Float/Double-to-Integer IVC Coercion ([`coercion.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/coercion.rs#L257-L300), [`coerce_float_to_int`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/coercion.rs#L610-L645)):** Added finite float/double coercion into signed/unsigned XSD integers (`i8..i64`, `u8..u64`) with IEEE 754 exact boundary checks (e.g., `-2^63..2^63` for `xs:long`, `0..2^64` for `xs:unsignedLong`), resolving `InputValueCalc_UnsignedLong_From_Double` and `if01`.
- **Unparser Fidelity (Phase 3):** Fixed scalar `occursIndex` preservation ([`groups.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs)), `nilValueDelimiterPolicy` gating and Mandatory Text Alignment for delimiters ([`unparser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs)), uniform low-`rem_bits` bit-fill padding ([`framing.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs)), packed calendar odd-nibble leading zero stripping ([`binary.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs)), implicit timezone matching and MSBF sub-byte unparsing ([`text.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/text.rs)), chameleon `<dfdl:format>` document scoping in [`dfdl-schema`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/xsd_ast.rs), and OVC propagation during suspensions.

**Spec Alignment Note:**  
`canonical_decimal_str` ([`infoset.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L151-L176)) follows XSD 1.0 §3.2.3.2 canonical decimal rules, and `normalize_calendar_millis` ([`infoset.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L178-L207)) intentionally truncates sub-millisecond fractional digits to match Daffodil `DAFFODIL-3086` (`datetimemicroseconds_01`/`02`).

---

### 3. Rust / `#![no_std]` Engineering Domain

- **Core Crate Discipline:** `crates/dfdl-core` compiles cleanly with `--no-default-features` (`#![no_std]` + `alloc`), honoring `#![deny(clippy::unwrap_used)]`, `#![deny(clippy::arithmetic_side_effects)]`, and `-D clippy::unreachable` (`coerce_float_to_int` uses explicit `range.contains(&v).then_some(...)` and separate `Double`/`Float` arms rather than `unreachable!()`).
- **Clippy Cleanliness:** `cargo clippy --workspace --all-targets -- -D warnings` passes with zero warnings across all targets (including `#[cfg(test)]` scoping on test-only `verify_infoset`, collapsed conditionals in `parser.rs`, and `.first()`/`.get()` indexing safety in `tests.rs`).
- **Maintainability:** Recursive schema child traversal (`collect_child_term_candidates`) handles `Sequence`, `Choice`, and `GroupRef` uniformly with a depth limit (`depth > 64`) preventing stack overflow on cyclic schema definitions.

---

### 4. Performance Domain

- **TDML Execution Throughput:** Full 188-suite (4,687 test cases) release execution—now performing full `onePass`/`twoPass`/`threePass` unparse + re-parse verification and recursive schema/type traversal on passing cases—completes in **7.46s**.
- **Single-Pass Parsing:** `TdmlTestSuite::parse_xml` processes embedded schemas, configs, document parts, and infoset reconstruction in a single streaming `XmlReader` pass with O(1) depth/state flag branching (`in_infoset`, `current_schema_name`, `current_config_name`).

---

### 5. Safety & Security Domain

- **Diagnostic & Variable Integrity:** External variable failures (`set_external_variable`) propagate in both Pass 1 and round-trip paths rather than being ignored with `let _ = ...`. Invalid hex/bits tokens in `document.rs` fail cleanly instead of being silently skipped.
- **XML State Isolation & Escaping:** Embedded infosets containing markup tags matching TDML elements (`<error>`, `<warning>`, `<document>`, `<schema>`, `<bind>`) cannot hijack TDML parser state; attribute values and namespace URIs are escaped (`&`, `<`, `>`, `"`, `\r`, `\n`, `\t`), and raw `\r` character data is encoded as `&#xD;` across Pass-2 re-parsing. DTD/DOCTYPE rejection remains enforced (`infosetFileMustNotHaveDocType`).
- **Workspace Hygiene:** Zero modifications to `crates/dfdl-jit/` during this remediation; 6 duplicate root `.tdml` files removed; all temporary `/tmp/tdml_*.log` files deleted; Graft context graph rebuilt (`graft build`).

---

## Final Verification Matrix

| Check | Command | Outcome |
| :--- | :--- | :--- |
| 1. `no_std` check | `cargo check -p dfdl-core --no-default-features` | **PASSED** (`0` errors) |
| 2. Workspace unit + doc tests | `cargo test --workspace --exclude dfdl-tests` | **PASSED** (`dfdl-core`: 346/346, `dfdl-schema`: 134/134, `dfdl-benchmark`: 16/16, `dfdl-payload-generator`: 20/20, `dfdl-xml`: 9/9, doc-tests: 4/4, all remaining crates 0 failures) |
| 3. Strict clippy lints | `cargo clippy --workspace --all-targets -- -D warnings` | **PASSED** (`0` warnings across all workspace targets) |
| 4. External schemas & `test_tdml_*` | `cargo test --release -p dfdl-tests --lib -- test_tdml_ test_dfdlschema` | **PASSED** (`26 passed; 0 failed; 2 ignored` — JPEG, PNG, PCAP, Syslog, MIL-STD-2045, BMP, GIF, CSV, NTP, MagVar, FakeTDL, EthernetIP, TcpMessage, EnvelopePayload) |
| 5. Apache Daffodil TDML suite | `TDML_DEBUG=1 cargo test --release -p dfdl-tests --lib -- test_apache_daffodil_official_tdml_suite --nocapture` | **PASSED** (`3 passed; 0 failed`; `4,645` passed, `42` `xfailed`, `0` failed out of `4,687` cases) |
| 6. `tdml::tests` unit suite | `cargo test --release -p dfdl-tests --lib -- tdml::tests` | **PASSED** (`35 passed; 0 failed`) |
| 7. Context graph sync | `graft build` | **PASSED** (262 files indexed cleanly) |
