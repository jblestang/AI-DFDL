# Multi-Domain Review Report — Independent Audit Phase 1 Remediation

- **Timestamp:** `2026-12-22 16:33:49 +0100` (`20261222_163349`)
- **Branch / Base Commit:** `chore/remove-unused-crates` (`af7a5dba7db54a1b9298641b097802d50af34972`, dirty working tree including concurrent Wave 2 crate extraction of `dfdl-sir` and `dfdl-kernel`, 23 workspace crates total)
- **Scope:** Phase 1 remediation (`AUD-F01`, `AUD-F02`, `AUD-F03`, `AUD-F04`, `AUD-F05`, `AUD-F06`, `AUD-F08`, `AUD-F11`, `AUD-F13`, `AUD-F15`) plus regression tests and verification gates.
- **Git commit status:** No commit created (per instructions).

---

## 1. Summary of Phase 1 Changes

| Finding(s) | Crate(s) / Files | Change Summary |
|---|---|---|
| `AUD-F11` | `crates/dfdl-kernel/src/shared/calendar/tz.rs`, 22 workspace crate `Cargo.toml` files | Formatted `tz.rs` via `cargo fmt --all`; added `publish = false` under `[package]` in all 22 workspace crates that lacked it so `cargo deny check licenses bans sources` passes cleanly. |
| `AUD-F01`, `AUD-F02`, `AUD-F05`, `AUD-F13` | `crates/dfdl-sir/src/semantic/arena_eligibility.rs`, `crates/dfdl-parser/src/arena.rs` | Replaced single-color visited mask with two-color (`visiting` + `visited`) cycle detection in `StackVisited` so cyclic graphs return `false` while DAG sharing stays allowed. Packed `current_nesting_depth: u16` and `max_nesting_depth: u16` into `DirectArenaParser` padding (`size_of::<DirectArenaParser>() <= 64`, enforced by unit test). Added `arena_apply_left_framing` (align before switching `bitOrder`). Entered `arena_parse_fixed_binary_seq` only when `!force_general_exec` and aligned to `fb.required_alignment_bits` (removed bogus entry `skip_bits`). Updated `.` pattern discriminator loop to treat non-fatal errors (e.g., malformed UTF-8) as array terminator when `parsed_count >= min_occurs` while propagating fatal errors. |
| `AUD-F01`, `AUD-F02`, `AUD-F06`, `AUD-F15` | `crates/dfdl-unparser/src/arena.rs`, `crates/dfdl-unparser/src/groups/unordered.rs` | Added `arena_apply_left_framing` (align before `ensure_bit_order`), fixed-binary alignment entry guard (removed bogus entry padding), empty `<xs:choice/>` no-op (`Ok(())`), `bit_order` restore before `write_fill_padding`, and unbounded matching for `occursCountKind="expression"` arrays with `push_arena_occurs_validation`. Restored ordered/unordered/arena parity for `P1-32` / `UnparseArrayExpressionConstant.tdml::exprReqAbsentArray_01`: `count == 0 && minOccurs > 0` returns `DFDLErrorKind::Unparse`, while `0 < count < minOccurs` and `count > maxOccurs` succeed under `ValidationMode::Off` and record soft `Validation` diagnostics under `Limited`/`Full`. |
| `AUD-F04` | `crates/dfdl-parser/src/binary.rs`, `crates/dfdl-parser/src/text/read_payload.rs`, `crates/dfdl-parser/src/element/mod.rs` | Added `available_bits()` bounds checks and capped `Vec::with_capacity(...min(1024))` on wire-driven binary/text reads; used `checked_mul` and `try_push` in `read_payload.rs`. Added `max_occurs_bounds` and `limits.check_array_occurrences(target_occurs)` guards returning `ImplementationLimit` before the IVC / non-represented occurrence loop in `parse_separators_none_element`. |
| `AUD-F03`, `AUD-F08` | `crates/dfdl-parser/src/lib.rs`, `element/occurrence/{ivc,mod,nil,complex}.rs`, `element/{mod,unordered}.rs`, `delimiters/scanning.rs`, `element/checks/{asserts,length}.rs`, `crates/dfdl-validator/src/engine.rs` | Added `preserve_fatal_or_parse` and `try_peek_literal_delimiter`. Preserved fatal errors (`ImplementationLimit`, non-backtrackable `SchemaDefinition`) across IVC, delimiter/terminator peeking, UTF-8/UTF-16 decoding, unordered probing, and fallback `DfdlRegex::with_options` compilation (`NestingLimitExceeded | CompilationFailed => ImplementationLimit`, else `SchemaDefinition`). Added `ProcessingFailureKind::ImplementationLimit` and `map_slot_error_kind` in `dfdl-validator`. |
| Regression Tests | `crates/dfdl-tests/tests/fast_path_differential_parity.rs`, `crates/dfdl-validator/src/tests.rs`, `crates/dfdl-parser/src/arena.rs` | Added targeted tests covering `AUD-F01`, `AUD-F02`, `AUD-F03`, `AUD-F04`, `AUD-F05`, `AUD-F06`, `AUD-F08`, `AUD-F13`, `AUD-F15`, and `DirectArenaParser` size invariant (`<= 64` bytes). |

---

## 2. Multi-Domain Code Review

### 2.1 Rust Safety, Linting & `#![no_std]`
- **Status: Pass.** Zero compiler warnings and zero Clippy warnings under `cargo clippy --workspace --all-targets -- -D warnings`.
- Workspace panic-safety lints (`unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, `unreachable`, `indexing_slicing`, `arithmetic_side_effects`) remain satisfied in all production crates.
- All 16 `#![no_std]` core crates pass `cargo check --no-default-features` (`dfdl-encodings`, `dfdl-xml`, `dfdl-regex`, `dfdl-types`, `dfdl-io`, `dfdl-infoset`, `dfdl-core`, `dfdl-sir`, `dfdl-kernel`, `dfdl-expression`, `dfdl-hir`, `dfdl-parser`, `dfdl-unparser`, `dfdl-validator`, `dfdl-schema`, `dfdl-layers`).
- `DirectArenaParser` retains its `<= 64`-byte stack footprint (`test_direct_arena_parser_size_within_64_bytes` passed).
- `arena_dot_pattern_matches` uses fixed `[u8; 4]` stack staging with `.first_mut()` instead of indexing and rolls back on bit-unaligned peeks.

### 2.2 DFDL 1.0 Conformance & TDML Parity
- **Status: Pass (with documented `P1-32` nuance).**
- Left framing order (`alignment` before `bitOrder` switch) now matches DFDL 1.0 §11.3/§11.4/§12 across both `DirectArenaParser` and `DirectArenaUnparser`.
- Fixed-binary fast paths no longer fabricate entry alignment padding (`AUD-F01`).
- **Documented `P1-32` / `AUD-F15` parity resolution:** During verification, `test_exclusions_reassessment_fixes` (`crates/dfdl-tests/tests/unparser_escapes_nils_and_scalars.rs:1180`) caught that removing `(is_expr_ock && cnt == 0)` from `unordered.rs` diverged from `crates/dfdl-unparser/src/lib.rs:2154` and `UnparseArrayExpressionConstant.tdml::exprReqAbsentArray_01`. All three paths (`lib.rs`, `unordered.rs`, and `DirectArenaUnparser`) now agree: `count == 0 && minOccurs > 0` fails with `DFDLErrorKind::Unparse`, whereas `0 < count < minOccurs` and `count > maxOccurs` are validation-only diagnostics.
- **Follow-up observation (Phase 2 candidate, non-blocking):** In `crates/dfdl-unparser/src/groups/unordered.rs:992`, `is_expr_ock` is checked without verifying `!is_scalar` (i.e. `minOccurs != 1 || maxOccurs != Some(1)`), whereas `validate_element_occurs_count` ignores `occursCountKind` on scalar `(1, Some(1))` elements. Consider gating `is_expr_ock` on `!is_scalar` in Phase 2 so a file-level `<dfdl:format occursCountKind="expression"/>` cannot exempt a scalar `1..1` element from `Unparse` checks.

### 2.3 Security & DoS Resilience
- **Status: Pass.**
- Wire-driven allocation attacks (`0x7FFFFFFF` length fields) fail fast with `Parse` / `ImplementationLimit` before attempting large allocations or huge iteration counts (`AUD-F04`).
- Fatal resource/compilation errors (`ImplementationLimit`, invalid dynamic delimiters / regex SDEs) no longer silently convert into backtrackable `Parse` errors inside `<xs:choice>` or occurrence loops (`AUD-F03`, `AUD-F08`).
- Cyclic schema graphs are rejected cleanly by two-color DFS in `arena_eligibility.rs` without suppressing valid DAG sharing (`AUD-F05`).
- `dfdl-validator` now distinguishes capacity exhaustion (`JournalExhausted`, `ScopeDepthExhausted`, `ScopeSavedExhausted`, `TxDepthExhausted`) as `ProcessingFailureKind::ImplementationLimit` rather than conflating it with `NoMatchingChoiceBranch`.

### 2.4 Architecture & Fast-Path Parity
- **Status: Pass.**
- `DirectArenaParser` and `DirectArenaUnparser` honor `force_general_exec` before entering fused fixed-binary sequence fast paths and no longer alter alignment semantics relative to the general engine.
- Differential parity tests in `crates/dfdl-tests/tests/fast_path_differential_parity.rs` verify both error classification (`DFDLErrorKind`) and emitted bytes / consumed bits across fast and general paths (14/14 passing).
- All newly edited production and test code carries inline comments matching repository conventions (~1/3 ratio on logic-heavy blocks; docstrings on new helpers).

---

## 3. Executed Verification Gates

| Gate Command | Result | Exact Measured Output |
|---|---|---|
| `cargo fmt --all -- --check` | **PASS** | Exit `0` (`FMT_OK`) |
| `cargo clippy --workspace --all-targets -- -D warnings` | **PASS** | Exit `0` (`CLIPPY_OK`, 0 warnings) |
| `cargo deny check licenses bans sources` | **PASS** | `bans ok, licenses ok, sources ok` |
| `cargo check --no-default-features` (16 core crates) | **PASS** | Exit `0` (`NO_STD_OK`) |
| `cargo test --workspace -- --skip test_apache_daffodil_official_tdml_suite --skip test_dfdlschema_jpeg` | **PASS** | Exit `0` — 76 test binaries: **`1347` passed, `0` failed, `9` ignored, `4` filtered** |
| `cargo test --release -p dfdl-tests tests::tdml_core::test_apache_daffodil_official_tdml_suite -- --exact --nocapture` | **PASS** | Exit `0` — 190 discovered, 188 executed, 2 malformed skipped, `4687` total: **`4611` passed (98.4%), `76` xfailed (1.6%), `0` failed (0.0%)** in `8.61s` |
| `cargo test --release -p dfdl-tests tests::dfdl_schemas::test_dfdlschema_jpeg -- --exact --nocapture` | **FAIL (pre-existing)** | `JPEG`: 6/6 passed. `JPEG-main`: 1/2 passed, 1 failed (`IMG_2308` hit pre-existing Wave 2 `dfdl-regex` `DEFAULT_MAX_UNDO_ENTRIES = 131_072` cap in `crates/dfdl-regex/src/vm.rs:107`). |

### Key Verified Regression Tests
All of the following executed and passed in the final workspace run:
- `dfdl-parser::arena::tests::test_direct_arena_parser_size_within_64_bytes`
- `dfdl-validator::tests::test_phase1_aud_f08_validator_maps_tx_depth_to_implementation_limit`
- `dfdl-tests::tests::fast_path_differential_parity` (14/14 passed):
  - `test_phase1_aud_f01_fused_seq_unaligned_entry_parity`
  - `test_phase1_aud_f02_left_framing_align_before_bit_order_parity`
  - `test_phase1_aud_f03_f08_fatal_errors_never_backtrack_in_choice`
  - `test_phase1_aud_f04_wire_driven_oom_and_ivc_array_bounds`
  - `test_phase1_aud_f05_direct_arena_depth_limit_and_cycle_rejection`
  - `test_phase1_aud_f06_f15_unparser_ock_empty_choice_and_fill_bit_order`
  - `test_phase1_aud_f13_dot_pattern_discriminator_malformed_utf8_parity`
- `dfdl-tests::unparser_escapes_nils_and_scalars::test_exclusions_reassessment_fixes`
- `dfdl-tests::tdml::tests::test_calendar_millisecond_comparison_truncation`
- `dfdl-tests::tests::dfdl_schemas::test_dfdlschema_syslog`

---

## 4. Known Pre-Existing Issues Outside Phase 1 Scope

1. **`test_dfdlschema_jpeg` (`JPEG-main::IMG_2308`):** Fails with `ImplementationLimit: Regular expression backtracking state exceeded maximum capacity of 131072 entries`. Root cause is the concurrent working-tree Wave 2 reduction of `DEFAULT_MAX_UNDO_ENTRIES` from `8_388_608` to `131_072` in `crates/dfdl-regex/src/vm.rs:107` (also noted in `reviews/review_wave2_debt_remediation_20261222_160636.md:89`). Left untouched by Phase 1. Recommend making the JPEG/regex undo-entry budget configurable or tuning `DEFAULT_MAX_UNDO_ENTRIES` in a dedicated regex/Phase 2 task.
2. **`cargo deny check advisories`:** Fails locally under `cargo-deny 0.18.5` due to `unsupported CVSS version: 4.0` when parsing `RUSTSEC-2026-0073.md`. Requires upgrading `cargo-deny` in the local/CI toolchain.
3. **Scalar `occursCountKind="expression"` in `unordered.rs`:** Follow-up item noted in §2.2 above.
