# Post-Refactor Expert Review: Large-File Module Splitting (§3.2) & Full Removal of Legacy Raw Fields (§3.3)

**Timestamp:** 2026-11-29 23:16:42  
**Baseline Audit:** [review_code_tree_expert_audit_20261129_202200.md](file:///Users/jean-baptiste/AI-DFDL/reviews/review_code_tree_expert_audit_20261129_202200.md)

---

## 1. Executive Summary

Both deferred architectural refactorings from the expert audit have been completed and verified across the entire workspace:

1. **§3.3 Full Removal of Legacy Raw Mirror Fields on `ResolvedProperties`**:
   - Removed all **20 legacy raw mirror fields** from `ResolvedProperties` (`byte_order_expr`, `output_new_line`, `initiator`, `terminator`, `length_expr`, `text_standard_decimal_separator`, `text_standard_grouping_separator`, `text_standard_exponent_rep`, `text_boolean_true_rep`, `text_boolean_false_rep`, `calendar_pattern`, `calendar_language`, `calendar_time_zone`, `nil_value`, `separator`, `occurs_count_expr`, `input_value_calc`, `output_value_calc`, `set_variables`, `new_variable_instances`).
   - Added 18 `#[inline]` string/raw-expression accessors on `ResolvedProperties` (`initiator_str()`, `terminator_str()`, `separator_str()`, `nil_value_str()`, `output_new_line_str()`, `calendar_pattern_str()`, `calendar_language_str()`, `calendar_time_zone_str()`, `text_standard_exponent_rep_str()`, `text_boolean_true_rep_str()`, `text_boolean_false_rep_str()`, `input_value_calc_str()`, `output_value_calc_str()`, `length_expr_str()`, `occurs_count_expr_str()`, `byte_order_expr_str()`, `text_standard_decimal_separator_str()`, `text_standard_grouping_separator_str()`) and `impl From<&str> for DfdlProp<String>`.
   - Migrated all callers in `dfdl-core`, `dfdl-schema`, `dfdl-jit`, and `dfdl-payload-generator` directly to `DfdlProp<T>`, `*_compiled`, or the new accessors.

2. **§3.2 Large-File Module Splitting (All 7 God-Files)**:
   - Decomposed all 7 monolithic files (`schema/ir.rs`, `kernel/parser/calendar.rs`, `kernel/parser/element.rs`, `kernel/unparser/element.rs`, `compiler/lower/element.rs`, `tdml.rs`, `lib.rs`) into cohesive directory modules with private internal submodules and preserved re-exports (`mod.rs`).

---

## 2. DFDL Semantics & Runtime Bug Caught During §3.3

While running the Apache Daffodil TDML conformance suite (`ParseSequence5` in `DelimiterProperties.tdml`), migrating to single-source-of-truth `DfdlProp<String>` uncovered a subtle **double brace-unescaping** issue for literals beginning with `{{` (e.g., `dfdl:initiator="{{{"`):

- `DfdlProp::parse_str` already unescapes a leading `{{` once into `Constant("{{")` at property resolution time (`dfdl-core/src/expr/properties/resolution/mod.rs`).
- Two downstream paths were re-unescaping the value:
  1. `SchemaBuilder::add_term_with_props` (`crates/dfdl-core/src/schema/builder.rs`) re-ran `DfdlProp::parse_str(raw)` on `DfdlProp::Constant(raw)` when `raw.trim().starts_with('{')`, reducing `"{{"` to `"{"`.
  2. `kernel/parser/element/occurrence.rs` called `evaluate_property_str_at` on raw strings rather than `evaluate_prop_at` on `initiator_prop` / `terminator_prop`.
- **Fix**: Removed the legacy delimiter/calendar/boolean re-parse loop from `SchemaBuilder::add_term_with_props` and switched `parser/element/occurrence.rs` delimiter evaluation directly to `self.evaluate_prop_at(...)`. `ParseSequence5` immediately passed, restoring the `4,334 / 4,336` Apache Daffodil TDML pass rate.

---

## 3. Module Split Breakdown (§3.2)

| Original Monolith (Prior LOC) | Split Submodules (Current LOC) | Notes |
| --- | --- | --- |
| `dfdl-core/src/schema/ir.rs` (3,245) | `schema/ir/{mod.rs (25), enums.rs (633), escape.rs (211), properties.rs (1,093), schema.rs (892), tests.rs (514)}` | Re-exports full IR surface from `ir/mod.rs`. |
| `dfdl-core/src/kernel/parser/calendar.rs` (2,264) | `parser/calendar/{mod.rs (26), parse.rs (996), binary.rs (358), format.rs (562), tests.rs (355)}` | Clean split across text parsing, binary decoding, BCP-47 formatting. |
| `dfdl-core/src/kernel/parser/element.rs` (3,780) | `parser/element/{mod.rs (882), coercion.rs (578), unordered.rs (341), occurrence.rs (927), checks.rs (921), tests.rs (145)}` | Separates array loop, unordered §14.3, occurrence framing/nil, checks/simple dispatch. |
| `dfdl-core/src/kernel/unparser/element.rs` (2,398) | `unparser/element/{mod.rs (127), validation.rs (881), binary.rs (806), text.rs (591)}` | Separates validation/measurement, binary/calendar unparsing, text unparsing. |
| `dfdl-schema/src/compiler/lower/element.rs` (2,630) | `lower/element/{mod.rs (109), type_resolution.rs (847), complex_type.rs (259), validation.rs (1,596)}` | Breaks 2,607-LOC function into 5 focused compiler methods on `SchemaCompiler`. |
| `dfdl-tests/src/tdml.rs` (3,588) | `tdml/{mod.rs (219), parser.rs (637), error_match.rs (378), runner.rs (1,115), document.rs (290), infoset.rs (317), tests.rs (706)}` | Separates XML/file parsing, error matching, runner loop, document assembly, infoset compare. |
| `dfdl-tests/src/lib.rs` (7,048) | `lib.rs (16)` + `tests/{mod.rs (7), sections_a_to_r.rs (1,520), tdml_core.rs (1,037), tdml_features.rs (979), conformance_clusters.rs (3,376), dfdl_schemas.rs (219)}` | Thin crate root; preserves full test coverage across logical groups. |

---

## 4. Verification Results (Post-Final-Edit)

All checks ran after the final edit with zero errors and zero warnings:

- `cargo clippy --workspace --lib --message-format=short -- -D warnings`: **Passed (0 warnings)**
- `RUSTFLAGS="-D warnings" cargo check --workspace --all-targets`: **Passed (0 warnings)**
- `#![no_std]` checks (`RUSTFLAGS="-D warnings" cargo check -p <crate> --no-default-features`):
  - `dfdl-core`: **Passed**
  - `dfdl-xml`: **Passed**
  - `dfdl-schema`: **Passed**
  - `dfdl-regex`: **Passed**
  - `dfdl-layers`: **Passed**
- `cargo test --workspace --exclude dfdl-tests`:
  - `dfdl-benchmark`: 16 passed, 0 failed
  - `dfdl-core`: 310 passed, 0 failed (+ 4 doc-tests passed)
  - `dfdl-dump`: 9 passed, 0 failed, 2 ignored
  - `dfdl-example`: 6 unit + 7 integration + 29 ADEXP + 9 STANAG 5602 passed, 0 failed
  - `dfdl-jit`: 11 unit + 1 assembly + 2 faketdl passed, 0 failed
  - `dfdl-layers`: 1 passed, 0 failed
  - `dfdl-payload-generator`: 20 passed, 0 failed
  - `dfdl-regex`: 17 passed, 0 failed
  - `dfdl-schema`: 125 passed, 0 failed
  - `dfdl-xml`: 9 passed, 0 failed
- `cargo test -p dfdl-tests`: **166 passed; 0 failed; 1 ignored** (pre-existing WIP `gps-sps` ignore), including Apache Daffodil TDML suite **`4,334 / 4,336`** (`choiceNest2` & `dfdlSelfReferencingExpression2` unchanged).
- `graft build`: Refreshed (`3,663` nodes, `4,795` edges, `215` cards).

---

## 5. Follow-Up Remarks (Non-Blocking)

1. **`conformance_clusters.rs` (3,376 LOC) and `validation.rs` (1,596 LOC)**: Both are vastly improved from the 7,048-LOC / 2,630-LOC monoliths and cleanly isolated. If future work expands either file further, `apply_rep_type_and_validate_resolved` in [validation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation.rs) can easily be split into `apply_rep_type` and `validate_resolved_properties`, and [conformance_clusters.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tests/conformance_clusters.rs) can be partitioned by category (1–5).
2. **`eval_runtime_prop_str` in [suspensions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/suspensions.rs)**: Now marked `#[allow(dead_code)]` after introducing `eval_runtime_dfdl_prop`; can be removed in a future cleanup once any remaining string-only callers are confirmed unnecessary.
