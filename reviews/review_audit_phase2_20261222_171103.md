# Multi-Domain Review Report — Independent Audit Phase 2 Remediation

- **Timestamp:** `2026-12-22 17:11:03 +0100` (`20261222_171103`)
- **Branch / Base Commit:** `chore/remove-unused-crates` (`af7a5dba7db54a1b9298641b097802d50af34972`, dirty working tree including concurrent Wave 2 crate extraction of `dfdl-sir` and `dfdl-kernel`, 23 workspace crates total)
- **Scope:** Phase 2 normative DFDL 1.0 conformance and resource-limit hardening (`AUD-F07`, `AUD-F09`, `AUD-F10`, `AUD-F10b`, `AUD-F12`, `AUD-F14`, `AUD-F16`, `AUD-F17`, `AUD-F19`, `AUD-F20`), plus Phase 1 follow-up on `unordered.rs` scalar `is_expr_ock`.
- **Git commit status:** No commit created (per instructions).

---

## 1. Summary of Phase 2 Changes

| Finding(s) | Crate(s) / Files | Change Summary |
|---|---|---|
| `AUD-F07` | `crates/dfdl-schema/src/compiler/lower/element/validation/pre_resolution/framing_checks.rs`, `rep_type_and_facets.rs`, `crates/dfdl-hir/src/ir/validation.rs`, `crates/dfdl-tests/src/tdml/{upstream_defects.rs, runner.rs}`, `crates/dfdl-schema/src/compiler/tests/{elements_and_validation.rs, wave_s4_conformance.rs}` | Removed Daffodil-specific limitation shims: deleted unconditional `lengthKind="endOfParent"` NYI rejection and deleted false warnings for `encodingErrorPolicy="error"` and `emptyValueDelimiterPolicy="none"`. Added normative GFD.240 §12.3.7 validation (`validate_end_of_parent_element`) rejecting `endOfParent` only on arrays (`maxOccurs != Some(1)`), non-last sequence members, or children of `lengthKind="delimited"` parents. Quarantined `test_sep_evdp_1` (`DaffodilLimitationWarning`) and `TestEndOfParentNYIComplexTypes` / `TestEndOfParentNYISimpleTypes` (`ExpectedSchemaError`) in `upstream_defects.rs`. |
| `AUD-F10b` | `crates/dfdl-parser/src/calendar/parse/{mod.rs, pattern_scan.rs, implicit.rs}`, `crates/dfdl-parser/src/calendar/{binary.rs, tests.rs}`, `crates/dfdl-parser/src/{lib.rs, arena.rs}`, `crates/dfdl-parser/src/text/parse_scalar.rs`, `crates/dfdl-parser/src/groups/sequence.rs`, `crates/dfdl-kernel/src/shared/binary_scalar.rs`, `crates/dfdl-tests/src/tdml/upstream_defects.rs` | Added `reference_year: Option<i32>` on `CalendarParseOpts` and `ParserEngine` (`set_reference_year`, `with_reference_year`), unified pattern-scan and BCD calendar decoding on `resolve_two_digit_year`, and threaded `reference_year` through scalar/binary/implicit/sequence/arena paths. Shrunk `DirectArenaParser::max_array_occurrences` to `u32` so `size_of::<DirectArenaParser>() <= 64` bytes holds. Quarantined pre-2020 `dateCalendarCenturyStart` TDML expectation as `StaleExpectedInfoset` (`<date22>2045-03-22</date22>` in 2026 under §13.11). |
| `AUD-F10` | `crates/dfdl-encodings/src/{utf16.rs, encoding_impl.rs, dispatch.rs, lib.rs, tests.rs}`, `crates/dfdl-core/src/encoding.rs`, `crates/dfdl-parser/src/text/read_payload.rs`, `crates/dfdl-unparser/src/element/text/padding.rs` | Added bijective lone-surrogate PUA mapping (`LONE_SURROGATE_PUA_OFFSET = 0x1000`, `0xD800..=0xDFFF` ↔ `U+E800..=U+EFFF`, disjoint from `dfdl-infoset/src/pua.rs`) for `utf16Width="fixed"`, wired through decode and all 12 unparser padding/encoding sites. |
| `AUD-F09` | `crates/dfdl-types/src/limits.rs`, `crates/dfdl-schema/src/compiler.rs`, `crates/dfdl-parser/src/groups/layer_exec.rs`, `crates/dfdl-parser/src/element/checks/{length.rs, asserts.rs}`, `crates/dfdl-regex/src/lib.rs`, `crates/dfdl-core/src/expr/properties/entity_parser.rs`, `crates/dfdl-sir/src/common/{calendar_pattern.rs, calendar_props.rs}`, `crates/dfdl-sir/src/common/number_pattern/{mod.rs, diagnostics.rs}`, `crates/dfdl-io/src/io/sink.rs` | Enforced `SchemaCompiler::max_schema_bytes` at compilation entry and in `layer_exec.rs`, and propagated `max_schema_bytes` in `SchemaCompiler::resource_limits()`. Added `ResourceLimits::max_regex_steps` (default `1_000_000`, matching `dfdl_regex::DEFAULT_MAX_STEPS`) wired through `try_match_prefix_len_with_scratch_and_steps` in `length.rs` and `asserts.rs`. Added `pest` input byte (`MAX_PEST_INPUT_BYTES = 65_536`) and call (`100_000`) limits across entity, calendar, and number pattern parsers. Added `VecByteSink::max_bytes` (`with_max_bytes`, `set_max_bytes`). |
| `AUD-F12` | `crates/dfdl-validator/src/{plan.rs, tests.rs}` | Made `compute_wire_bounds` recurse over `ChoiceBranchOps::ops` (including the `VAL-1` `has_trailing_siblings` check) so nested choices compute exact bounds. |
| `AUD-F14` | `crates/dfdl-infoset/src/value.rs`, `crates/dfdl-unparser/src/groups/suspension_replay.rs` | Added `DfdlValue::bitwise_eq` (`NaN == NaN`, `-0.0 != +0.0`) and applied it across suspension replay convergence checks (`opt_dfdl_value_bitwise_eq`, `ovc_map_bitwise_eq`, `upsert_delta_pairs_eq`, `vars_match_snapshot`). Qualified `alloc::string::String` in `ovc_map_bitwise_eq` for `#![no_std]` parity. |
| `AUD-F16` | `crates/dfdl-schema/src/compiler/lower/element/validation/required_props.rs`, `crates/dfdl-schema/src/compiler.rs`, `crates/dfdl-schema/src/compiler/tests/facets_and_chameleon.rs` | Added `StrictDfdl10` validation for `CalendarObserveDST` (non-empty, non-UTC TZ), `EscapeSchemeRef`, non-base-10 `TextNumberCheckPolicy` / `TextStandardZeroRep`, `ChoiceLength` (`choiceLengthKind="explicit"`), and `DocumentFinalTerminatorCanBeMissing` (`terminator != ""`). Added `disallow_extensions` (`with_disallow_extensions`), `max_schema_bytes` (`with_max_schema_bytes`), and manual `impl Default` delegating to `Self::new()`. Kept `emptyElementParsePolicy` and `extraEscapedCharacters` optional (see §2.2). |
| `AUD-F17` | `crates/dfdl-parser/src/{numbers/mod.rs, text/parse_scalar.rs}`, `crates/dfdl-expression/src/operators.rs`, `crates/dfdl-kernel/src/shared/rounding.rs` | Rejected residual leading `'+'`/`'-'` on normalized float strings so double-sign inputs like `"+-1.5"` fail with `Parse`. Replaced silent lossy `f64` fallback in `eval_idiv_with_kind` with explicit `ArithmeticOverflow` (preserving `IntegerDivByZero`). Widened `prod` in `round_to_increment_big` to `Vec<u64>`. Retained `SchemaDefinition` rejection of `fn:trace` per GFD.240 §23.5.2 (see §2.2). |
| `AUD-F19` | `crates/dfdl-tests/src/tests/ogf_dfdl10_conformance.rs`, `crates/dfdl-tests/src/tdml/{schema_resolver.rs, runner.rs}`, `scripts/coverage.sh` | Switched `ogf_dfdl10_conformance.rs::compile_xsd` to `SchemaCompiler::new()` (`StrictDfdl10`) with normative §10 attributes on all 12 inline `<dfdl:format>` elements (9/9 passing). Made `load_case_config_tunables_and_bindings` return `Result<CaseConfig, String>` so missing/malformed external `.xml` `tc.config` files fail explicitly. Removed `--include-ignored` from `scripts/coverage.sh`. |
| `AUD-F20` + Phase 1 follow-up | `crates/dfdl-parser/src/element/occurrence/simple.rs`, `crates/dfdl-parser/src/element/checks/asserts.rs`, `crates/dfdl-parser/src/{lib.rs, element/mod.rs, element/unordered.rs}`, `crates/dfdl-unparser/src/element/text/sub_byte.rs`, `crates/dfdl-unparser/src/measure.rs`, `crates/dfdl-expression/src/functions/dfdl.rs`, `crates/dfdl-unparser/src/groups/unordered.rs` | Ensured `in_scope_terminators`/`in_scope_delimiters` always pop on error via closure wrapping in `simple.rs`. Forwarded `msg_ns_env` via `term_expr_entry` in `eval_pat_msg`, raised `ImplementationLimit` on `MAX_PEEK` truncation when `match_opt == Some(text.len())`, and routed validation recording through `ParserEngine::push_validation_error` (counting `validation_errors_dropped`). Replaced 4-char probe in `sub_byte.rs` with exact downward scan for `from_right && EscapeBlock && WhenNeeded`. Fixed `xs:hexBinary` copy-paste error message in `measure.rs`. Rejected 1-arg non-path scalar `checkConstraints` with `SchemaDefinition`. Gated `is_expr_ock` on `!is_scalar` in `unordered.rs:986`. |
| Regression Tests | `crates/dfdl-tests/tests/fast_path_differential_parity.rs`, `crates/dfdl-validator/src/tests.rs` | Added `test_phase2_aud_f07_end_of_parent_roundtrip_and_sdes`, `test_phase2_aud_f10b_calendar_century_start_parity`, `test_phase2_aud_f10_utf16_fixed_lone_surrogate_roundtrip`, `test_phase2_aud_f09_f16_f17_f20_limits_and_semantics` (including the `max_regex_steps: 50` boundary check), and `test_phase2_aud_f12_nested_choice_wire_bounds`. |

---

## 2. Multi-Domain Code Review

### 2.1 Rust Safety, Linting, Stack Footprint & `#![no_std]`
- **Status: Pass.** Zero compiler warnings and zero Clippy warnings under `cargo clippy --workspace --all-targets -- -D warnings`.
- Workspace panic-safety lints (`unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, `unreachable`, `indexing_slicing`, `arithmetic_side_effects`) remain satisfied in all production crates.
- All 16 `#![no_std]` core crates pass `cargo check --no-default-features` after qualifying `alloc::string::String` in `crates/dfdl-unparser/src/groups/suspension_replay.rs:187-188`.
- `DirectArenaParser` stays within its 64-byte stack footprint invariant (`test_direct_arena_parser_size_within_64_bytes` passed) after shrinking `max_array_occurrences` from `usize` to `u32` to accommodate `reference_year: i32`.
- Bit-exact float equality (`DfdlValue::bitwise_eq`) eliminates spurious suspension replay loops on `NaN` and prevents conflating `-0.0` with `+0.0`.
- Overflow-safe `Vec<u64>` multiplication in `round_to_increment_big` avoids intermediate overflow on wide decimals.

### 2.2 DFDL 1.0 Conformance & Normative Clarifications
- **Status: Pass.**
- **GFD.240 §12.3.7 (`lengthKind="endOfParent"`):** Valid scalar `endOfParent` last-child elements now compile and round-trip cleanly; array, non-last, and `delimited`-parent usages are rejected with `SchemaDefinition`.
- **GFD.240 §13.11 (`calendarCenturyStart`):** Two-digit year resolution uses a configurable `reference_year` consistently across text pattern scans and BCD binary calendars, resolving the `2020..=2119` window accurately in 2026.
- **GFD.240 §11.1 (`utf16Width="fixed"`):** Lone surrogates round-trip bijectively through `U+E800..=U+EFFF`, strictly disjoint from `dfdl-infoset/src/pua.rs`.
- **Normative clarification — `fn:trace` (`AUD-F17`):** OGF GFD.240 §23.5.2 intentionally excludes XPath `fn:trace` from DFDL 1.0 (only `dfdlx:trace` is supported). Existing `runtime-properties.tdml::byteOrderExpr2b` and unit tests assert `SchemaDefinition`, so `fn:trace` remains rejected.
- **Normative clarification — `emptyElementParsePolicy` and `extraEscapedCharacters` (`AUD-F16`):** An initial Phase 2 draft required both in `StrictDfdl10`, which caused 75 failures across 6 crates (`dfdl-benchmark`, `dfdl-dump`, `dfdl-example`, `dfdl-fallback-conformance`, `dfdl-payload-generator`, and `dfdl-tests::escape_scheme_conformance`):
  - `emptyElementParsePolicy` is a `dfdlx:` extension rather than a mandatory GFD.240 §10 property (71 failures on valid DFDL 1.0 schemas including `W3 Delimited Text CSV`, `asterix`, `adexp`, `stanag5602_simple`, and `escape_scheme_conformance`).
  - `extraEscapedCharacters` (like `escapeEscapeCharacter`) is explicitly optional on `<dfdl:escapeScheme>` per GFD.240 §13.2.1 Table 29 (4 failures in `dfdl-fallback-conformance::05_required_properties_matrix.tdml`).
  - Removing those two non-normative checks from `required_props.rs` restored all 75 tests to passing while keeping every normatively mandatory `AUD-F16` check active.
- **GFD.240 §23.5.2 (`checkConstraints`):** 1-arg non-path scalar calls now fail with `SchemaDefinition` consistently with `dfdl-expression/src/lib.rs:1374`.
- **Phase 1 follow-up (`unordered.rs:986`):** Gating `is_expr_ock` on `!is_scalar` ensures an inherited `occursCountKind="expression"` never exempts a scalar `1..1` element from unparse occurrence checks.

### 2.3 Security & DoS Resilience
- **Status: Pass.**
- **Separate `max_regex_steps` budget (`AUD-F09`):** Passing `max_expression_work` (`100_000`) to the regex VM caused `DFDLSchemas::JPEG::Norway` to abort. Splitting `ResourceLimits::max_regex_steps` (default `1_000_000`, aligned with `dfdl_regex::DEFAULT_MAX_STEPS`) keeps XPath expression budgets tight while restoring `JPEG` to `6/6` passed and independently bounding adversarial regexes (`max_regex_steps: 50` regression verified as `ImplementationLimit`).
- `max_schema_bytes` is enforced at schema compiler entry, propagated by `SchemaCompiler::resource_limits()`, and enforced in `layer_exec.rs`.
- `pest` parsers in `entity_parser.rs`, `calendar_pattern.rs`, `calendar_props.rs`, and `number_pattern/{mod.rs, diagnostics.rs}` enforce both input byte caps (`65_536`) and call limits (`100_000`).
- `VecByteSink::with_max_bytes` / `set_max_bytes` bounds unparser output buffering with `ImplementationLimit`.
- Pattern assertion/discriminator `MAX_PEEK` truncation now raises `ImplementationLimit` rather than silently evaluating a truncated prefix.
- `ParserEngine::push_validation_error` tracks dropped diagnostics via `validation_errors_dropped` instead of silently discarding them on capacity overflow.

### 2.4 Architecture & Test Reliability
- **Status: Pass.**
- `ogf_dfdl10_conformance.rs` now exercises `StrictDfdl10` end-to-end across all 9 conformance tests (previously relied on `compat()` defaults).
- `load_case_config_tunables_and_bindings` fails closed on missing or malformed external `.xml` `tc.config` files instead of silently falling back to defaults.
- `scripts/coverage.sh` no longer passes `--include-ignored` when computing combined coverage.
- `dfdl-fallback-conformance::run_tdml` (6/6) and `dfdl-tests::escape_scheme_conformance` (23/23) both pass against the refined `StrictDfdl10` rules.
- All 3 new `upstream_defects.rs` entries document explicit normative justifications (`DaffodilLimitationWarning`, `ExpectedSchemaError` under §12.3.7, and `StaleExpectedInfoset` under §13.11).

---

## 3. Executed Verification Gates

| Gate Command | Result | Exact Measured Output |
|---|---|---|
| `cargo fmt --all -- --check` | **PASS** | Exit `0` (`FMT_RC=0`) |
| `cargo clippy --workspace --all-targets -- -D warnings` | **PASS** | Exit `0` (`CLIPPY_RC=0`, 0 warnings) |
| `cargo deny check licenses bans sources` | **PASS** | Exit `0` (`DENY_RC=0`: `bans ok, licenses ok, sources ok`) |
| `cargo check --no-default-features` (16 core crates) | **PASS** | Exit `0` (`NOSTD_RC=0`) |
| `cargo test --workspace -- --skip test_apache_daffodil_official_tdml_suite --skip test_dfdlschema_jpeg` | **PASS** | Exit `0` (`WS_RC=0`) — 76 test binaries: **`1352` passed, `0` failed, `9` ignored, `4` filtered** |
| `cargo test --release -p dfdl-tests tests::tdml_core::test_apache_daffodil_official_tdml_suite -- --exact --nocapture` | **PASS** | Exit `0` (`TDML_RC=0`) — 190 discovered, 188 executed, 2 known malformed skipped, `4687` total: **`4608` passed (98.3%), `79` xfailed (1.7%), `0` failed (0.0%)** in `8.61s` |
| `cargo test --release -p dfdl-tests tests::dfdl_schemas::test_dfdlschema_jpeg -- --exact --nocapture` | **FAIL (pre-existing)** | Exit `101` (`JPEG_RC=101`) — `JPEG`: **`6/6` passed, `0` failed** (`JPEG::Norway` restored). `JPEG-main`: `1/2` passed, `1` failed (`IMG_2308` hit pre-existing Wave 2 `131072`-entry undo limit in `crates/dfdl-regex/src/vm.rs:107`). |

### Key Verified Test Suites & Regression Tests
- `dfdl-encodings` lib: **`27` passed, `0` failed** (including `utf16Width="fixed"` lone-surrogate PUA mapping)
- `dfdl-validator` lib: **`7` passed, `0` failed** (including `test_phase2_aud_f12_nested_choice_wire_bounds`)
- `dfdl-parser` lib: **`129` passed, `0` failed** (including `arena::tests::test_direct_arena_parser_size_within_64_bytes`)
- `dfdl-schema` lib: **`203` passed, `0` failed**
- `dfdl-fallback-conformance::run_tdml`: **`6` passed, `0` failed**
- `dfdl-tests::escape_scheme_conformance`: **`23` passed, `0` failed**
- `dfdl-tests::tests::ogf_dfdl10_conformance`: **`9/9` passed** (`StrictDfdl10`)
- `dfdl-tests::fast_path_differential_parity`: **`18` passed, `0` failed**, including:
  - `test_phase2_aud_f07_end_of_parent_roundtrip_and_sdes`
  - `test_phase2_aud_f10_utf16_fixed_lone_surrogate_roundtrip`
  - `test_phase2_aud_f10b_calendar_century_start_parity`
  - `test_phase2_aud_f09_f16_f17_f20_limits_and_semantics` (including `max_regex_steps: 50` check)
  - `test_phase2_residual_expr_shared_work_counter`
  - `test_phase2_residual_unparser_nesting_limit`

---

## 4. Known Pre-Existing Issues Outside Phase 2 Scope

1. **`test_dfdlschema_jpeg` (`JPEG-main::IMG_2308`):** Fails with `ImplementationLimit: dfdl:lengthPattern evaluation aborted: Regular expression backtracking state exceeded maximum capacity of 131072 entries`. Root cause is the concurrent working-tree Wave 2 reduction of `DEFAULT_MAX_UNDO_ENTRIES` in `crates/dfdl-regex/src/vm.rs:107` (unchanged from Phase 1). Recommend exposing or tuning the regex undo-entry limit in a dedicated follow-up.
2. **`cargo deny check advisories`:** Fails locally under `cargo-deny 0.18.5` due to `unsupported CVSS version: 4.0` when parsing `RUSTSEC-2026-0073.md`. Requires upgrading `cargo-deny` in the local/CI environment.
