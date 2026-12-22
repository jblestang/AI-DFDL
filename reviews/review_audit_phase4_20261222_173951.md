# Multi-Domain Review Report — Independent Audit Phase 4 (Final Pre-Audit Gate)

- **Timestamp:** `2026-12-22 17:39:51 +0100` (`20261222_173951`)
- **Branch / Base Commit:** `chore/remove-unused-crates` (`af7a5dba7db54a1b9298641b097802d50af34972`, dirty working tree including concurrent Wave 2 crate extraction of `dfdl-sir` and `dfdl-kernel`, 23 workspace crates total)
- **Scope:** Phase 4 documentation reconciliation, Operational Sizing & Limits Guide (`AUD-F21`), repository hygiene (`AUD-F22`), decomposition of the top 2 monoliths (`TD-03`), full pre-audit dry run across all CI checks, `TDML_STRICT_PROPS=1` telemetry snapshot, and `graft build`.
- **Git commit / tag status:** No commit or tag created (per instructions — ready for clean commit/tag by the repository owner).

---

## 1. Summary of Phase 4 Changes

| Item / Finding | File(s) | Change Summary |
|---|---|---|
| `AUD-F21` (Operational Sizing & Limits Guide) | `OPERATIONAL_LIMITS.md` *(new)* | Documented slice-only in-memory I/O sizing formula (`input + infoset/arena + min(input, max_backtrack_bytes) + output + schema`), `DirectArenaParser <= 64B` stack invariant, root `<xs:choice>` forward-OVC suspension limitation, 38-digit `xs:decimal` arithmetic cap, complete `ResourceLimits` table (9 fields), all parser/codec/third-party boundary caps, and error classification guarantees. |
| `AUD-F22` (Documentation reconciliation) | `CONFORMANCE.md`, `ARCHITECTURE.md`, `SPEC_MAPPING.md`, `DEPENDENCY_AUDIT.md`, `crates/dfdl-core/src/lib.rs`, `crates/dfdl-tests/UPSTREAM_TDML_DEFECTS.md` | Fixed stale paths (`numbers.rs` → `numbers/mod.rs`, Wave 2 `dfdl-sir` / `dfdl-kernel` paths across `SPEC_MAPPING.md` & `DEPENDENCY_AUDIT.md`), updated `cargo vet` counts (`29 fully audited, 82 exempted`), updated TDML counts (`4,687` total: `4,608` passed = `98.3%`, `79` xfailed = `1.7%`, `0` failed), added Mandatory vs Optional vs Extension vs Documented Limitations table to `CONFORMANCE.md`, updated `fuzz/` to 6 targets, documented Phase 1–3 tunables and boundary hardenings, corrected `dfdl-core::expr` doc comment, and documented the 3 Phase 2 quarantine entries (`TestEndOfParentNYIComplexTypes`, `TestEndOfParentNYISimpleTypes`, `dateCalendarCenturyStart`, plus `test_sep_evdp_1`). |
| `AUD-F22` (Repository hygiene) | `.gitignore`, `coverage_analysis_20261013_071500.md` *(deleted)*, `reviews/` *(pruned)* | Added `GFD.240.pdf` to `.gitignore` (`*.pcap` already ignored). Removed obsolete root file `coverage_analysis_20261013_071500.md`. Pruned `398` obsolete historical review logs from `reviews/` (`403 -> 5` retained active 2026-12-22 reports, plus this report = `6`). |
| `TD-03` (Monolith decomposition) | `crates/dfdl-schema/src/compiler/lower/element/validation/rep_type_and_facets.rs`, `crates/dfdl-unparser/src/groups/unordered.rs` | Decomposed both top monoliths with zero behavioral change, zero `#[allow(clippy::too_many_arguments)]`, and preserved rustdoc/inline comments (see §2.4 metrics). |

---

## 2. Multi-Domain Pre-Audit Review

### 2.1 Rust Safety, Linting & `#![no_std]`
- **Status: Pass.** Zero compiler warnings and zero Clippy warnings under `cargo clippy --workspace --all-targets -- -D warnings` (after silencing 2 unused destructuring bindings `parent_props: _`, `effective_elem_props: _` in `rep_type_and_facets.rs:341-342`).
- All 16 `#![no_std]` core crates pass `cargo check --no-default-features` without `jiff/std`.
- All 6 libFuzzer targets pass `cargo check --manifest-path fuzz/Cargo.toml`.

### 2.2 DFDL 1.0 Conformance & Verification Parity
- **Status: Pass.**
- **Apache Daffodil Official TDML (default):** `190` discovered, `188` executed, `2` malformed skipped — **`4,687` total: `4,608` passed (`98.3%`), `79` xfailed (`1.7%`), `0` failed (`0.0%`)** in `8.63s`.
- **Advisory `TDML_STRICT_PROPS=1` telemetry snapshot:** **`4,687` total: `4,515` passed (`96.3%`), `78` xfailed (`1.7%`), `94` failed (`2.0%`)** in `8.55s` (legacy upstream Daffodil TDML schemas omit Appendix G mandatory properties; `ogf_dfdl10_conformance` passes **`9/9`** under `StrictDfdl10`).
- **Multi-backend differential parity:** **`27` schemas, `12` validator-eligible, `8` JIT-eligible (`Standard` & `Aggressive`), `950` vectors** (`0` divergences), plus `fast_path_differential_parity` **`18/18` passed**.
- **Deterministic fuzz smoke:** **`7/7` passed**.

### 2.3 Security & Supply Chain
- **Status: Pass.**
- `cargo audit --deny warnings`: **0 vulnerabilities** across **134** crate dependencies (`1,683` advisories loaded).
- `cargo deny check licenses bans sources`: **`bans ok, licenses ok, sources ok`**.
- `cargo vet --locked`: **`Vetting Succeeded (29 fully audited, 82 exempted)`**.
- Third-party boundaries hardened and documented across `pest`, `miniz_oxide`, `regex-syntax`, and `jiff` (host `TZ`/`TZDIR`/`/usr/share/zoneinfo` FS reads removed).

### 2.4 Maintainability & Monolith Decomposition Metrics (`TD-03`)

| Function / File | Before Decomposition | After Decomposition |
|---|---|---|
| `rep_type_and_facets.rs::validate_rep_type_and_facets_resolved` | **1,042 LOC** (`L329-L1370`) | **48 LOC** orchestrator (`L329-L376`) calling `resolve_and_inherit_rep_type` (`330` LOC), `emit_element_property_warnings` (`353` LOC), `apply_builtin_integer_facets_and_repr_alignment` (`105` LOC), and `validate_prefixed_and_implicit_lengths` (`259` LOC) |
| `unparser/src/groups/unordered.rs::unparse_unordered_sequence_members_with_counts` | **968 LOC** (`L471-L1438`) | **31 LOC** orchestrator (`L483-L513`) using `UnorderedRunState<'b>` calling `unparse_unordered_phase1_children` (`471` LOC) and `unparse_unordered_phase2_missing_members` (`515` LOC) |

Context graph refreshed cleanly via `graft build` (`GRAFT_RC=0`).

---

## 3. Full 4-Phase Audit Closure Summary (`AUD-F01`–`AUD-F22`)

| Phase | Findings Closed | Key Outcomes |
|---|---|---|
| **Phase 1** ([report](review_audit_phase1_20261222_163349.md)) | `AUD-F01`, `AUD-F02`, `AUD-F03`, `AUD-F04`, `AUD-F05`, `AUD-F06`, `AUD-F08`, `AUD-F11`, `AUD-F13`, `AUD-F15` | Fixed `DirectArenaParser`/`Unparser` alignment, `bitOrder`, depth, cycles, `.` discriminator, wire-driven OOM/IVC bounds, fatal error preservation, `cargo fmt` & `publish = false`. |
| **Phase 2** ([report](review_audit_phase2_20261222_171103.md)) | `AUD-F07`, `AUD-F09`, `AUD-F10`, `AUD-F10b`, `AUD-F12`, `AUD-F14`, `AUD-F16`, `AUD-F17`, `AUD-F19` (partial), `AUD-F20` | Removed Daffodil limitation shims, added normative §12.3.7 `endOfParent`, unified `calendarCenturyStart` with `reference_year`, added `utf16Width="fixed"` PUA lone-surrogate mapping, enforced `ResourceLimits` (incl. `max_regex_steps`), fixed `ValidatorPlan` nested choices, `DfdlValue::bitwise_eq`, `StrictDfdl10`, double-sign floats & decimal `idiv`, and `unordered.rs` `!is_scalar` gate. |
| **Phase 3** ([report](review_audit_phase3_20261222_173053.md)) | `AUD-F18`, `AUD-F19` (+ live `DirectArenaParser` parity bug) | Removed `jiff/std`, hardened `regex-syntax` & `miniz_oxide`, passed `cargo vet --locked`, tightened `error_match.rs`, added 27-schema/950-vector differential parity suite + CI job + 6th fuzz target, aligned `DirectArenaParser` per-iteration array bounds, fixed `coverage.sh` & captured fresh `llvm-cov` baseline. |
| **Phase 4** *(this report)* | `AUD-F21`, `AUD-F22`, `TD-03` | Created `OPERATIONAL_LIMITS.md`, reconciled all root/crate docs, pruned `398` obsolete review logs & stale coverage file, updated `.gitignore`, decomposed top 2 monoliths, executed full pre-audit dry run & `TDML_STRICT_PROPS=1` telemetry. |

---

## 4. Executed Pre-Audit Dry-Run Gates

| Gate Command | Result | Exact Measured Output |
|---|---|---|
| `cargo fmt --all -- --check` | **PASS** | Exit `0` (`FMT_RC=0`) |
| `cargo clippy --workspace --all-targets -- -D warnings` | **PASS** | Exit `0` (`CLIPPY_RC=0`, `0` warnings) |
| `cargo audit --deny warnings` | **PASS** | Exit `0` (`AUDIT_RC=0`: `0` vulnerabilities, `134` crates, `1,683` advisories) |
| `cargo deny check licenses bans sources` | **PASS** | Exit `0` (`DENY_RC=0`: `bans ok, licenses ok, sources ok`) |
| `cargo vet --locked` | **PASS** | Exit `0` (`VET_RC=0`: `29 fully audited, 82 exempted`) |
| `cargo check --no-default-features` (16 core crates) | **PASS** | Exit `0` (`NOSTD_RC=0`) |
| `cargo check --manifest-path fuzz/Cargo.toml` (6 targets) | **PASS** | Exit `0` (`FUZZ_RC=0`) |
| `cargo test --workspace -- --skip test_apache_daffodil_official_tdml_suite --skip test_dfdlschema_jpeg` | **PASS** | Exit `0` (`WS_RC=0`) — 77 binaries: **`1360` passed, `0` failed, `9` ignored, `4` filtered** |
| `cargo test -p dfdl-tests --test differential_backend_parity --test fast_path_differential_parity` | **PASS** | Exit `0` (`PARITY_RC=0`): **`27` schemas, `12` validator, `8` JIT, `950` vectors**; `fast_path_differential_parity`: **`18/18` passed** |
| `cargo test -p dfdl-tests --test fuzz_smoke` | **PASS** | Exit `0` (`SMOKE_RC=0`): **`7/7` passed** |
| `cargo test -p dfdl-tests ogf_dfdl10_conformance` | **PASS** | Exit `0` (`OGF_RC=0`): **`9/9` passed** (`StrictDfdl10`) |
| `cargo test -p dfdl-schema --lib` *(post-clippy fix)* | **PASS** | Exit `0`: **`203/203` passed** |
| `cargo test --release -p dfdl-tests tests::tdml_core::test_apache_daffodil_official_tdml_suite -- --exact --nocapture` | **PASS** | Exit `0` (`TDML_RC=0`): **`4,687` total: `4,608` passed (`98.3%`), `79` xfailed (`1.7%`), `0` failed (`0.0%`)** in `8.63s` |
| `TDML_STRICT_PROPS=1 cargo test --release -p dfdl-tests tests::tdml_core::test_apache_daffodil_official_tdml_suite -- --exact --nocapture` | **Telemetry** | Exit `101`: **`4,687` total: `4,515` passed (`96.3%`), `78` xfailed (`1.7%`), `94` failed (`2.0%`)** in `8.55s` |
| `graft build` | **PASS** | Exit `0` (`GRAFT_RC=0`) |

---

## 5. Remaining Pre-Existing / Post-Audit Items

1. **Clean release commit & tag:** Working tree remains intentionally uncommitted per instructions; commit and tag a clean release candidate SHA before handing off to external auditors.
2. **`test_dfdlschema_jpeg` (`JPEG-main::IMG_2308`):** Pre-existing concurrent Wave 2 `131072`-entry regex undo cap in `crates/dfdl-regex/src/vm.rs:107` (`JPEG` 6/6 passes).
3. **`cargo deny check advisories`:** Local `cargo-deny 0.18.5` lacks CVSS 4.0 support for `RUSTSEC-2026-0073.md` (`cargo audit 0.23.0` passes with 0 advisories).
4. **Bare-metal `thumbv7m-none-eabi` target:** Not installed locally; verified on host `--no-default-features` and wired in CI.
5. **24-hour continuous `cargo fuzz` soak & post-audit roadmap:** Schedule unattended 24h fuzz campaign on a dedicated runner; ring-buffered streaming `ByteSource` and generalized choice suspensions remain post-audit enhancements.
