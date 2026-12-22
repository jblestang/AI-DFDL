# Code Review: Default Property Value Fallbacks Fix

**Timestamp:** 2026-12-21 22:48:37 CET  
**Scope:** `dfdl-core`, `dfdl-schema`, `dfdl-tests`, `dfdl-fallback-conformance`  
**Normative Reference:** OGF DFDL 1.0 (GFD-R-P.240) §8.2, §10, §11–§16, §18.5.3

## Summary of Changes

1. **Uniform property presence bitset (`dfdl-core`)**
   - [keys.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/keys.rs): Added `PropertyKey::ALL`, `PropertyKey::COUNT`, `PropertyKey::bit_index`, compile-time guard `COUNT <= 192`, and `DefinedProperties([u64; 3])` (`EMPTY`, `ALL`, `Default = ALL`, `contains`, `insert`, `is_all`, `from_stores`). Used range `match` and `wrapping_shl` + destructuring to satisfy `clippy::indexing_slicing = "deny"` and `clippy::arithmetic_side_effects = "deny"`.
   - Re-exported `DefinedProperties` from `expr/properties/mod.rs` and `expr/mod.rs`.
   - [resolution/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/mod.rs): Populated `defined_properties` before category resolvers synthesize defaults.
   - [ir/properties.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/properties.rs) & [semantic/format.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/format.rs) & [semantic/property_lookup.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/property_lookup.rs): Added `defined_properties` to `ResolvedProperties` and `PropertyIntrospectionPlan`, and enforced `defined_properties.contains(key)` in both `lookup_dfdl_property` implementations (keeping legacy `*_defined` boolean guards intact).

2. **Fixed 3 conflicting fabricated defaults (`dfdl-schema`)**
   - [framing_checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/pre_resolution/framing_checks.rs): `binaryCalendarRep` fallback aligned to `"bcd"` (matching `dfdl-core::resolution::calendar`).
   - [text_checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/repr_checks/text_checks.rs): Reads `resolved_props.text_number_check_policy == TextNumberCheckPolicy::Lax` instead of `.unwrap_or("strict")`.
   - [nil_checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/pre_resolution/nil_checks.rs): `lengthKind` fallback aligned to `"explicit"` (when `length` is set) or `"implicit"` (matching `dfdl-core::resolution::length`).

3. **`MissingPropertyPolicy::StrictDfdl10` validation (`dfdl-schema`)**
   - [compiler.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler.rs) & [lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/lib.rs): Added and re-exported `MissingPropertyPolicy` (`Compat` default, `StrictDfdl10`) and `SchemaCompiler::with_missing_property_policy`.
   - [required_props.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/required_props.rs): Enforces GFD.240 §10 required properties for elements, sequences, and choices using `DefinedProperties`, including conditional rules (`utf16Width`, `alignmentUnits`, `emptyValueDelimiterPolicy`, `nilValueDelimiterPolicy`, `useNilForDefault`, `calendarObserveDST`, `binaryCalendarEpoch`, `separatorPosition`, `separatorSuppressionPolicy`, `textOutputMinLength`, padding justification/pad chars, `textStandardExponentRep` on all base-10 standard text numbers, `textStandardInfinityRep`/`NaNRep` on float/double only, `decimalSigned`/`binaryDecimalVirtualPoint` on `xs:decimal` only, and both `leadingSkip` & `trailingSkip` when omitted together).
   - Wired into `lower/element/mod.rs` and `lower/groups.rs`.

4. **TDML strict runner & recalibrated conformance suites (`dfdl-tests`, `dfdl-fallback-conformance`)**
   - Added `missing_property_policy` to `CaseConfig` and `SchemaCacheKey`, and exposed `TdmlRunner::run_suite_strict`.
   - Recalibrated `01_no_property_defaults.tdml`, `05_required_properties_matrix.tdml`, and `06_required_properties_to_verify.tdml` against GFD.240 §10–§16.
   - Updated `crates/dfdl-fallback-conformance/tests/run_tdml.rs`.

## Domain & Engineering Review Remarks

- **DFDL 1.0 Conformance:**
  - `Compat` remains the default so existing Daffodil compatibility tests (e.g. `temporaryDefaultProps_02`) and minimal internal schemas continue to pass.
  - `StrictDfdl10` is opt-in and enforces all confirmed §10 SDE rules; `lookup_dfdl_property` now rejects undefined defaulted properties unconditionally (no existing test broke).
  - Unparse-only properties (`fillByte`, `outputNewLine`, `truncateSpecifiedLengthString`, `textNumberRounding*`) are intentionally not forced on parse-only validation paths per §8.2; `fillByte` remains lazily enforced on unparse when fill bytes are emitted.
  - Escape-scheme-scoped properties (`escapeKind`, `escapeCharacterPolicy`, `generateEscapeBlock`) and dynamic-encoding edge cases (where `encoding` is a runtime expression) are conservative so valid schemas are not falsely rejected.
- **Rust / Panic Safety / `no_std`:**
  - Zero `unwrap`/`expect`/`panic`/unchecked indexing/arithmetic side effects in production code.
  - All new code is `#![no_std]` + `alloc` compatible.
  - `PropertyIntrospectionPlan` grows by 24 bytes (`[u64; 3]`), still interned in a deduplicated cold pool off `SemanticTerm`.
- **Verification Results:**
  - `cargo test -p dfdl-fallback-conformance -- --nocapture --test-threads=1`: **6/6 suites, 125/125 cases passed** (`01`: 8/8 strict, `02`: 13/13, `03`: 8/8, `04`: 3/3, `05`: 80/80 strict, `06`: 13/13 strict).
  - `cargo test -p dfdl-core --lib`: **579 passed, 0 failed**.
  - `cargo test -p dfdl-schema --lib`: **196 passed, 0 failed**.
  - `cargo test -p dfdl-tests --lib -- tdml_core`: **11 passed, 0 failed** (including full Apache Daffodil official TDML suite).
  - `cargo clippy -p dfdl-core -p dfdl-schema -p dfdl-tests -p dfdl-fallback-conformance --all-targets -- -D warnings`: **0 warnings, exit 0**.

## Follow-Up Notes
- Consider running the full Daffodil TDML suite under `StrictDfdl10` to quantify exact fixture breakage before deciding whether to flip the default policy from `Compat` to `StrictDfdl10`.
- `required_props.rs` can be extended later with `dfdl:defineEscapeScheme` checks for `escapeKind`/`escapeCharacterPolicy`/`generateEscapeBlock` if strict escape-scheme auditing is needed.
- Note: `dfdl-fallback-conformance` is an untracked crate; `/tmp/gen_recalibrated.py` was used to regenerate suites `01`, `05`, and `06`.
