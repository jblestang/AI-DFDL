# Post-Fix Expert Review (Pass 2): Remaining Audit Remediation

- **Timestamp**: `2026-11-29T22:09:09+01:00`
- **Source Audit**: `reviews/review_code_tree_expert_audit_20261129_202200.md`
- **Prior Reviews**: `reviews/review_remediation_fixes_20261129_204000.md`, `reviews/review_remaining_audit_fixes_20261129_211056.md`
- **Review Perspectives**: Senior Software Engineer · DFDL v1.0 Standard Expert · Systems Performance Engineer

---

## 1. Fixes Completed in Pass 2

1. **Eliminated Remaining Runtime Expression & Regex Recompilation (§5.1)**
   - `crates/dfdl-core/src/schema/ir.rs`, `crates/dfdl-core/src/expr/properties/resolution/extensions.rs`: Added `SimpleTypeFacets::compiled_pattern: Option<Arc<DfdlRegex>>` (with custom `PartialEq`/`Eq` ignoring derived regex cache) so `validate_value_detailed` reuses precompiled `xs:pattern` automata instead of calling `DfdlRegex::new_xsd_pattern` per element instance.
   - `crates/dfdl-core/src/schema/builder.rs`: Added `strip_expr_braces` and precompiled remaining uncompiled `asserts` (pattern & expression), `discriminator_regex` / `discriminator_ast`, `choice_dispatch_key_ast`, `facets.compiled_pattern`, and constant-wrapped `input_value_calc_prop` / `output_value_calc_prop` inside `SchemaBuilder::add_term_with_props`.

2. **Reused `RegexScratch` Across `dfdl-regex` & `ParserEngine` Hot Paths (§5.5)**
   - `crates/dfdl-regex/src/vm.rs`, `crates/dfdl-regex/src/lib.rs`: Added `VmScratch::new()`, `VmScratch::prepare_for()`, `vm_match_anchored_with_scratch()`, `RegexScratch::new()` (`Default`), and anchored `*_with_scratch` methods on `DfdlRegex` (`try_match_prefix_len_with_scratch`, `match_prefix_len_with_scratch`, `try_is_match_at_start_with_scratch`, `is_match_at_start_with_scratch`, `try_is_full_match_with_scratch`, `is_full_match_with_scratch`), removing top-level `vec![None; ...]` allocations.
   - `crates/dfdl-core/src/pattern.rs`, `crates/dfdl-core/src/kernel/parser/mod.rs`, `crates/dfdl-core/src/kernel/parser/element.rs`: Re-exported `RegexScratch`, added `ParserEngine::regex_scratch`, and wired it through pattern asserts, pattern discriminators, and `lengthKind="pattern"`.

3. **XSD Lexical Validation for `Date`, `Time`, `DateTime` in `DfdlSimpleType::coerce_value` (§4.2)**
   - `crates/dfdl-core/src/infoset/value.rs`: Implemented `#![no_std]` leap-year- and timezone-aware lexical validators (`split_xsd_tz_suffix`, `is_valid_xsd_tz`, `is_valid_xsd_date_core`, `is_valid_xsd_time_core`, `is_valid_xsd_date`, `is_valid_xsd_time`, `is_valid_xsd_datetime`) and wired them into `DfdlSimpleType::coerce_value`.

4. **`dfdl-jit` Spec-Coverage Fail-Closed Guardrails (§4.6)**
   - `crates/dfdl-jit/src/layout.rs`, `crates/dfdl-jit/src/lib.rs`: Extracted `check_common_unsupported_props` and enforced fail-closed `UnsupportedSchema` rejections on `root_term`, sequences, choices, and elements for `asserts`, `discriminator`, `escape_scheme`, `layer`, variable mutations, `separator`, non-branch/non-1-byte `initiator`, `trailingSkip`, `leadingSkip` (on non-elements), non-fixed `lengthKind`, and multi-byte/sub-byte string encodings. Added `test_jit_rejects_unsupported_dfdl_properties_fail_closed`.

5. **Bounded & Zero-Copy Layer Input Buffering (§5.3)**
   - `crates/dfdl-core/src/kernel/layer.rs`: Added `Layer::max_input_bytes(&self, variable_map: &VariableMap) -> Option<usize>`.
   - `crates/dfdl-layers/src/{ais.rs, gps_sps.rs, stl.rs, ipv4_checksum.rs, check_digit.rs}`: Implemented exact input bounds (`Some(0)` for in-place/variable-only layers, `Some(20)` for `IPv4Checksum`, variable `length` for `CheckDigit`).
   - `crates/dfdl-core/src/kernel/parser/mod.rs`: Added zero-alloc empty-slice fast-path (`rem_bytes == 0`) and zero-copy aligned `peek_bytes(rem_bytes)` fast-path before falling back to bounded `try_reserve_exact`.

6. **Genuine `defineFormat` Cycle SDE & Tightened `tdml.rs` Compatibility Bridges (§4.1)**
   - `crates/dfdl-schema/src/compiler/annotations.rs`, `crates/dfdl-schema/src/compiler/lower/mod.rs`, `crates/dfdl-schema/src/compiler/tests.rs`: Replaced silent cycle break in `resolve_ref_formats_bounded` with `visited_indices`-based `DFDLErrorKind::SchemaDefinition` cycle detection and eager validation across `defined_formats` during schema lowering (`circularRef` now raises a genuine cycle SDE). Added `test_circular_define_format_cycle_rejected`.
   - `crates/dfdl-tests/src/tdml.rs`, `CONFORMANCE.md`: Removed the obsolete `"cycle" -> "insufficient"` heuristic and the dead `"nilvalue" -> "insufficient binary data"` clause, and narrowed the remaining 6 legacy negative-test compatibility bridges by exact `DFDLErrorKind`, tight error substring, and explicit TDML test names (`literal-character-nils.tdml::{text_03, text_04}`, `Aligned_Data.tdml::encodingAlignmentUtf32be`, `Entities.tdml::emptyStringEntityTermInExpressionDelimited_01`, `WhiteSpace.tdml::redefinedFormat`, `repType.tdml::primitiveRep_invalid_01`, `parseUnparseModeTest.tdml::unparse2`).

---

## 2. Multi-Disciplinary Review Assessment

- **Software & Rust Architecture**: All lints (`unwrap_used`, `expect_used`, `panic`, `indexing_slicing`, `arithmetic_side_effects`, `missing_docs`) and all 5 `#![no_std]` crates compile cleanly with `-D warnings`. `check_common_unsupported_props` and `strip_expr_braces` keep validation logic factored and local.
- **DFDL 1.0 Specification Conformance**: Circular `defineFormat` chains (`DFDL-7-037.1R`), XSD date/time/dateTime lexical forms, and `dfdl-jit` fail-closed property guards eliminate silent spec bypasses while holding Apache Daffodil TDML conformance at `4,334 / 4,336` (`0` schema rejections, `0` parse/unparse/infoset failures).
- **Performance Engineering**: `ParserEngine` avoids both regex recompilation (`compiled_pattern`, `asserts`, `discriminator`, `lengthPattern`) and per-call regex VM allocations (`RegexScratch::new` reused across patterns), while in-place and aligned byte-source layers avoid whole-stream heap buffering via `max_input_bytes` and `BitReader::peek_bytes`.

---

## 3. Observed Verification Results (Post-Final-Edit)

| Verification Command / Suite | Result | Observed Details |
| :--- | :--- | :--- |
| `cargo clippy --workspace --lib --message-format=short` | **PASS** | 0 errors, 0 warnings |
| `RUSTFLAGS="-D warnings" cargo check --workspace --all-targets` | **PASS** | 0 warnings across all workspace crates |
| `#![no_std]` checks (`RUSTFLAGS="-D warnings" cargo check -p <crate> --no-default-features`) | **PASS** | `dfdl-core`, `dfdl-xml`, `dfdl-schema`, `dfdl-regex`, `dfdl-layers` |
| `dfdl-core` (`RUSTFLAGS="-D warnings"`) | **PASS** | `310` unit tests + `4` doc-tests |
| `dfdl-schema` (`RUSTFLAGS="-D warnings"`) | **PASS** | `125` unit tests + `0` doc-tests |
| `dfdl-regex` (`RUSTFLAGS="-D warnings"`) | **PASS** | `17` unit tests + `0` doc-tests |
| `dfdl-jit` (`RUSTFLAGS="-D warnings"`) | **PASS** | `11` unit + `1` (`test_dump_assembly`) + `2` (`test_faketdl_comparison`) |
| `dfdl-xml` (`RUSTFLAGS="-D warnings"`) | **PASS** | `9` unit tests |
| `dfdl-layers` (`RUSTFLAGS="-D warnings"`) | **PASS** | `1` unit test |
| `dfdl-dump` (`RUSTFLAGS="-D warnings"`) | **PASS** | `9` unit tests (`2` ignored) |
| `dfdl-benchmark` (`RUSTFLAGS="-D warnings"`) | **PASS** | `16` unit tests |
| `dfdl-example` (`RUSTFLAGS="-D warnings"`) | **PASS** | `6` unit + `7` (`integration_tests`) + `29` (`test_adexp`) + `9` (`test_stanag5602_simple`) |
| `dfdl-tests` (`cargo test -p dfdl-tests -- --nocapture`) | **PASS** | `166` passed, `0` failed, `1` ignored; Apache Daffodil TDML: `4,334 / 4,336` passed (`choiceNest2`, `dfdlSelfReferencingExpression2` remain error-string diffs) |
| `graft build` | **PASS** | `3577` nodes, `4644` edges, `183` cards |

---

## 4. Architectural Items Intentionally Left Unchanged (Structural Scope)

- **`xmlparser` in `dfdl-core` (§3.1)**: `dfdl-xml` currently depends on `dfdl-core`; moving `stringAsXml` validation into `dfdl-xml` would invert crate dependency layering. Re-evaluating a split error/types crate can be done as a standalone refactor if needed.
- **God-file decomposition (§3.2)** and **full removal of raw string mirrors alongside `DfdlProp<T>` in `ResolvedProperties` (§3.3)**: Structural codebase-wide refactors intentionally deferred to keep remediation changes surgical and behavior-preserving.
