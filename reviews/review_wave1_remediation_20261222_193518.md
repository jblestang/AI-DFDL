# Wave 1 Remediation Review (`AUD-01`, `AUD-02`, `AUD-03`)

**Date:** 2026-12-22 19:35:18 +0100
**Branch:** `chore/remove-unused-crates` (no `git add` / `git commit` performed; stray root files `GFD.240.pdf`, `*.pcap`, `scratch/` untouched per user decision)
**Scope:** Wave 1 — `AUD-01` (missing governance docs), `AUD-03` (DoS/resource limits, silent pattern truncation, JPEG perf), `AUD-02` (15 fast-path and `PortableValidator` divergences)

---

## 1. Summary of Changes

### `AUD-01` — Repository Governance Documentation
Created 5 missing root governance files (`.gitignore` already ignores `scratch/`, `*.pcap`, `GFD.240.pdf`, `/target/`, `/graft/`, `*.log`, `.DS_Store`):
- [`README.md`](file:///Users/jean-baptiste/AI-DFDL/README.md)
- [`LICENSE-MIT`](file:///Users/jean-baptiste/AI-DFDL/LICENSE-MIT)
- [`LICENSE-APACHE`](file:///Users/jean-baptiste/AI-DFDL/LICENSE-APACHE) (verbatim Apache 2.0 text including Section 9 and APPENDIX)
- [`SECURITY.md`](file:///Users/jean-baptiste/AI-DFDL/SECURITY.md)
- [`CHANGELOG.md`](file:///Users/jean-baptiste/AI-DFDL/CHANGELOG.md)

### `AUD-03` — DoS / Resource Limits & Silent Pattern Truncation
- [`crates/dfdl-xml/src/reader.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-xml/src/reader.rs) & [`reader_tests.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-xml/src/reader_tests.rs): Count `xmlns` and `xmlns:*` declarations against `max_attributes` **before** duplicate-prefix scanning and in `finalize_start_element` (preventing O(N²) DoS). Added `test_aud03_max_attributes_counts_xmlns_bindings`.
- [`crates/dfdl-regex/src/vm.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/vm.rs) & [`lib.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/lib.rs): Added `StepBudget` helper debiting `steps_remaining` inside `eval_backref` (both exact and Unicode case-insensitive paths) and `collect_lookbehind_starts`. Threaded `touched_end` EOF-probe flag through `run_vm_at`, `eval_lookaround`, `eval_backref`, and `Instruction::Anchor` (using `len - pos <= 3` for non-multiline `$` and `\Z` to cover `\r\n`, `\u{2028}`, `\u{2029}`). Exposed `try_match_prefix_len_with_scratch_steps_and_eof_probe`. Added `test_aud03_step_debits_and_eof_probe`.
- [`crates/dfdl-parser/src/element/checks/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/element/checks/mod.rs), [`length.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/element/checks/length.rs), & [`asserts.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/element/checks/asserts.rs): Added shared `trim_incomplete_trailing_char` (UTF-8, UTF-16 fixed/variable, UTF-32) used only when `!at_eof`. Switched `evaluate_pattern_length` to progressive zero-copy windows `[256, 4_096, 65_536, 1_048_576]` with `touched_end` EOF probing and `ImplementationLimit` on boundary ambiguity at 1 MiB (for both byte-aligned and sub-byte branches). Updated `evaluate_pattern_match` in `asserts.rs` to probe `MAX_PEEK + 1` (`65_537`) bytes so exact 65,536 B matches succeed while ambiguous truncated matches/mismatches fail with `ImplementationLimit`. Added `test_aud03_pattern_windows_and_assert_eof_boundaries` in [`scalars.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/tests/internal_scalars_and_framing/scalars.rs).
- [`crates/dfdl-schema/src/compiler.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler.rs), [`schema_doc/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc/mod.rs), [`schema_doc/imports.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc/imports.rs), & [`basics_and_types.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/tests/basics_and_types.rs): Added `SchemaDocState` threading cumulative `total_schema_bytes` across root + `<xs:include>` / `<xs:import>`, failing with `ImplementationLimit` when exceeding `max_schema_bytes`. Added `test_aud03_cumulative_max_schema_bytes_enforced_on_include`.
- [`crates/dfdl-dump/src/lib.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-dump/src/lib.rs) & [`tests.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-dump/src/tests.rs): Added `DEFAULT_MAX_INPUT_BYTES` (256 MiB) and `read_file_bounded` for schema and payload reads. Added `test_aud03_read_file_bounded_enforces_limit`.

### `AUD-02` — Fast-Path and `PortableValidator` Divergences (15/15 Addressed)
- **FixedBinary `@fixed`:** [`crates/dfdl-parser/src/groups/sequence.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/groups/sequence.rs) now invokes `push_fixed_value_validation_error` in both aligned and bit-level loops.
- **Arena namespaces / padding / trim / justification:** [`crates/dfdl-sir/src/semantic/arena_eligibility.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/arena_eligibility.rs) fails closed when `../<local>` or `fn:count(../<local>)` sees namespaces or non-`NoNamespace` `unqualifiedPathStepPolicy`, and fails closed on unparse for `TextPadKind::None`, `TextTrimKind::Head`, and `TextJustification::None`.
- **`DirectArenaUnparser`:** [`crates/dfdl-unparser/src/arena.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/arena.rs) enforces `s.is_ascii()` on >256 B fixed ASCII fast path, emits 8-bit MTA before non-empty static ASCII initiators, handles `ArenaElementState::Empty` for `BinaryHex`/`TextString`, enforces `max_hex_binary_length_in_bytes`, and guards `bits == 0` in `fits_signed`/`fits_unsigned`.
- **`PortableValidator` & capability gating:** [`crates/dfdl-sir/src/semantic/capability.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/capability.rs), [`crates/dfdl-validator/src/plan.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-validator/src/plan.rs), and [`crates/dfdl-validator/src/engine.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-validator/src/engine.rs):
  - Tracks `current_bit_order` for GFD.240 §11.4 byte-boundary switches (fail-closed on off-boundary changes and mismatched branch exit bit orders with trailing siblings).
  - Rejects fixed simple arrays with `leading_skip_bits > 0` on `PortableValidator` as well as JIT.
  - Rejects explicit-length complex elements (`FixedBits`, `FixedChars`, `ExplicitExpr`, etc.) while preserving `Implicit` and inherited `ExplicitUnspecified` (restoring `validator_eligible=12, jit_eligible=8`).
  - Fails closed on `dfdlx:repType` elements with `@fixed`, numeric ranges, or narrowing logical `xs:enumeration` (while keeping standard `repType` enums eligible).
  - Enforces 8-bit MTA before ASCII strings and byte alignment for `HexBinary`/`AsciiString` (including array stride).
  - Aligns `Float` `@fixed` and `NaN` enumeration equality with `dfdl_values_logically_equal`.
  - Rejects `BinaryStandardInt` with `explicit_bits > default_bits` and honors `disallow_signed_integer_length_1bit`.
  - **Note on `AUD-02.13` (sub-byte total wire length):** Verified against `check_eof_leftover` in [`crates/dfdl-parser/src/lib.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/lib.rs#L406-L413) — both `ParserEngine` (`!reader.is_eof()`) and `PortableValidator` (`total_bits > consumed_bits`) reject unconsumed trailing sub-byte bits identically under default strict settings.
- **Parity Regression Tests:** Added `test_aud02_regression_parity` in [`crates/dfdl-tests/tests/differential_backend_parity.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/tests/differential_backend_parity.rs).

---

## 2. Verified Test & Static-Gate Results (2026-12-22)

| Check / Suite | Result | Notes |
|---|---|---|
| `cargo fmt --all -- --check` | **PASS** | 0 formatting diffs |
| `cargo clippy --workspace --all-targets -- -D warnings` | **PASS** | 0 warnings, 0 errors |
| `cargo check --no-default-features` (16 core crates) | **PASS** | 1.46 s |
| `cargo test -p dfdl-tests --test differential_backend_parity` | **2 passed, 0 failed** | `schemas=27 validator_eligible=12 jit_eligible=8 total_vectors=950` + `test_aud02_regression_parity` |
| `cargo test -p dfdl-fallback-conformance` | **156 passed, 0 failed** | 6 suites, 0 xfailed (0.18 s) |
| `cargo test -p dfdl-tests --lib test_apache_daffodil_official_tdml_suite_` | **2 passed, 0 failed** | `_smoke` and `_reporter_coverage` |
| `cargo test --workspace -- --skip ...` | **1,373 passed, 0 failed, 9 ignored** | +12 over audit baseline (1,361) |
| `test_dfdlschema_jpeg` (`--release --exact`) | **1 passed (8/8), 0 failed** | **44.38 s** (2.0× faster than **88.69 s** baseline) |
| Official Apache Daffodil TDML (`--release --exact`) | **4,608 / 4,687 passed (98.3%), 79 XFailed, 0 failed** | **8.59 s** (down from 11.08 s) |

---

## 3. Domain Review Remarks

- **Rust / Panic Safety:** All production edits comply with workspace `deny` lints (`unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, `unreachable`, `indexing_slicing`, `arithmetic_side_effects`). No `#[allow(...)]` suppressions added.
- **DFDL 1.0 & Fast-Path Parity:** Fail-closed eligibility checks guarantee specialized paths never diverge silently from general semantics while preserving `validator_eligible=12` and `jit_eligible=8`.
- **Security / Limits:** No silent pattern truncation remains at either the 1 MiB `lengthPattern` cap or the 64 KiB assertion cap; `xmlns:*` attribute flooding, regex lookbehind/backref step bypasses, cumulative `xs:include`/`xs:import` bytes, and `dfdl-dump` file loads are all explicitly bounded.
- **Performance Note (Follow-Up Opportunity):** Release `test_dfdlschema_jpeg` dropped from **88.69 s → 44.38 s** (2.0× speedup), but remains above the ~10 s ideal because JPEG entropy segments trigger large regex scans past 65,536 B on the stream. Adding a dedicated linear/Boyer-Moore scan fast path (or reusing the lookahead `Vec<u8>` buffer on `ParserEngine` instead of allocating per window) is recommended as a follow-up optimization.
- **Test Note:** `s_trim_head` in `test_aud02_regression_parity` confirmed that in DFDL 1.0 XML `textTrimKind="padChar" textStringJustification="right"` already pads identically via `encode_fixed_ascii_padded` (`b"      hi"`), while `TextTrimKind::Head` remains guarded for IR-constructed schemas.
