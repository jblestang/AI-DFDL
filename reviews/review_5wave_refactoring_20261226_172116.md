# Multi-Domain Review Report — 5-Wave Deduplication & Architecture Refactoring

- **Timestamp:** `20261226_172116` (`2026-12-26T17:21:16+01:00`)
- **Workspace:** `/Users/jean-baptiste/AI-DFDL` (branch `feature/Linear_Bytecode_IR`, Rust `1.98.1`)
- **Diff shortstat (tracked files, including pre-existing dirty Linear Bytecode IR files):** `218 files changed, 14,438 insertions(+), 20,966 deletions(-)` (**−6,528 net lines**)
- **Graft graph:** Rebuilt cleanly across `533` indexed files via `graft build`.

---

## 1. Summary of Completed Waves

| Wave | Scope | Key Refactorings & Relocations |
|---|---|---|
| **Prior** | Two-level error taxonomy | Introduced `DFDLErrorSubtype` + `is_runtime_sde: bool`; migrated `error_match.rs` off brittle substring matching. |
| **Wave 1** | Foundation & `dfdl-core` slimming | Retired `DFDLErrorCode`; added `DFDLError::promote_missing_node_to_rsde`, `eq_unicode_ignore_case`, `strip_prefix_ignore_case`, `decode_hex_bytes` (`dfdl-types`); exposed `canonicalize_{decimal,integer}_lexical` & `is_valid_integer_lexical` (`dfdl-infoset`); moved `decode_binary_boolean_bits` → `dfdl-io`, `decode_tdml_dfdl_entities` → `dfdl-tests`; deleted `layer_test_mocks.rs` (763 LOC). |
| **Wave 2** | Lower-layer architecture cleanup | Moved `InfosetBuilder`/`InfosetCheckpoint` → `dfdl-infoset` (+ `InfosetBuilderQueryExt` in `dfdl-core`); promoted `dfdl-core::properties`; stripped `pest`/`pest_derive`, `jiff`, `icu_*`, and runtime calendar/number/coercion/escape/delimiter modules out of `dfdl-sir` into `dfdl-kernel` & `dfdl-infoset` (replaced 630-LOC `IANA_TIMEZONE_NAMES` table with `jiff`). |
| **Wave 3** | Runtime engines (`dfdl-io`, `dfdl-sir`, `dfdl-kernel`, `dfdl-parser`, `dfdl-unparser`, `dfdl-validator`) | Merged parser VM loops into `run_parse_bytecode_inner<B, const WITH_POU: bool>` (−419 LOC); unified unparser integer validation (`validate_unparse_int_val<T>`); merged separator peeking (`peek_separators_to_group_end`); shared binary scalar bit-width/codec helpers in `dfdl-kernel/src/shared/binary_scalar.rs`; moved `bytes_to_decimal_string`, `format_virtual_decimal_str`, `decode_aligned_raw_u64` → `dfdl-io`; moved `validate_nil_config` → `dfdl-kernel/src/shared/coercion.rs`; extracted shared framing, escape, calendar, and `VariableStmtHost` helpers in `dfdl-kernel`; wired `dfdl-validator` to `dfdl_sir::common::parse_bound_f32/f64`, `decode_aligned_raw_u64`, and `decode_binary_boolean_bits` (fixing `"INF"`/`"-INF"` float bounds gap). |
| **Wave 4** | `dfdl-expression` & `dfdl-sir` | Added `LengthUnits::to_bits`, `SemanticSchema::find_term_by_path_or_local_name`, and moved `check_term_constraints` → `dfdl-sir`; unified VM evaluation via `trait VmEnv` + `eval_expr_program_with<E: VmEnv>` (−163 net LOC); unified `eval_cmp`/`eval_eq` via `compare_values` (−158 net LOC); deduplicated 0-arg `checkConstraints`, deleted `step_matches_elem`; applied `define_xpath_float_rounding!` (−185 net LOC in `helpers.rs`); reused `has_always_escape_block`, `needs_truncation_measure`, `build_measurement_request`, `advance_xsd_date_by_one_day`, `signed_i128_to_min_be_bytes`. |
| **Wave 5** | `dfdl-schema` & `dfdl-hir` | Added `DfdlSimpleType::xsd_local_name` (+ unit test); delegated `dfdl_simple_type_name` → `display_name()`; removed duplicate `parse_binary_float_rep` & `validate_binary_calendar_pattern` from `dfdl-hir/src/properties/resolution/` and re-exported `compile_calendar_pattern`; updated `dfdl-hir/src/lowering/validation.rs` to use `decode_hex_bytes`, `NonNegativeInteger`, and `parse_bound_f32`/`f64` (+ unit test); moved pure-HIR `validate_unordered_sequence_ivc` & `check_facets_contradict_warnings` → `dfdl-hir/src/ir/validation.rs` and sequence delimiter/member warning passes → `dfdl-hir/src/ir/sequence_validation.rs`; extracted `compile_braced_expr_opt` & `compile_choice_dispatch_key` in `resolution/calc.rs` and reused in `builder.rs`; deleted redundant `calendarTimeZone`/`calendarPattern`/boolean/`alignment`/`*`-pad/`'E'`/`roundingIncrement`/`V`/`P` scanners in `dfdl-schema`; unified `PrefixLengthDescriptor` construction in `type_resolution.rs` (+ unit test, using `parse_raw_byte_entity`); deleted duplicate `collect_expr_vars` in `lower/mod.rs`; fixed `.find()` shadowing bug in `annotations/format.rs` and migrated manual namespace lookups to `dfdl_core::types::resolve_prefix_namespace`. |

---

## 2. Verification Matrix

All checks below ran after the final edit (`crates/dfdl-sir/src/common/calendar_pattern.rs`):

| Check | Command | Result |
|---|---|---|
| **`dfdl-validator` DAG hygiene** | `cargo tree -p dfdl-validator --no-default-features --depth 1` | **PASS** — strictly `dfdl-core`, `dfdl-sir` (zero `dfdl-kernel`/`jiff`/`icu_*`) |
| **`dfdl-sir` DAG hygiene** | `cargo tree -p dfdl-sir --no-default-features --depth 1` | **PASS** — strictly `dfdl-core`, `dfdl-infoset`, `dfdl-io`, `dfdl-types` (zero `pest`/`dfdl-kernel`/`jiff`/`icu_*`) |
| **`#![no_std]` + `alloc` (13 core crates)** | `cargo check --no-default-features -p dfdl-types -p dfdl-io -p dfdl-regex -p dfdl-infoset -p dfdl-core -p dfdl-sir -p dfdl-kernel -p dfdl-expression -p dfdl-hir -p dfdl-parser -p dfdl-unparser -p dfdl-validator -p dfdl-schema` | **PASS** — 0 warnings, 0 errors |
| **Workspace Clippy (strict)** | `cargo clippy --workspace --all-targets -- -D warnings` | **PASS** — 0 warnings, 0 errors |
| **Core & Conformance Release Tests** | `cargo test --release -p dfdl-types ... -p dfdl-fallback-conformance` (15 crates) | **PASS** — 0 failures (`dfdl-core`: 58, `dfdl-expression`: 66, `dfdl-hir`: 111 + 41 integration, `dfdl-infoset`: 27, `dfdl-io`: 30, `dfdl-kernel`: 39, `dfdl-layers`: 23, `dfdl-parser`: 137, `dfdl-regex`: 32, `dfdl-schema`: 211 + 9 differential, `dfdl-sir`: 10, `dfdl-types`: 21, `dfdl-unparser`: 65 + 2 integration, `dfdl-validator`: 11) |
| **Full TDML & Schema Suite (`dfdl-tests`)** | `cargo test -p dfdl-tests --lib --release` (+ `--tests` in prior full matrix run) | **PASS** — `209 passed; 0 failed; 2 ignored` in `46.44s` (all 190 TDML files: `4,606 passed`, `81 xfailed`, `0 failed`) |
| **Context graph sync** | `graft build` | **PASS** — `533` files indexed |

> **Pre-existing dirty files preserved:** `BYTECODE_ISA.md`, `crates/dfdl-jit/src/{layout.rs,lib.rs,bytecode.rs}`, `crates/dfdl-jit/tests/test_linear_bytecode_jit.rs`, `crates/dfdl-sir/src/semantic/static_layout.rs`, and `crates/dfdl-validator/src/bytecode_vm.rs` were left intact and untouched by refactoring reverts.

---

## 3. Multi-Domain Code Review

### 3.1 DFDL 1.0 Conformance & Diagnostics
- **Improved accuracy & closed drift bugs:**
  - `calendar_checks.rs` previously used a weaker hand-rolled Olson timezone regex that accepted invalid zones like `Invalid/Zone`; it now delegates entirely to `dfdl-kernel`'s `jiff`-backed `validate_calendar_time_zone`.
  - `calendar_checks.rs` now delegates pattern scanning to `compile_calendar_pattern(cal_pattern, Some(*st))?` and inspects the compiled token stream for `'Q'` on `xs:date`, preserving `SimpleTypes.tdml::date14` while leaving runtime ICU quarter formatting/parsing intact inside `dfdl-parser`.
  - `CompiledCalendarPattern::validate_for_type` now reports `for {}` via `simple_type.xsd_name()`, fixing `SimpleTypes.tdml::timePattern01b` diagnostic specificity (`Character 'b' not allowed in dfdl:calendarPattern for xs:time`).
  - `build_prefix_length_descriptor` unifies named and built-in `prefixLengthType` handling so built-in prefix types consistently default unknown representation to `Text` (matching `dfdl-hir::properties::resolution::framing`) and inherit global format properties (`fillByte`, `textPadKind`, etc.).
  - `dfdl-hir/src/lowering/validation.rs` now lowers `NonNegativeInteger` range/enum facets and parses `"INF"`/`"-INF"` float/double bounds via `parse_bound_f32`/`parse_bound_f64`.
  - `annotations/format.rs` fixed a latent prefix-shadowing bug by switching `.find()` to `resolve_prefix_namespace` (`.rfind()`).
- **Finding / Note:** `binary_checks.rs::validate_binary_packed_sign_codes` retains the presence check (`is_none()`) while relying on `resolution::number_binary::resolve_number_binary` for syntax validation. Programmatic `SchemaBuilder` schemas that bypass `resolve_number_binary` should ensure sign codes are validated if set directly on `ResolvedProperties`.

### 3.2 Rust Safety, Panic-Freedom & Lint Compliance
- `#![forbid(unsafe_code)]` preserved across core crates.
- All workspace Clippy denies (`unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, `unreachable`, `indexing_slicing`, `arithmetic_side_effects`) pass with `-D warnings` and zero warnings across `--all-targets`.
- Replaced raw `%#rHH;` manual slicing in `type_resolution.rs` with `dfdl_core::properties::parse_raw_byte_entity` and manual hex decoding in `dfdl-hir/src/lowering/validation.rs` with `dfdl_types::util::decode_hex_bytes`.
- Fixed `#[cfg(test)] mod tests` placement (`clippy::items_after_test_module`) in `dfdl-hir/src/ir/validation.rs` and `doc_lazy_continuation` in `type_resolution.rs`.

### 3.3 Architecture, DAG & `#![no_std]`
- Strict 6-layer acyclic DAG verified via `cargo tree`:
  - `dfdl-sir` has zero `pest`, `pest_derive`, `dfdl-kernel`, `jiff`, or `icu_*` dependencies.
  - `dfdl-validator` has strictly `dfdl-core` and `dfdl-sir` in non-dev dependencies.
- All 13 core crates compile cleanly under `--no-default-features` (`#![no_std]` + `alloc`).
- Pure-HIR validation logic (`validate_unordered_sequence_ivc`, `check_facets_contradict_warnings`, `validate_sequence_delimiter_encodings`, `collect_sequence_member_warnings`) now resides in `dfdl-hir/src/ir/`, closing the validation gap for non-XML `SchemaBuilder` callers.

### 3.4 Performance & Redundancy Reduction
- Eliminated duplicate runtime/compile-time regex and ICU pattern rescans in `dfdl-schema`: `calendarPattern`, `textNumberPattern` (`'E'`, `'V'`/`'P'`, and `'*'` pad specifiers), `inputValueCalc` (`expr_ast()`), and `binaryBooleanTrueRep`/`FalseRep` + `alignment` re-parsing.
- Reused pre-compiled `input_value_calc_prop.expr_ast()` in `validate_unordered_sequence_ivc` and `rep_type_and_facets.rs`.
- Eliminated duplicate VM loop code in `dfdl-parser/src/bytecode_vm.rs` (−419 LOC) and `dfdl-expression/src/vm.rs` (−163 LOC).

### 3.5 Documentation & Testing
- New public APIs and moved modules carry rustdoc comments with normative DFDL/XSD references (`xsd_local_name`, `sequence_validation.rs`, `validate_unordered_sequence_ivc`, `check_facets_contradict_warnings`, `build_prefix_length_descriptor`).
- Wave 5 added targeted unit tests in:
  - `crates/dfdl-infoset/src/simple_type.rs` (`xsd_local_name` parity across all 19 variants),
  - `crates/dfdl-kernel/src/shared/calendar/pattern_compile.rs` (`> 9` fractional seconds check),
  - `crates/dfdl-hir/src/lowering/validation.rs` (`NonNegativeInteger`, `"INF"`/`"-INF"`, and `HexBinary` enum lowering),
  - `crates/dfdl-schema/src/compiler/lower/element/type_resolution.rs` (unified `PrefixLengthDescriptor`, `%#rAB;`, and `prefixIncludesPrefixLength` unit parity).

---

## 4. Deferred Follow-Up Opportunities (Not Blocking)

These items from the initial Wave 5 audit were intentionally left out of scope to keep changes surgical and low-risk:
1. **Unify XSD facet parsing & validation** (`dfdl-schema/src/compiler/elements/simple_type.rs::validate_simple_type_facets` vs `dfdl-hir/src/properties/resolution/extensions.rs::facets_from_store`) so `SchemaBuilder` callers receive full facet validation.
2. **Migrate remaining `dfdl-schema` post-resolution checks** (`required_props.rs`, remaining `repr_checks/*.rs`, `validate_prefixed_and_implicit_lengths`) into `dfdl-hir/src/ir/validation/`.
3. **Split monolithic files** when convenient: `dfdl-hir/src/builder.rs` (2,750 LOC), `dfdl-schema/src/compiler/lower/groups.rs` (now ~2,200 LOC), `type_resolution.rs` (`prefix_length.rs` extraction), `dfdl-hir/src/lowering/sequence.rs` (`fixed_binary.rs` extraction).
4. **Consolidate remaining manual `in_scope_namespaces` scans** and triplicated static expression type inference (`expr_result_hint` / `infer_static_expr_type` / `infer_ast_static_type`).
