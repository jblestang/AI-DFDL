# Multi-Domain Review: Fixing the 6 Failing `dfdl-tests` Suites

- **Date:** 2026-11-29 19:34:07 +01:00
- **Scope:**
  - `crates/dfdl-core/src/schema/ir.rs`
  - `crates/dfdl-core/src/kernel/parser/element.rs`
  - `crates/dfdl-core/src/kernel/parser/tests.rs`
  - `crates/dfdl-core/src/infoset/tree.rs`
  - `crates/dfdl-core/src/expr/variables.rs`
  - `crates/dfdl-schema/src/compiler.rs`
  - `crates/dfdl-schema/src/compiler/lower/mod.rs`
  - `crates/dfdl-schema/src/compiler/lower/groups.rs`
  - `crates/dfdl-schema/src/compiler/lower/validation.rs`
  - `crates/dfdl-schema/src/compiler/tests.rs`
  - `crates/dfdl-tests/src/lib.rs`

---

## 1. Fixes Implemented

1. **`test_ock_implicit_24` & `ockImplicit24` (Optional Repeating Complex Element with Mandatory `inputValueCalc` at EOF)**
   - Added `CompiledSchema::term_requires_representation` and `CompiledSchema::term_has_required_zero_repr_work` in `crates/dfdl-core/src/schema/ir.rs`.
   - Updated `parse_element_with_separators` in `crates/dfdl-core/src/kernel/parser/element.rs` so an optional repeating complex element whose required children include `dfdl:inputValueCalc` (and no mandatory representation-requiring children) is not skipped early at EOF, allowing `ivcMissing` to evaluate `{ ../ex:missing }` and raise the expected fatal `SchemaDefinition` error.
   - Unit test added: `test_optional_repeating_complex_with_mandatory_ivc_at_eof` (`crates/dfdl-core/src/kernel/parser/tests.rs`).

2. **`unqualifiedPathStepPolicy_test_02_noNamespace` & `test_03_*` (Strict XSD/DFDL 1.0 Namespace Matching & Tunables)**
   - Added `unqualified_path_step_policy_explicit` in `crates/dfdl-schema/src/compiler.rs` and `lower/mod.rs` so explicitly setting `NoNamespace` is not overridden to `PreferDefaultNamespace` by `targetNamespace`.
   - Removed the Nov 11 prefixed/Clark fallback to unqualified local elements in `crates/dfdl-core/src/infoset/tree.rs` (`find_element_in_tree`), restoring strict XSD 1.0 / DFDL §23 namespace semantics.
   - Updated `test_prefixed_and_clark_strict_namespace_matching` in `tree.rs` and added `elementFormDefault="qualified"` to the two synthetic Link 16 discriminator tests (`test_discriminator_in_complex_root_with_target_namespace`, `test_reproduce_discriminator_parse_error`) in `crates/dfdl-schema/src/compiler/tests.rs`.

3. **`defineVariable_nonConstantExpression_setVar_err2` (`VariableMap::fresh_copy`)**
   - Updated `VariableMap::fresh_copy` in `crates/dfdl-core/src/expr/variables.rs` to preserve `VariableState::ReadDefault` recorded at schema compile time when resolving dependent variable defaults, while resetting runtime `Read` / `Set` states to `Defined`.
   - Extended `test_read_default_warning_vs_escalated_error` in `variables.rs`.

4. **`test_dfdlschema_gif` & `NumSeq_04` (Positional Sequence Rule DFDL §14.2.2 & §16.1.2)**
   - Fixed `is_positional` in `crates/dfdl-schema/src/compiler/lower/groups.rs` from `!has_separator || matches!(...)` to `has_separator && matches!(...)`, matching DFDL §14.2.2 / §16.1.2 (unseparated sequences are not positional separated sequences).
   - Updated `test_occurs_count_kind_implicit_unbounded_not_last_rejected` and added `test_occurs_count_kind_implicit_unbounded_unseparated_allowed` in `crates/dfdl-schema/src/compiler/tests.rs`.

5. **`test_dfdlschema_syslog` (Terminating Separator Encoding Compatibility)**
   - Updated the delimiter encoding compatibility loop in `crates/dfdl-schema/src/compiler/lower/groups.rs` to inspect only simple delimited text elements and verify whether the sequence separator can actually terminate the child (`Postfix`, `has_next_physical`, or `is_array`), preventing false rejections on trailing `UTF-8` `Message` inside `iso-8859-1` sequences while preserving `multi_encoding_04` and `multi_encoding_05` SDEs.
   - Added `test_separator_delimiter_encoding_compatibility` in `crates/dfdl-schema/src/compiler/tests.rs`.

6. **`test_dfdlschema_jpeg` (Context-Aware Query-Style Path Validation & Polymorphic Groups)**
   - Replaced flat recursive `find_all_child_element_terms` with `find_direct_child_element_terms` and DFS-computed `build_element_ancestor_stacks` in `crates/dfdl-core/src/schema/ir.rs`, scoping relative path step resolution to each expression's enclosing element ancestry so distinct sibling complex elements using scalar `Length` vs array `Length[1]` do not false-positive as ambiguous.
   - Added `validate_polymorphic_group_multiplicity` in `crates/dfdl-schema/src/compiler/lower/validation.rs` so reusable named groups referenced from both scalar and array sibling scopes still reject unpredicated ambiguous path steps (`test_polymorphic_expr_6` and new `test_polymorphic_group_multiplicity_ambiguity_rejected`).

7. **`test_dfdlschema_gps_sps` (Unfinished Upstream WIP Schema)**
   - Marked `test_dfdlschema_gps_sps` in `crates/dfdl-tests/src/lib.rs` as `#[ignore]` with explicit rationale (upstream `TestGpssps.scala` comments out `test_gpssps_01`; `gpssps.dfdl.xsd` contains an unclosed parenthesis in `outputValueCalc` and references an undefined custom layer `gpssps:parityLayer`).

---

## 2. Multi-Domain Review Remarks

- **DFDL 1.0 / XSD 1.0 / XPath 2.0 Conformance:**
  - Separating `term_requires_representation` from `term_has_required_zero_repr_work` avoids breaking optional empty-complex-element EOF skipping while respecting DFDL §17/§16 `inputValueCalc` evaluation semantics.
  - Strict prefixed/Clark matching aligns XPath navigation with W3C XSD 1.0 element form qualification and Daffodil's `unqualifiedPathStepPolicy` tunable tests.
  - Preserving `ReadDefault` across `VariableMap::fresh_copy` restores DFDL §7.7 variable state machine transitions for `daf:escalateWarningsToErrors`.
- **Compiler & Runtime Safety (`#![no_std]` + `alloc`):**
  - All recursive graph traversals (`term_requires_representation_impl`, `term_has_required_zero_repr_work_impl`, `find_direct_child_element_terms_impl`, `collect_ancestor_stacks_dfs`) carry explicit `visited` cycle guards.
  - Zero unchecked indexing, panics, or `unwrap`/`expect` calls introduced in library code (`RUSTFLAGS="-D warnings"` clean across workspace; clippy clean on all edited library paths).
- **Performance Impact:**
  - `build_element_ancestor_stacks` runs once per `validate_query_style_paths` call at schema compile time in O(V + E); no runtime parse/unparse allocation or JIT hot-path impact.

---

## 3. Verification Metrics

- `RUSTFLAGS="-D warnings" cargo check --workspace --all-targets`: passed (0 warnings).
- `RUSTFLAGS="-D warnings" cargo test -p dfdl-core -p dfdl-schema`:
  - `dfdl-core`: 305 unit tests + 4 doc-tests passed, 0 failed.
  - `dfdl-schema`: 124 unit tests passed, 0 failed.
- `RUSTFLAGS="-D warnings" cargo test -p dfdl-regex -p dfdl-jit -p dfdl-xml -p dfdl-dump -p dfdl-benchmark`:
  - `dfdl-regex`: 15 passed; `dfdl-xml`: 9 passed; `dfdl-jit`: 9 unit + 3 integration tests passed; `dfdl-dump`: 9 passed (2 `#[ignore]` benchmarks); `dfdl-benchmark`: 16 passed.
- `cargo test -p dfdl-tests -- --nocapture`:
  - **165 passed, 0 failed, 1 ignored (`test_dfdlschema_gps_sps`)**.
  - `test_apache_daffodil_official_tdml_suite`: 4334 / 4336 passed (100.0% excluding 2 error-message substring diffs), **0** schema compilation rejections, **0** parse execution failures, **0** missed errors.
  - External DFDLSchemas: `GIF` 1/1, `Syslog` 19/19, `Syslog-Solarwinds` 20/20, `JPEG` 6/6, `PCAP` 9/9, `mil-std-2045` 33/33, etc. — all passing.
