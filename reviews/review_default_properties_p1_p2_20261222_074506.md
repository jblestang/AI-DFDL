# Code Review: Default Property Value Fallbacks — P1 + P2 & Daffodil Strict Measurement

**Timestamp:** 2026-12-22 07:45:06 CET  
**Scope:** `dfdl-schema`, `dfdl-tests`, `dfdl-fallback-conformance`  
**Normative Reference:** OGF DFDL 1.0 (GFD-R-P.240) §8.2, §10, §11–§16

## Summary of Changes

1. **P1 + P2 validation in [required_props.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/required_props.rs)**
   - **P2(a) Unparse-only properties:** Added `FillByte` to `require_common_framing`, `OutputNewLine` to `require_encoding_group`, `TruncateSpecifiedLengthString` for `Explicit | Implicit | Prefixed` strings, and `TextNumberRounding` (plus `TextNumberRoundingMode` & `TextNumberRoundingIncrement` when `text_number_rounding_explicit()`) for base-10 standard text numbers.
   - **P1(c) Escape schemes:** Added `require_escape_scheme_props` checking `EscapeKind`, plus `EscapeCharacter` / `EscapeCharacterPolicy` (for `EscapeCharacter` schemes) and `EscapeBlockStart` / `EscapeBlockEnd` / `GenerateEscapeBlock` (for `EscapeBlock` schemes).
   - **P1(d) `documentFinalTerminatorCanBeMissing`:** Required on physical elements when `terminator` is non-empty.
   - **P1(b) Complex elements:** Added `else` branch in `validate_strict_required_element_properties` checking direct `elem.properties.get_property("lengthKind")` (`DFDL-12-039R`) for `LengthUnits`, `PrefixIncludesPrefixLength`, and encoding group when delimiters or `lengthKind="pattern"` are present.
   - **P1(a) & P1(e) Reusable simpleType validator:** Added `validate_strict_required_simple_type_properties` and parameterized `validate_strict_text_simple_props`, `validate_strict_binary_simple_props`, and `require_calendar_common` with `kind: &str` so diagnostics accurately name `prefixLengthType` and `repType`.
2. **Wiring P1(a) & P1(e)**
   - [type_resolution.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/type_resolution.rs): Validates `prefixLengthType` as a complete global simpleType under `StrictDfdl10` (GFD.240 §8.2).
   - [rep_type_and_facets.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/rep_type_and_facets.rs): Validates the underlying `dfdlx:repType` simpleType under `StrictDfdl10`.
3. **P2(b) Strict runner hook & measurement**
   - [runner.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs): Added `TdmlRunner::run_suite_with_base_dir_strict`.
   - [tdml_core.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tests/tdml_core.rs): Opt-in `TDML_STRICT_PROPS=1` switch in `run_apache_daffodil_official_tdml_suite_impl`.
4. **Tests**
   - Extended `dfdl-fallback-conformance` suites `05_required_properties_matrix.tdml` (80 → 104 cases) and `06_required_properties_to_verify.tdml` (13 → 20 cases).
   - Extended `test_missing_property_policy_strict_vs_compat` in [facets_and_chameleon.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/tests/facets_and_chameleon.rs).

## Verification Results

- `cargo test -p dfdl-fallback-conformance -- --nocapture --test-threads=1`: **6/6 suites, 156/156 passed**
  - `01_no_property_defaults.tdml` (strict=true): 8/8
  - `02_invalid_entities.tdml` (strict=false): 13/13
  - `03_length_functions.tdml` (strict=false): 8/8
  - `04_paths.tdml` (strict=false): 3/3
  - `05_required_properties_matrix.tdml` (strict=true): 104/104
  - `06_required_properties_to_verify.tdml` (strict=true): 20/20
- `cargo test -p dfdl-schema --lib`: **196 passed, 0 failed**
- `cargo test -p dfdl-hir --lib`: **99 passed, 0 failed**
- `cargo test -p dfdl-core --lib`: **93 passed, 0 failed**
- `cargo test -p dfdl-tests --lib -- tdml_core` (`Compat` default): **11 passed, 0 failed**
- `cargo clippy -p dfdl-core -p dfdl-hir -p dfdl-schema -p dfdl-tests -p dfdl-fallback-conformance --all-targets -- -D warnings`: **0 warnings, exit 0**

## Apache Daffodil Official TDML Suite under `TDML_STRICT_PROPS=1`

- **Suites executed:** 188 (2 known malformed skipped)
- **Total test cases:** 4,687
- **Passed:** **4,526 (96.6%)**
- **XFailed (Upstream):** **67 (1.4%)**
- **Failed:** **94 (2.0%)** — 86 schema-compilation rejections, 8 negative-test error-message mismatches (0 parse/unparse/infoset/missed-error failures)

Breakdown of the 86 schema-compilation rejections:
| Missing property | Count | Examples |
|---|---:|---|
| `escapeCharacterPolicy` | 74 | `Escapes.tdml`, `Entities.tdml`, `namespaces.tdml` |
| `documentFinalTerminatorCanBeMissing` | 4 | `long_chain_01`, `long_chain_06`, `long_chain_06b`, `long_chain_07` |
| `bitOrder` | 4 | `hexBinary_01`, `alignmentFillByteDefined`, `requireTextBidiFalse`, `requireEncodingErrorPolicyFalse` |
| `floating` | 2 | `requireFloatingFalse`, `encodingErrorPolicyError` |
| `encodingErrorPolicy` | 1 | `temporaryDefaultProps_02` |
| `outputNewLine` | 1 | `temporaryDefaultProps_01` |

## Domain & Follow-Up Remarks

- **`MissingPropertyPolicy::Compat` remains the default**, preserving 100% pass rate on the Apache Daffodil suite and internal tests.
- **Note on `escapeCharacterPolicy` (74 of 94 failures):** Most upstream Daffodil test schemas omit `escapeCharacterPolicy` on `<dfdl:escapeScheme escapeKind="escapeCharacter" .../>` (Daffodil treats it as optional/defaulting to `"all"` in older schemas, or worth verifying whether GFD.240 §13.2.1 has an explicit default).
- **Remaining P0 items from the earlier audit** were intentionally not touched since only P1+P2 was requested (`groups.rs:884` `separatorSuppressionPolicy`, `alignment_checks.rs:312` `lengthKind`, `type_resolution.rs:1732/1821/2391` `representation`, `rep_type_and_facets.rs:1120`, `calendar_checks.rs:617`).
