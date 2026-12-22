# Multi-Domain Review Report — Independent Audit Phase 3 Remediation

- **Timestamp:** `2026-12-22 17:30:53 +0100` (`20261222_173053`)
- **Branch / Base Commit:** `chore/remove-unused-crates` (`af7a5dba7db54a1b9298641b097802d50af34972`, dirty working tree including concurrent Wave 2 crate extraction of `dfdl-sir` and `dfdl-kernel`, 23 workspace crates total)
- **Scope:** Phase 3 verification hardening, multi-backend differential parity, supply-chain boundary closure (`AUD-F18`, `AUD-F19`), and the live `DirectArenaParser` array-bounds parity defect uncovered by the new 27-schema differential parity suite.
- **Git commit status:** No commit created (per instructions).

---

## 1. Summary of Phase 3 Changes

| Finding / Item | Crate(s) / Files | Change Summary |
|---|---|---|
| `AUD-F18` (`jiff` boundary) | `crates/dfdl-kernel/Cargo.toml`, `crates/dfdl-kernel/src/shared/calendar/tz.rs` | Removed `"jiff/std"` from `dfdl-kernel`'s `std` feature so host `TZ`/`TZDIR` env and `/usr/share/zoneinfo` FS reads are disabled; kept bundled rearguard TZDB only. Added `MAX_IANA_TZ_NAME_BYTES = 64` and ASCII allowlist in `lookup_bundled_iana`, plus `lookup_bundled_iana_rejects_adversarial_inputs` unit test. |
| `AUD-F18` (`regex-syntax` boundary) | `crates/dfdl-regex/src/unicode.rs` | Added `MAX_UNICODE_PROP_NAME_BYTES = 64`, ASCII allowlist on property names in `resolve_unicode_property`, `MAX_REGEX_SYNTAX_SNIPPET_BYTES = 72`, and `regex_syntax::ParserBuilder::new().nest_limit(4)` in `resolve_regex_syntax_class`. Added `unicode_property_allowlist_and_bounds` unit test. |
| `AUD-F18` (`miniz_oxide` boundary) | `crates/dfdl-layers/src/gzip.rs` | Added upfront `MAX_GZIP_DECOMPRESSED_BYTES` caps in `try_deflate_raw` and `try_gzip_compress`, plus a zero-progress stall guard (`TDEFLStatus::Okay && bytes_in == 0 && bytes_out == 0`) inside the compression loop. Added `gzip_compress_roundtrip_levels_and_incompressible` unit test across empty/random payloads and levels `0..=9` plus clamped `255`. |
| `AUD-F18` (`cargo vet` closure) | `supply-chain/config.toml` | Added `[policy.dfdl-kernel]` and `[policy.dfdl-sir]` policies for Wave 2 extracted crates; updated exemption notes for `jiff`, `miniz_oxide`, `pest`, and `regex-syntax` to document verified Phase 2+3 boundary hardenings. `cargo vet --locked` passes cleanly (`29 fully audited, 82 exempted`). |
| `AUD-F19` (`error_match.rs` tightening) | `crates/dfdl-tests/src/tdml/error_match.rs` | Restricted Tier-0b (`Placeholder` / `????`) to normal DFDL error kinds (excluding `ImplementationLimit` and `InternalInvariant`). Tightened Tier-6 `zoned` and `textNumberPattern` bridges to require domain-specific diagnostic cues. Removed broad `"unable to parse xs:datetime"` match from `minValidYear`/`maxValidYear` and bare `"length"` match from `length-valid-restriction`/`length-minlength-maxlength`. Added unit tests verifying rejection of unrelated and cross-class errors. |
| `AUD-F19` (Multi-backend differential parity) | `crates/dfdl-tests/Cargo.toml`, `crates/dfdl-tests/tests/differential_backend_parity.rs`, `.github/workflows/ci.yml` | Added `differential_backend_parity.rs` exercising **27 multi-feature schemas** (**12 `PortableValidator`-eligible**, **8 `JitDecoder`/`JitEncoder`-eligible** across both `Standard` and `Aggressive` optimization levels, **950 total curated + PRNG vectors**) across `ParserEngine` (`force_general_exec = true`), `DirectArenaParser` (`parse_into_arena_checked`), `PortableValidator`, `JitDecoder`/`JitEncoder`, `UnparserEngine`, and `UnparserEngine::unparse_arena`. Added bit-exact `docs_bitwise_eq` (`NaN == NaN`, `-0.0 != +0.0`). Wired `differential-parity` job into CI. |
| **Live Parity Bug Caught & Fixed** | `crates/dfdl-parser/src/arena.rs` | `differential_backend_parity.rs` caught a real divergence on `21_var_occurs_expression v6` (truncated payload with `occursCount > max_array_occurrences`): `DirectArenaParser` checked `arena_check_array_bounds(count)` upfront (`ImplementationLimit`), whereas `ParserEngine` (`element/mod.rs:649`) checks per iteration (`Parse` EOF at `items[3]`). Aligned `arena_parse_complex_element`, `arena_parse_simple_element`, and the `arena_parse_fixed_binary_seq` entry gate to match `ParserEngine` per-iteration order. |
| `AUD-F19` (Fuzz targets & smoke) | `fuzz/Cargo.toml`, `fuzz/fuzz_targets/{fuzz_differential_parity.rs, fuzz_layers.rs, fuzz_regex.rs, fuzz_parser.rs}`, `crates/dfdl-tests/tests/fuzz_smoke.rs` | Added 6th fuzz target `fuzz_differential_parity.rs` (using `docs_bitwise_eq` and `thread_local!`). Fixed pre-existing Wave 2 drift in `fuzz_parser.rs` (`dfdl_core::schema` → `dfdl_sir`, `OnceLock` → `thread_local!`). Extended `fuzz_layers.rs` (`try_gzip_compress` round-trip + `jiff` TZ lookup) and `fuzz_regex.rs` (`resolve_unicode_property`). Added `fuzz_smoke_third_party_boundaries` and `fuzz_smoke_differential_parity` in `fuzz_smoke.rs` (7/7 passing, Clippy-clean). |
| `AUD-F19` (`scripts/coverage.sh` fix) | `scripts/coverage.sh` | Fixed format-specific `--output-dir` / `--output-path` flags, macOS bash 3.2 `set -u` empty array expansion (`${OUT_FLAGS[@]+"${OUT_FLAGS[@]}"}`), removed `--skip` omissions (`unit` skips TDML/`jpeg`; `all` skips `jpeg`), and fixed `conformance` mode to run `cargo llvm-cov clean --profraw-only`, `--no-report`, and `cargo llvm-cov report --release --ignore-filename-regex 'crates/dfdl-tests/'`. Captured fresh `unit` and pure `conformance` baselines. |

---

## 2. Multi-Domain Code Review

### 2.1 Rust Safety, Linting & `#![no_std]`
- **Status: Pass.** Zero compiler warnings and zero Clippy warnings under `cargo clippy --workspace --all-targets -- -D warnings`.
- Workspace panic-safety lints (`unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, `unreachable`, `indexing_slicing`, `arithmetic_side_effects`) satisfied across all production crates and newly added tests (`fuzz_smoke.rs` cleaned to use `buf.first_mut()` and `assert!`).
- All 16 `#![no_std]` core crates pass `cargo check --no-default-features` without `jiff/std`.
- All 6 libFuzzer targets in `fuzz/` compile cleanly (`cargo check --manifest-path fuzz/Cargo.toml`).

### 2.2 DFDL 1.0 Conformance & Backend Parity
- **Status: Pass.**
- Release Apache Daffodil TDML suite remains at **`4687` total: `4608` passed (98.3%), `79` xfailed (1.7%), `0` failed (0.0%)** even after tightening Tier-0b and Tier-6 bridges in `error_match.rs`.
- Multi-backend differential parity passed **27/27 schemas, 12 validator-eligible, 8 JIT-eligible (both `Standard` & `Aggressive`), 950 vectors** with zero divergences after fixing the `DirectArenaParser` vs `ParserEngine` array-bounds ordering bug.
- Bit-exact `docs_bitwise_eq` confirms IEEE-754 `NaN` and signed-zero parity across general and arena paths.

### 2.3 Security, Supply Chain & Fuzzing
- **Status: Pass (24h unattended fuzz soak noted below).**
- Removing `jiff/std` eliminates host environment/filesystem side channels (`TZ`, `TZDIR`, `/usr/share/zoneinfo`) in favor of the deterministic bundled rearguard TZDB, guarded by a 64-byte ASCII allowlist.
- `regex-syntax` calls are bounded by a 64-byte ASCII allowlist, 72-byte snippet cap, and `ParserBuilder::nest_limit(4)`.
- `miniz_oxide` unparse compression enforces upfront `MAX_GZIP_DECOMPRESSED_BYTES` limits, heap-boxed `CompressorOxide`, fallible `try_reserve_exact`, and a zero-progress stall guard.
- `cargo vet --locked` passes cleanly (`29 fully audited, 82 exempted`) with explicit policies for `dfdl-kernel` and `dfdl-sir`.
- **Note on Gate 3 continuous fuzzing:** All 6 fuzz targets compile cleanly and deterministic smoke + differential parity tests pass (`fuzz_smoke`: 7/7, `differential_backend_parity`: 950 vectors). An unattended 24-hour continuous `cargo fuzz` soak campaign is not executed inside this interactive session and should be scheduled on a dedicated CI/fuzz runner.

### 2.4 Test Reliability & Fresh Coverage Baseline (`cargo-llvm-cov 0.8.7`)
- **Status: Pass.**
- `scripts/coverage.sh` now cleanly separates `unit` and pure `conformance` `.profraw` profiles (preventing stale-profile merging caught during Phase 3 verification).

| Coverage Mode | Regions | Functions | Lines |
|---|---|---|---|
| **Unit** (`./scripts/coverage.sh unit`, `--workspace --skip test_apache_daffodil_official_tdml_suite --skip test_dfdlschema_jpeg`) | **78.24%** (`187,237` total, `40,741` missed) | **79.78%** (`8,230` total, `1,664` missed) | **77.67%** (`124,660` total, `27,840` missed) |
| **Conformance (pure)** (`./scripts/coverage.sh conformance`, 4,687 TDML tests, `--release`) | **61.73%** (`154,066` total, `58,964` missed) | **62.56%** (`7,059` total, `2,643` missed) | **61.16%** (`104,900` total, `40,744` missed) |

---

## 3. Executed Verification Gates

| Gate Command | Result | Exact Measured Output |
|---|---|---|
| `cargo fmt --all -- --check` | **PASS** | Exit `0` (`FMT_RC=0`) |
| `cargo clippy --workspace --all-targets -- -D warnings` | **PASS** | Exit `0` (`CLIPPY_RC=0`, 0 warnings) |
| `cargo deny check licenses bans sources` | **PASS** | Exit `0` (`DENY_RC=0`: `bans ok, licenses ok, sources ok`) |
| `cargo vet --locked` | **PASS** | Exit `0` (`VET_RC=0`: `Vetting Succeeded (29 fully audited, 82 exempted)`) |
| `cargo check --no-default-features` (16 core crates) | **PASS** | Exit `0` (`NOSTD_RC=0`) |
| `cargo check --manifest-path fuzz/Cargo.toml` (6 fuzz targets) | **PASS** | Exit `0` (`FUZZ_RC=0`) |
| `cargo test --workspace -- --skip test_apache_daffodil_official_tdml_suite --skip test_dfdlschema_jpeg` | **PASS** | Exit `0` (`WS_RC=0`) — 77 test binaries: **`1360` passed, `0` failed, `9` ignored, `4` filtered** |
| `cargo test -p dfdl-tests --test fuzz_smoke -- --nocapture` *(re-run after Clippy fix)* | **PASS** | Exit `0` (`SMOKE_RC=0`): **`7` passed, `0` failed** |
| `cargo test -p dfdl-tests --test differential_backend_parity --test fast_path_differential_parity -- --nocapture` | **PASS** | Exit `0` (`PARITY_RC=0`): **`27` schemas, `12` validator-eligible, `8` JIT-eligible, `950` vectors**; `fast_path_differential_parity`: **`18/18` passed** |
| `cargo test --release -p dfdl-tests tests::tdml_core::test_apache_daffodil_official_tdml_suite -- --exact --nocapture` | **PASS** | Exit `0` (`TDML_RC=0`) — 190 discovered, 188 executed, 2 known malformed skipped, **`4687` total: `4608` passed (98.3%), `79` xfailed (1.7%), `0` failed (0.0%)** in `8.45s` |
| `./scripts/coverage.sh unit` | **PASS** | Exit `0` (`UNIT_COV_RC=0`): `78.24%` regions / `79.78%` functions / `77.67%` lines |
| `./scripts/coverage.sh conformance` | **PASS** | Exit `0` (`CONF_COV_RC=0`): `61.73%` regions / `62.56%` functions / `61.16%` lines |

*(Note: `fuzz_smoke.rs` was edited after `WS_RC=0` solely to fix 2 Clippy lints (`buf.first_mut()` and `assert!`), then re-verified with `fmt`, `clippy --workspace --all-targets -- -D warnings`, and `cargo test -p dfdl-tests --test fuzz_smoke`.)*

---

## 4. Known Pre-Existing Issues Outside Phase 3 Scope

1. **`test_dfdlschema_jpeg` (`JPEG-main::IMG_2308`):** Still hits the concurrent Wave 2 `131072`-entry regex undo cap in `crates/dfdl-regex/src/vm.rs:107` (`JPEG` 6/6 passes as verified in Phase 2).
2. **`cargo deny check advisories`:** Fails locally under `cargo-deny 0.18.5` due to `unsupported CVSS version: 4.0` when parsing `RUSTSEC-2026-0073.md`. Requires upgrading `cargo-deny` in the local/CI environment.
3. **24-hour continuous `cargo fuzz` soak (Gate 3):** Deferred to a dedicated CI/fuzzing runner; all 6 libFuzzer targets compile cleanly and deterministic smoke tests pass.
