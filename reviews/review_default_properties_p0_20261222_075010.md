# Code Review: P0 Conflicting Fabricated Defaults Fixes (`dfdl-schema`)

**Timestamp:** 2026-12-22 07:50:10 CET  
**Scope:** `crates/dfdl-schema/src/compiler/lower/`  
**Normative Reference:** OGF DFDL 1.0 (GFD-R-P.240) §12.1, §12.3.4, §13.10, §13.11, §14.2

## Summary of Changes

1. [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/groups.rs#L879-L885): Aligned `separatorSuppressionPolicy` fallback from `"trailingEmpty"` to `"never"` (matching `groups.rs:703` and `dfdl-hir/src/properties/resolution/groups.rs:192`).
2. [alignment_checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/repr_checks/alignment_checks.rs#L306-L375): Removed redundant `elem_scope` lookups defaulting `lengthKind` to `"delimited"` and `textPadKind` to `"none"`; reads canonical `resolved_props.length_kind` and `resolved_props.text_pad_kind` directly.
3. [type_resolution.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/type_resolution.rs#L1747-L1751) & [L2406-L2462](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/type_resolution.rs#L2406-L2462): Aligned `representation` fallback on custom and built-in `prefixLengthType` descriptors from `"binary"` to `"text"` (matching `dfdl-hir/src/properties/resolution/framing.rs:281`).
4. [rep_type_and_facets.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/rep_type_and_facets.rs#L1128-L1134): Replaced redundant `effective_elem_props.resolve_property(Some(parent_props), "alignment", "1")` with `resolved_props.is_alignment_implicit()`.
5. [calendar_checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/repr_checks/calendar_checks.rs#L615-L622): Replaced redundant `effective_elem_props.resolve_property(Some(parent_props), "calendarPatternKind", "implicit")` with `resolved_props.calendar_pattern_kind_explicit()`; removed now-unused `parent_props` destructuring binding at line 176.
6. [facets_and_chameleon.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/tests/facets_and_chameleon.rs#L1525-L1557): Added `test_p0_conflicting_defaults_fixed` covering inferred `lengthKind="explicit"` unequal text-boolean reps (§13.10) and `is_alignment_implicit()` on binary `xs:int`.

## Verification

- `cargo test -p dfdl-schema --lib`: **197 passed, 0 failed**
- `cargo test -p dfdl-fallback-conformance -- --nocapture --test-threads=1`: **6/6 suites, 156/156 passed**
- `cargo test -p dfdl-tests --lib -- tdml_core`: **11 passed, 0 failed** (including full Apache Daffodil official TDML suite)
- `cargo clippy -p dfdl-schema -p dfdl-tests -p dfdl-fallback-conformance --all-targets -- -D warnings`: re-run after removing unused `parent_props` (see final reply).

## Domain Remarks

- All 3 previously conflicting defaults between `dfdl-schema` and `dfdl-hir` are now unified (`separatorSuppressionPolicy`, `lengthKind`, `representation`), and the two redundant `resolve_property` calls are gone.
- Zero regressions across all 4,687 Apache Daffodil TDML tests in `Compat` mode and all 156 `dfdl-fallback-conformance` tests.
