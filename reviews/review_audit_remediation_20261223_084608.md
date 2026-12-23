# Multi-Domain Review — AI-DFDL Technical Audit Remediation (Waves 1–4)

- **Timestamp**: `2026-12-23T08:46:08+01:00` (`20261223_084608`)
- **Branch**: `chore/remove-unused-crates` (base commit `1a5dec22945b89500b345cdf7138e21aafd6bbf9`)
- **Scope**: All 4 remediation waves (Waves 1, 2, 3, and 4) with **Option C** for `AUD-C02` (`CompiledSchema`/`SemanticSchema` remain `Send` + `!Sync`; multi-threaded callers clone per worker thread).

## 1. Domain-by-Domain Review Findings

### 1.1 Rust Safety, Panics, Ownership & `#![no_std]`
- **Pass**: All 16 core crates (`dfdl-encodings`, `dfdl-xml`, `dfdl-regex`, `dfdl-types`, `dfdl-io`, `dfdl-infoset`, `dfdl-core`, `dfdl-sir`, `dfdl-kernel`, `dfdl-expression`, `dfdl-hir`, `dfdl-parser`, `dfdl-unparser`, `dfdl-validator`, `dfdl-schema`, `dfdl-layers`) compile cleanly with `--no-default-features` and preserve `#![forbid(unsafe_code)]`.
- **Pass**: Workspace clippy policy (`unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, `unreachable`, `indexing_slicing`, `arithmetic_side_effects` = `deny`) passes cleanly with `cargo clippy --workspace --all-targets -- -D warnings`.
- **Pass**: `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps` passes with **0 warnings** (fixed private intra-doc link in `crates/dfdl-infoset/src/arena.rs:397` and redundant link target in `crates/dfdl-kernel/src/shared/binary_scalar.rs:1574`).
- **Remark (Low, acceptable)**: `dfdl-types/src/error.rs:493` uses `_ => DFDLErrorKind::Parse` after marking `XmlErrorKind` `#[non_exhaustive]`. Future `XmlErrorKind` variants should be explicitly mapped there when introduced.
- **Remark (Low, follow-up)**: `AUD-C02` Option C leaves `CompiledSchema`/`SemanticSchema` `!Sync`. This is now explicitly documented in `ARCHITECTURE.md` and `OPERATIONAL_LIMITS.md`.

### 1.2 DFDL 1.0 Conformance (OGF GFD.240)
- **Pass**: `AUD-C05` fixed — `choiceBranchKey` is no longer coerced to a 1-byte JIT dispatch tag when `choiceDispatchKey` is absent (sequential dispatch per §15.1.2). Updated 3 pre-existing unit tests (`dfdl-hir/tests/capability_tests.rs`, `dfdl-jit/src/tests/decode_encode.rs`, `dfdl-jit/src/tests/guards_and_bounds.rs`) that previously relied on the buggy behavior.
- **Pass**: `AUD-C03` / `AUD-C04` fixed — nested/direct `lengthKind="prefixed"` complex elements save/reset/restore `child_cursor` and `active_delimiters` and exclude `ContentBoundary::Prefixed` from exact wire-bound inheritance and sequence `const_sum`.
- **Pass**: `AUD-H05` fixed — `disallow_extensions` now blocks `urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:int`, built-in layer/extension `<xs:import>`, custom-prefixed `<dfdl:property name="pfx:...">`, additional extension attributes via `PropertyNamespace::Extension`, expression checks on `defineVariable`/`defineEscapeScheme`/6 additional properties, and runtime `dfdlx:*` / `dfdlx:trace` calls via `RuntimeTunables::disallow_extensions`.
- **Pass**: `AUD-H10` / `AUD-M01` / `AUD-M03` fixed — non-scoping properties rejected on `<dfdl:format>` under `StrictDfdl10` (kept allowed on `<dfdl:defineFormat>` for `dfdl:ref` reuse), `<dfdl:escapeScheme>` restricted to its 8 §13.2.1 properties, unexpected children rejected inside `<dfdl:defineEscapeScheme>`, DFDL annotations on `<xs:restriction>` rejected under `StrictDfdl10`, `setVariable`/`newVariableInstance` rejected on `hiddenGroupRef`, `xml:*` ignored on DFDL annotations, `separatorSuppressionPolicy` required on unordered separated sequences under `StrictDfdl10`.
- **Pass**: `AUD-H19` fixed — `xs:dateTime($str)` preserves full XSD 1.0 sub-millisecond fractional digits by default and truncates to 3 digits only when `truncate_datetime_to_millis` is enabled (`xsDateTime_constructor_03` updated to `.123456+00:00`; `xsDateTime_constructor_06` cataloged under `DaffodilMillisDateTimeFixture`).
- **Pass**: `AUD-H09` / `AUD-H16` / `AUD-M06` / `AUD-M08` / `AUD-M09` fixed — trimmed `-Decimal`, dynamic 38-digit cap in `ExactDecimal::checked_div`, widened `Long(i64::MIN) idiv Long(-1)`, negation before `-[...]` subtraction and `\p{Is<Block>}` in `dfdl-regex`, rejection of `parent::..`/`parent::.`/`self::.`, `observe_dst == false` fallback and no `Etc/GMT±13/14`, and `InfosetElement::is_nil()` + `nil_attribute = Some(true)`.
- **Remark (Medium, deferred telemetry)**: `TDML_STRICT_PROPS=1` dropped from **2,932** schema rejections (`69.3%`) to **144** schema rejections (`4,430 passed + 80 xfailed + 177 strict rejections`). Remaining top clusters: 57 tests placing `length` inside `<dfdl:format>` (which `StrictDfdl10` now rightly rejects), ~64 tests omitting `escapeCharacterPolicy`, and 5 tests omitting `bitOrder`.

### 1.3 Fast-Path / Compiler / Runtime Parity
- **Pass**: `DirectArenaParser` and `DirectArenaUnparser` nesting-depth counting now match 1-to-1 (root counts as depth 1; `arena_unparse_term` decrements depth via closure guard on all exits including early choice returns).
- **Pass**: `DirectArenaParser::arena_parse_fixed_binary_seq` returns `DFDLResult<bool>` and falls back to member-by-member parsing when `available_bits() < fb.total_bits`, preserving `ImplementationLimit` vs `Parse` ordering and exact cursor position.
- **Pass**: `DirectArenaParser` returns `DFDLErrorKind::Parse` (matching `ParserEngine`) when `max_hex_binary_length_in_bytes` is exceeded.
- **Pass**: `ByteSink::max_bytes(&self) -> Option<usize>` propagates caller output caps into `DirectArenaUnparser` fallback `VecByteSink`.
- **Pass**: `ValidatorPlan` checks `BinaryFloat` explicit width (`32`/`64`), canonical decimal `choiceBranchKey` strings, `max_hex_binary_length_in_bytes`, `bitOrder` byte boundary after `leadingSkip` + alignment, and empty root `min_wire_bits` (`AUD-H04`, `AUD-M11`).
- **Pass**: `JitRecordLayout::validate()` verifies `simple_type` stride correspondence (`AUD-M13`), and `HybridRuntime` enforces namespace equality and tunable limits (`AUD-H03`).
- **Pass**: `SemanticLowerer::lower`, `lower_ref`, and `lower_with_path_validation` all execute `semantic.verify_self_invariants()?` in release as well as debug builds.

### 1.4 Security, Resource Limits & XML / Layers
- **Pass**: `AUD-C01` unbounded binary nil literal-character allocation eliminated; fatal delimiter errors propagate.
- **Pass**: `AUD-H06` / `AUD-H08` / `AUD-M05` expression/concat caps (`16 MiB`), `find_elements_sequence` work charging, `suspension_replay_budget` propagation, `UNPARSER_CONTENT_MEASURER` nesting-depth check, and fatal error propagation inside `<dfdl:assert message="{ ... }"/>`.
- **Pass**: `AUD-H20` bounded/contained schema loading in `dfdl-dump` (`FilesystemResolver`) and `dfdl-payload-generator` (`read_schema_file_bounded`, `resolve_schema_include_contained`) with dedicated unit tests.
- **Pass**: `AUD-M02` / `AUD-H22` — `XmlReader` respects `xmlns=""` undeclaration over `initial_bindings`, rejects XML `1.1` declarations, avoids charging `max_entity_expansion_bytes` on plain `\r`/`\r\n` normalization; `ais.rs` enforces `MAX_AIS_INPUT_BYTES` and masks final partial-byte padding bits; `boundary_mark.rs` enforces unparse code-unit alignment; `check_digit.rs` returns `DFDLErrorKind::Unparse` on invalid length during unparse; `byteswap.rs` accepts `DfdlValue::Boolean`.
- **Remark (Low, follow-up)**: `AUD-H17` (leading-`P` `#` number-pattern edge symmetry), `dfdl-expression/src/functions/dfdlx.rs` minor tightenings, `dfdl-unparser/src/lib.rs` unaligned layer fill-byte flush, and `AUD-L03` minor residuals remain good post-audit hardening items. None caused failures in the 4,687-case TDML suite or any conformance suite.

### 1.5 Testing, Fuzzing & Supply Chain
- **Pass**: Added `audit_wave1_regressions.rs` (8 tests), `audit_wave2_parity.rs` (6 tests), `audit_wave3_conformance.rs` (4 tests), `07_unparser_conformance.tdml` (2 unparser cases in `dfdl-fallback-conformance`), expanded `ogf_dfdl10_conformance.rs` from 9 to 20 strict tests, added `AUD-H20` unit tests in `dfdl-dump` and `dfdl-payload-generator`.
- **Pass**: Fixed `fuzz/fuzz_targets/fuzz_differential_parity.rs` (`arena.to_document().expect(...)`), added 3 new fuzz targets (`fuzz_jit`, `fuzz_expression`, `fuzz_unparser_arbitrary`), added deterministic smoke test `fuzz_smoke_jit_expression_and_unparser_arbitrary`, and added `cargo check --manifest-path fuzz/Cargo.toml`, `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps`, and `cargo audit --deny warnings` to `.github/workflows/ci.yml`.
- **Pass**: Added `#[non_exhaustive]` on 7 public enums (`DFDLErrorCode`, `DumpError`, `JitError`, `ProcessingFailureKind`, `RegexErrorKind`, `XmlErrorKind`, `MissingPropertyPolicy`) and `rust-version = "1.98.1"` across all 23 member `Cargo.toml`s.
- **Pass**: Removed dead helpers `round_decimal_str_half_to_even` and `apply_escape_scheme` (kept `UnaryOp::Not` as it is actively used in `dfdl-core`, `dfdl-hir`, and `dfdl-expression`).
- **Pass**: Added `**/graft/` to `.gitignore`, removed untracked `crates/dfdl-regex/graft/`, and refreshed the repo graph with `graft build` (`8,267` nodes, `15,061` edges, `518` cards).

## 2. Exact Verification Results

| Check | Result |
| :--- | :--- |
| `cargo fmt --all -- --check` | **PASS** |
| `cargo clippy --workspace --all-targets -- -D warnings` | **PASS** (0 warnings) |
| `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps` | **PASS** (0 warnings) |
| `cargo check --no-default-features` (16 core crates) | **PASS** |
| `cargo check --manifest-path fuzz/Cargo.toml` (all 9 targets) | **PASS** |
| `cargo deny check` | **PASS** (`advisories ok, bans ok, licenses ok, sources ok`) |
| `cargo audit --deny warnings` | **PASS** (`0` vulnerabilities, 134 deps, 1,685 advisories) |
| `cargo vet check --locked` | **PASS** (`29 fully audited, 82 exempted`) |
| `cargo test --workspace -- --skip test_apache_daffodil_official_tdml_suite --skip test_dfdlschema_jpeg` | **PASS** (all 22 crates green after fixing 2 `ogf_dfdl10_conformance` test typos) |
| `ogf_dfdl10_conformance` | **20/20 PASS** |
| `audit_wave1_regressions` | **8/8 PASS** |
| `audit_wave2_parity` | **6/6 PASS** |
| `audit_wave3_conformance` | **4/4 PASS** |
| `escape_scheme_conformance` | **23/23 PASS** |
| `differential_backend_parity` | **2/2 PASS** (27 schemas, 950 vectors) |
| `fast_path_differential_parity` | **18/18 PASS** |
| `fuzz_smoke` | **PASS** (incl. new `fuzz_smoke_jit_expression_and_unparser_arbitrary`) |
| `dfdl-fallback-conformance` | **7/7 suites PASS** (incl. new `07_unparser_conformance.tdml`) |
| `test_dfdlschema_jpeg` (`--release`) | **1/1 PASS** (`45.63s`) |
| `test_apache_daffodil_official_tdml_suite` (`--release`) | **4,606 passed + 81 xfailed = 4,687, 0 FAILED** (`8.87s`) |
| `TDML_STRICT_PROPS=1` official TDML (`--release`, advisory) | **4,430 passed (94.5%) + 80 xfailed + 177 strict rejections** (down from 2,932 schema rejections) |
| `graft build` | **PASS** (`8,267` nodes, `15,061` edges, `518` cards) |
